//! The plugin file system in the explorer (design §8.1, P3-b).
//!
//! A path starting with three backslashes — `\\\` — belongs to the file system
//! plugins (WFX): `\\\` itself lists the enabled plugins as folders, `\\\Root`
//! is a plugin's root, and `\\\Root\Sub\dir` a directory below it. The root
//! name is the one the user sees (the plugin's `FsGetDefRootName`, or the
//! `root_name` set in `[[fs]]`); the plugin itself is only ever given the part
//! after the root name (`\`, `\Sub\dir`), as its SDK requires.
//!
//! Listing goes through the same bridge as `noh plugin fs`
//! (`TcFsPlugin::list`): one plugin call per directory read, on the listing
//! worker thread, never the UI thread. The enabled roots are read once per
//! app run and kept in a small cache, so the sidebar and every navigation do
//! not each start a bridge per plugin; a plugin whose root name has to be
//! asked for is loaded once when the cache is filled.
//!
//! Next to the WFX plugins, `[[wasm]]` entries whose manifest declares the
//! `fs` kind are offered as roots in the same list. They run in wasmtime
//! inside LumaFiles (`WasmFsPlugin`) instead of a bridge process; the compiled
//! instance is kept for the run, so the sidebar and every listing reuse it.
//! Listing, `open` (including navigation), previews and icons go through the
//! WASM host, and so do downloads and uploads: file bytes move through its
//! WASI-stream `get-file`/`put-file` calls (at most `MAX_TRANSFER_BYTES` per
//! file), while mkdir, rename, copy/move and delete use `make-dir`,
//! `transfer-within`, `delete` and `remove-dir`. A WASM root is never handed
//! to the TC bridge.
//!
//! Opening WFX files, previews, transfers and deleting go through the bridge
//! (`TcFsPlugin`); for a WASM root the same explorer entry points use the WASM
//! host instead.

// Every file system plugin call blocks (it talks to a bridge process); they
// all run on the explorer's background workers, never on the UI thread.
#![allow(clippy::disallowed_methods)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use gpui::{AppContext as _, Context};
use nohrs_core::config::paths;
use nohrs_plugin_host::{
    HostError, HostOptions, MAX_TRANSFER_BYTES, PluginManifest, WasmExecResult, WasmFsEntry,
    WasmFsPlugin, WasmFsVerb,
};
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::tc::{FsExecuteResult, TcFsPlugin, TcOptions, Timeouts};
use nohrs_services::fs::listing::FileEntryDto;
use nohrs_services::fs::transfer::TransferProgress;

use super::ExplorerPane;
use super::wasm_content;

/// The prefix every path in the plugin file system starts with: three
/// backslashes. It is deliberately not a UNC path (`\\server\share` has two),
/// and no drive path can begin this way.
pub(crate) const ROOTS: &str = "\\\\\\";

/// `FILE_ATTRIBUTE_DIRECTORY` (`winnt.h`): the `dwFileAttributes` bit that
/// marks a folder in a plugin's `WIN32_FIND_DATAW` (same value as in
/// `nohrs_plugins`' view of the SDK; the bridge sends the attribute word as is).
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Seconds between the Windows file-time epoch (1601-01-01 UTC) and the Unix
/// one (1970-01-01 UTC), in seconds.
const FILETIME_UNIX_OFFSET: u64 = 11_644_473_600;

/// Everything needed to reopen a WASM filesystem root's host. Boxed inside
/// [`FsBackend`] so a root list of mostly WFX roots stays small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WasmRoot {
    /// The resolved `[[wasm]] path` (plugin directory, `plugin.toml` or
    /// `.wasm`), kept for diagnostics.
    pub(crate) dir: PathBuf,
    /// The built component `wasm_content::files` found.
    pub(crate) wasm: PathBuf,
    /// The parsed manifest the component is opened with.
    pub(crate) manifest: PluginManifest,
}

/// Where a root comes from: a WFX plugin over the TC bridge, or a native WASM
/// filesystem plugin driven by wasmtime inside LumaFiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FsBackend {
    /// A Total Commander file system plugin (WFX) DLL.
    Tc,
    /// A WASM filesystem plugin (`[[wasm]]` with kind `fs`).
    Wasm(Box<WasmRoot>),
}

/// One enabled file system plugin, as the explorer names its root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FsRoot {
    /// The plugin's id in `plugins.toml`.
    pub(crate) id: String,
    /// What the user sees: the plugin's own root name, or `root_name` from
    /// `plugins.toml`; made unique among the roots with ` (2)` when needed.
    pub(crate) name: String,
    /// The explorer path of the root: `\\\<name>`.
    pub(crate) path: String,
    /// Whether this root is served by the TC bridge or by the WASM host.
    pub(crate) backend: FsBackend,
}

impl FsRoot {
    /// Whether this root belongs to a WASM filesystem plugin.
    fn is_wasm(&self) -> bool {
        matches!(&self.backend, FsBackend::Wasm(_))
    }
}

/// Where a path in the plugin file system points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Location<'a> {
    /// `\\\` itself: the enabled plugins, each as a folder.
    Roots,
    /// Inside a plugin: the root's display name, and the path the plugin
    /// itself understands (`\` for its root, `\Sub` below it).
    Plugin {
        /// The root name the path was written with (as shown in the sidebar).
        root: &'a str,
        /// The plugin-internal path: starts with `\`.
        internal: String,
    },
}

/// The timeouts a directory read gets: a plugin on a network share may take a
/// moment, and the listing has its own worker thread, so a few seconds of
/// patience do not block the window; a plugin that hangs loses only its bridge.
fn listing_timeouts() -> Timeouts {
    Timeouts {
        call: Duration::from_secs(20),
        slow_value: Duration::from_secs(20),
        ..Timeouts::default()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The enabled roots, read once per app run.
fn cache() -> &'static Mutex<Option<Vec<FsRoot>>> {
    static CACHE: OnceLock<Mutex<Option<Vec<FsRoot>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Forgets the cached roots; the next read asks the plugins again.
pub(crate) fn invalidate_roots() {
    ROOTS_GENERATION.fetch_add(1, Ordering::SeqCst);
    *lock(cache()) = None;
    lock(sessions()).clear();
    // Drop every cached WASM filesystem host as well, so a rebuilt or
    // replaced component is opened from disk again. The last reference to an
    // instance shuts it down; one a listing still uses goes away when that
    // call returns.
    let stale: Vec<Arc<Mutex<WasmFsPlugin>>> = {
        let mut open = lock(wasm_sessions());
        open.drain().map(|(_, slot)| slot).collect()
    };
    for slot in stale {
        if let Ok(mutex) = Arc::try_unwrap(slot) {
            let mut plugin = mutex.into_inner().unwrap_or_else(PoisonError::into_inner);
            plugin.shutdown();
        }
    }
}

static ROOTS_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Bumped whenever the plugin list changes, so panes that already loaded the
/// sidebar roots know to ask again.
pub(crate) fn roots_generation() -> u64 {
    ROOTS_GENERATION.load(Ordering::SeqCst)
}

/// One bridge per enabled plugin, kept for the run so that every directory
/// read, transfer or write does not start a new plugin process. Cleared when
/// the plugin list changes (`invalidate_roots`) or the plugin leaves.
fn sessions() -> &'static Mutex<HashMap<String, Arc<TcFsPlugin>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<TcFsPlugin>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One compiled WASM filesystem plugin per root, kept for the run so listings
/// reuse the instance the root was discovered with instead of compiling the
/// component again each time. Keyed by the root's explorer path; cleared (and
/// shut down) by `invalidate_roots`.
fn wasm_sessions() -> &'static Mutex<HashMap<String, Arc<Mutex<WasmFsPlugin>>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Mutex<WasmFsPlugin>>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The `plugins.toml` the explorer reads. Tests point this at a scratch file
/// so they never depend on — or touch — the user's real plugin list.
fn plugins_file_path() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = lock(&TEST_PLUGINS_FILE).clone() {
        return path;
    }
    paths::plugins_file()
}

#[cfg(test)]
static TEST_PLUGINS_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where a WASM plugin's host data lives: below `plugins/wasm` next to
/// `plugins.toml` (the active profile, or the scratch profile in tests), one
/// folder per plugin id.
fn wasm_data_base(config_file: &Path) -> PathBuf {
    match config_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("plugins").join("wasm"),
        _ => paths::active_config_dir().join("plugins").join("wasm"),
    }
}

/// Whether `path` belongs to the plugin file system (`\\\` or below).
pub(crate) fn is_location(path: &str) -> bool {
    path.starts_with(ROOTS)
}

/// Breaks a plugin path into the root name and the path the plugin itself is
/// given. `None` for a path outside `\\\`, and for `\\\` followed by an empty
/// root name (`\\\` alone is [`Location::Roots`]).
pub(crate) fn locate(path: &str) -> Option<Location<'_>> {
    if !path.starts_with(ROOTS) {
        return None;
    }
    let rest = &path[ROOTS.len()..];
    if rest.is_empty() {
        return Some(Location::Roots);
    }
    let (root, tail) = match rest.split_once('\\') {
        Some((root, tail)) => (root, tail),
        None => (rest, ""),
    };
    if root.is_empty() {
        return None;
    }
    let mut internal = String::from("\\");
    if !tail.is_empty() {
        internal.push_str(tail);
    }
    Some(Location::Plugin { root, internal })
}

/// Where "up" leads from a plugin path: a subdirectory's parent inside the same
/// plugin, a root's parent is `\\\`, and up from `\\\` is This PC (the plugin
/// roots hang off the same tree as drives and Network). `None` for a path that
/// is not a plugin path.
pub(crate) fn parent_location(path: &str) -> Option<String> {
    if !path.starts_with(ROOTS) {
        return None;
    }
    if path == ROOTS {
        return Some(super::places::THIS_PC.to_string());
    }
    let trimmed = path.trim_end_matches('\\');
    match trimmed.rfind('\\') {
        // `\\\Root`: its only separators are the three leading ones.
        Some(at) if at < ROOTS.len() => Some(ROOTS.to_string()),
        Some(at) => Some(trimmed[..at].to_string()),
        None => Some(ROOTS.to_string()),
    }
}

/// The roots the explorer offers: the enabled WFX plugins in `[[fs]]` order,
/// then the enabled WASM `fs` plugins in `[[wasm]]` order. The first call per
/// app run asks each enabled plugin for its root name (loading a WFX plugin in
/// a short-lived bridge and a WASM plugin in the wasmtime host, which stays
/// cached for listings); later calls are from the cache.
pub(crate) fn roots() -> Result<Vec<FsRoot>, String> {
    if let Some(cached) = lock(cache()).clone() {
        return Ok(cached);
    }
    // A plugin list change while the roots are being read makes this answer
    // stale: read again for the new generation instead of caching the old.
    loop {
        let generation = roots_generation();
        let discovered = read_roots()?;
        if roots_generation() != generation {
            continue;
        }
        {
            let mut open = lock(wasm_sessions());
            for (path, slot) in discovered.wasm {
                open.insert(path, slot);
            }
        }
        let mut guard = lock(cache());
        if guard.is_none() {
            *guard = Some(discovered.roots.clone());
        }
        return Ok(guard.clone().unwrap_or(discovered.roots));
    }
}

/// What one fresh read of `plugins.toml` produced: the roots in display
/// order, and the opened WASM hosts to keep so listings reuse them.
struct DiscoveredRoots {
    roots: Vec<FsRoot>,
    wasm: Vec<(String, Arc<Mutex<WasmFsPlugin>>)>,
}

fn read_roots() -> Result<DiscoveredRoots, String> {
    let config_file = plugins_file_path();
    let config = plugins_file::load(&config_file).map_err(|error| error.to_string())?;
    let mut used: Vec<String> = Vec::new();
    let mut roots = Vec::new();
    collect_tc_roots(&config_file, &config, &mut used, &mut roots);
    let wasm = collect_wasm_roots(&config_file, &config, &mut used, &mut roots);
    Ok(DiscoveredRoots { roots, wasm })
}

/// Appends one root per enabled WFX plugin (`[[fs]]`), in list order. A plugin
/// that cannot be opened or does not name itself is skipped with a warning.
fn collect_tc_roots(
    config_file: &Path,
    config: &plugins_file::PluginsFile,
    used: &mut Vec<String>,
    roots: &mut Vec<FsRoot>,
) {
    for plugin in config.fs.iter().filter(|plugin| plugin.enabled) {
        let dll = absolute(&plugin.path, config_file);
        let ini = paths::tc_ini_dir().join(format!("{}.ini", plugin.id));
        let viewer = match TcFsPlugin::open(
            &dll,
            TcOptions {
                ini_name: ini,
                bridge: None,
                timeouts: listing_timeouts(),
            },
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "file system plugin {} could not be opened for the sidebar: {error}",
                    plugin.id
                );
                continue;
            }
        };
        let own_name = match viewer.root_name() {
            Ok(name) => name,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "file system plugin {} did not say its root name: {error}",
                    plugin.id
                );
                continue;
            }
        };
        // A `root_name` in plugins.toml overrides the plugin's own; an empty
        // one (or a plugin without FsGetDefRootName) falls back to the id.
        let base = if plugin.root_name.trim().is_empty() {
            if own_name.trim().is_empty() {
                plugin.id.clone()
            } else {
                own_name.trim().to_string()
            }
        } else {
            plugin.root_name.trim().to_string()
        };
        let name = unique_name(&base, used);
        used.push(name.clone());
        roots.push(FsRoot {
            id: plugin.id.clone(),
            path: format!("{ROOTS}{name}"),
            name,
            backend: FsBackend::Tc,
        });
        // The short-lived bridge that asked for the root name ends here.
    }
}

/// Appends one root per enabled `[[wasm]]` entry whose manifest has the `fs`
/// kind, after the WFX roots, and returns the opened hosts keyed by
/// root path. An entry whose manifest or component is missing is skipped with
/// a warning; it never takes the WFX roots down with it.
fn collect_wasm_roots(
    config_file: &Path,
    config: &plugins_file::PluginsFile,
    used: &mut Vec<String>,
    roots: &mut Vec<FsRoot>,
) -> Vec<(String, Arc<Mutex<WasmFsPlugin>>)> {
    let mut opened = Vec::new();
    let data_base = wasm_data_base(config_file);
    for plugin in config.wasm.iter().filter(|plugin| plugin.enabled) {
        let dir = wasm_content::resolve_path(config_file.parent(), &plugin.path);
        let (manifest, wasm) = match wasm_content::files(&dir) {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM plugin {} was not added to the plugin roots: {error}",
                    plugin.id
                );
                continue;
            }
        };
        if !manifest.has_kind("fs") {
            continue;
        }
        let per_plugin = data_base.join(&plugin.id);
        let options = HostOptions::new(
            &plugin.id,
            per_plugin.join("data"),
            per_plugin.join("cache"),
        );
        let mut viewer = match WasmFsPlugin::open(manifest.clone(), &wasm, options) {
            Ok(viewer) => viewer,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM filesystem plugin {} at {} could not be opened for the sidebar: {error}",
                    plugin.id,
                    dir.display()
                );
                continue;
            }
        };
        // The manifest's `[fs] root_name` is already applied by `root_name`;
        // a guest that does not answer (or answers blank) falls back to the
        // manifest name, then the id.
        let named = viewer.root_name();
        let (own_name, usable) = match named {
            Ok(name) => {
                let trimmed = name.trim().to_string();
                ((!trimmed.is_empty()).then_some(trimmed), true)
            }
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM filesystem plugin {} did not say its root name: {error}",
                    plugin.id
                );
                (None, false)
            }
        };
        let base = wasm_root_base(own_name.as_deref(), &manifest.name, &plugin.id);
        let name = unique_name(&base, used);
        used.push(name.clone());
        let path = format!("{ROOTS}{name}");
        roots.push(FsRoot {
            id: plugin.id.clone(),
            name,
            path: path.clone(),
            backend: FsBackend::Wasm(Box::new(WasmRoot {
                dir,
                wasm,
                manifest,
            })),
        });
        if usable {
            opened.push((path, Arc::new(Mutex::new(viewer))));
        }
    }
    opened
}

/// The display name a WASM root gets before [`unique_name`]: the guest's
/// `root_name` (with the manifest's `[fs] root_name` override already applied
/// by the host), else the manifest's `name`, else the id in `plugins.toml`.
fn wasm_root_base(own_name: Option<&str>, manifest_name: &str, id: &str) -> String {
    if let Some(name) = own_name.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    let manifest_name = manifest_name.trim();
    if manifest_name.is_empty() {
        id.to_owned()
    } else {
        manifest_name.to_owned()
    }
}

/// `base`, or `base (2)`, `base (3)`… when an earlier root already has the
/// name (case-insensitively, as Windows compares folder names).
fn unique_name(base: &str, used: &[String]) -> String {
    let taken = |name: &str| used.iter().any(|known| known.eq_ignore_ascii_case(name));
    if !taken(base) {
        return base.to_owned();
    }
    let mut number = 2_u32;
    loop {
        let candidate = format!("{base} ({number})");
        if !taken(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// A plugin path made full: relative entries are relative to `plugins.toml`,
/// as everywhere else.
fn absolute(path: &Path, config_file: &Path) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        config_file
            .parent()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|| path.to_path_buf())
    }
}

/// Windows file-time ticks to Unix seconds, saturating at 0 for none or before
/// 1970 (an entry with no reported time shows as the epoch rather than failing).
fn filetime_to_unix(ticks: Option<u64>) -> u64 {
    let Some(ticks) = ticks else {
        return 0;
    };
    (ticks / 10_000_000).saturating_sub(FILETIME_UNIX_OFFSET)
}

/// The bridge of an enabled plugin, started on first use and kept for the
/// run. `invalidate_roots` clears the map (letting each bridge shut its
/// plugin down) when `plugins.toml` changes.
fn plugin_for(root: &FsRoot) -> Result<Arc<TcFsPlugin>, String> {
    // A WASM root must never be handed to the TC bridge, even when a WFX
    // plugin happens to share its id.
    if root.is_wasm() {
        return Err(format!(
            "the plugin root {:?} is not a WFX file system plugin",
            root.name
        ));
    }
    if let Some(found) = lock(sessions()).get(&root.id) {
        return Ok(Arc::clone(found));
    }
    let config_file = plugins_file_path();
    let config = plugins_file::load(&config_file).map_err(|error| error.to_string())?;
    let Some(plugin) = config.fs_plugin(&root.id).filter(|plugin| plugin.enabled) else {
        return Err(format!("the file system plugin {} is not enabled", root.id));
    };
    let dll = absolute(&plugin.path, &config_file);
    let ini = paths::tc_ini_dir().join(format!("{}.ini", plugin.id));
    let opened = TcFsPlugin::open(
        &dll,
        TcOptions {
            ini_name: ini,
            bridge: None,
            timeouts: listing_timeouts(),
        },
    )
    .map_err(|error| error.to_string())?;
    let opened = Arc::new(opened);
    lock(sessions()).insert(root.id.clone(), Arc::clone(&opened));
    watch_progress(&opened);
    Ok(opened)
}

/// The cached WASM filesystem host of a root, opened on first use. The host
/// opened while the root was discovered is already in `wasm_sessions`, so the
/// first listing does not compile the component again; after an invalidation
/// the component is opened and cached afresh.
fn wasm_plugin_for(root: &FsRoot) -> Result<Arc<Mutex<WasmFsPlugin>>, String> {
    let FsBackend::Wasm(wasm_root) = &root.backend else {
        return Err(format!(
            "the plugin root {:?} is not a WASM filesystem plugin",
            root.name
        ));
    };
    let WasmRoot {
        dir,
        wasm,
        manifest,
    } = wasm_root.as_ref();
    if let Some(found) = lock(wasm_sessions()).get(&root.path) {
        return Ok(Arc::clone(found));
    }
    let per_plugin = wasm_data_base(&plugins_file_path()).join(&root.id);
    let options = HostOptions::new(&root.id, per_plugin.join("data"), per_plugin.join("cache"));
    let opened = WasmFsPlugin::open(manifest.clone(), wasm, options).map_err(|error| {
        format!(
            "WASM filesystem plugin {} at {} could not be opened: {error}",
            root.id,
            dir.display()
        )
    })?;
    let opened = Arc::new(Mutex::new(opened));
    lock(wasm_sessions()).insert(root.path.clone(), Arc::clone(&opened));
    Ok(opened)
}

/// Runs one blocking call on the root's WASM filesystem host. A trap or a
/// watchdog timeout leaves the wasmtime instance unusable, so the cached host
/// is dropped and the next call opens a fresh one; a guest plugin error (a
/// missing folder, say) keeps the healthy instance cached. A user cancellation
/// is not a fault either: it keeps the cached host and is reported as the
/// bare `"cancelled"` marker the transfer worker and its callers classify on.
fn with_wasm_plugin<T>(
    root: &FsRoot,
    action: impl FnOnce(&mut WasmFsPlugin) -> Result<T, HostError>,
) -> Result<T, String> {
    let slot = wasm_plugin_for(root)?;
    let outcome = {
        let mut plugin = lock(slot.as_ref());
        action(&mut plugin)
    };
    match outcome {
        Ok(value) => Ok(value),
        Err(error) => {
            if matches!(error, HostError::Wasm(_) | HostError::Timeout(_)) {
                lock(wasm_sessions()).remove(&root.path);
            }
            Err(match error {
                HostError::Cancelled => "cancelled".to_owned(),
                other => other.to_string(),
            })
        }
    }
}

/// Keeps the cancellation marker exact when a WASM transfer fails: a user
/// cancellation stays the bare `"cancelled"` string, never `"path: cancelled"`,
/// while any other error names the local path involved.
fn wasm_transfer_error(context: impl std::fmt::Display, error: String) -> String {
    if error == "cancelled" {
        error
    } else {
        format!("{context}: {error}")
    }
}

/// Whether `path` is inside a WASM filesystem root; local paths, the root
/// list and WFX paths are not.
fn is_wasm_location(path: &str) -> bool {
    resolve(path).is_ok_and(|(root, _)| root.is_wasm())
}

/// A `'static` reporter for one WASM file's `get-file` / `put-file` call. It
/// mirrors the guest's cumulative per-file `(done, total)` into the shared
/// [`TransferProgress`] board and answers the guest with `false` when the user
/// cancelled — including while it is blocked in `wait()` on Pause.
///
/// The board's `done` accumulates bytes across every file of the batch; its
/// `total` grows by each file's announced size once (the guest reports a
/// per-file total while the dialog's bar compares the whole batch), so a
/// single-file transfer ends at exactly `size / size` and a folder transfer
/// sums the files it has seen so far. `limit` caps what a guest may claim for
/// the current file: `Some(data.len())` for uploads and
/// `Some(MAX_TRANSFER_BYTES)` for downloads, the most the host can return.
fn wasm_progress_callback(
    progress: &Arc<TransferProgress>,
    limit: Option<u64>,
) -> impl FnMut(u64, Option<u64>) -> bool + Send + 'static {
    let board = Arc::clone(progress);
    let mut last_done = 0_u64;
    let mut file_total = 0_u64;
    move |done, total| {
        let cap = limit.unwrap_or(u64::MAX);
        let reported_total = total.map(|total| total.min(cap));
        // Grow the total first, so a report that starts a new file cannot
        // briefly show more bytes done than expected.
        if let Some(total) = reported_total
            && total > file_total
        {
            board.set_total(board.snapshot().total.saturating_add(total - file_total));
            file_total = total;
        }
        let mut done = done.min(cap);
        if let Some(total) = reported_total {
            done = done.min(total);
        }
        // `done` is cumulative within the current file: add only the delta
        // since the previous report and never move the bar backwards.
        let done = done.max(last_done);
        board.add_bytes(done - last_done);
        last_done = done;
        // A paused board blocks here until it is resumed; a Cancel (also while
        // paused) makes `wait` fail so the guest is told to abort its chunk.
        board.wait().is_ok()
    }
}

/// Reads one plugin-internal file of a WASM root into memory (`get-file`).
/// The host caps a transfer at [`MAX_TRANSFER_BYTES`]. With `progress`, the
/// guest's byte reports feed the board and a mid-file Cancel answers the guest
/// with `false` (the call then fails with `"cancelled"`); without it (preview,
/// materialize, upload-back) the plain no-progress transfer is used.
fn wasm_read_file(
    root: &FsRoot,
    internal: &str,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<Vec<u8>, String> {
    let Some(progress) = progress else {
        return with_wasm_plugin(root, |plugin| plugin.get_file(internal, 0));
    };
    let on_progress = wasm_progress_callback(progress, Some(MAX_TRANSFER_BYTES));
    with_wasm_plugin(root, |plugin| {
        plugin.get_file_with_progress(internal, 0, on_progress)
    })
}

/// Uploads `data` to one plugin-internal file of a WASM root (`put-file`,
/// offset 0, replacing an existing file when `overwrite`). The host refuses
/// more than [`MAX_TRANSFER_BYTES`]; checking here too keeps an oversized local
/// file out of the guest altogether. With `progress`, the guest's byte reports
/// feed the board and a mid-file Cancel answers the guest with `false`, which
/// SampleFS turns into an `aborted` reply without committing the upload.
fn wasm_write_file(
    root: &FsRoot,
    internal: &str,
    data: &[u8],
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    if data.len() as u64 > MAX_TRANSFER_BYTES {
        return Err(format!(
            "upload to {internal:?} exceeds the {MAX_TRANSFER_BYTES}-byte transfer limit"
        ));
    }
    let Some(progress) = progress else {
        return with_wasm_plugin(root, |plugin| plugin.put_file(internal, data, overwrite, 0));
    };
    let on_progress = wasm_progress_callback(progress, Some(data.len() as u64));
    with_wasm_plugin(root, |plugin| {
        plugin.put_file_with_progress(internal, data, overwrite, 0, on_progress)
    })
}

/// The progress board of the plugin transfer that is running now, if any.
/// Progress callbacks arrive on the bridge's reader thread and update its
/// detail line while the worker waits inside `FsGetFileW`/`FsPutFileW`.
static ACTIVE_TRANSFER: Mutex<Option<Weak<TransferProgress>>> = Mutex::new(None);

/// Names the board the running plugin transfer reports to (`None` when it
/// finished).
pub(crate) fn set_transfer_progress(progress: Option<&Arc<TransferProgress>>) {
    *lock(&ACTIVE_TRANSFER) = progress.map(Arc::downgrade);
}

/// Reads the `tProgressProcW` events of one cached bridge session and writes
/// them into the active transfer's detail line. Ends when the bridge does.
fn watch_progress(plugin: &TcFsPlugin) {
    let receiver = plugin.subscribe_progress();
    std::thread::spawn(move || {
        while let Ok(event) = receiver.recv() {
            let Some(board) = lock(&ACTIVE_TRANSFER).as_ref().and_then(Weak::upgrade) else {
                continue;
            };
            let source = last_component(&event.source);
            let target = last_component(&event.target);
            let percent = event.percent.clamp(0, 100);
            board.set_detail(format!("{source} → {target} · {percent}%"));
        }
    });
}

fn last_component(text: &str) -> &str {
    text.rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(text)
}

/// Ends the cached bridges of the plugins involved in a transfer the user
/// cancelled, on a worker thread. A plugin blocked inside one large
/// `FsGetFileW` answers at once when its bridge ends; the next call starts a
/// fresh bridge and the transfer worker stops because its board is cancelled.
pub(crate) fn kill_transfer_bridges(paths: &[PathBuf]) {
    let mut ids: Vec<String> = Vec::new();
    for path in paths {
        if let Ok((root, _)) = resolve(&path.to_string_lossy())
            && !root.is_wasm()
            && !ids.contains(&root.id)
        {
            ids.push(root.id);
        }
    }
    let plugins: Vec<Arc<TcFsPlugin>> = {
        let sessions = lock(sessions());
        ids.iter()
            .filter_map(|id| sessions.get(id).cloned())
            .collect()
    };
    if plugins.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for plugin in plugins {
            plugin.kill_bridge();
        }
    });
}

/// The root and the plugin-internal path of an explorer plugin path.
fn resolve(path: &str) -> Result<(FsRoot, String), String> {
    let Some(location) = locate(path) else {
        return Err(format!("not a plugin path: {path}"));
    };
    let Location::Plugin { root, internal } = location else {
        return Err("the plugin root list is not a plugin directory".into());
    };
    let roots = roots()?;
    let Some(found) = roots
        .iter()
        .find(|known| known.name.eq_ignore_ascii_case(root))
        .cloned()
    else {
        return Err(format!("the plugin root {root:?} is not enabled"));
    };
    Ok((found, internal))
}

/// The `\\\` list: one folder row per enabled root, WFX first and WASM `fs`
/// roots after them.
fn root_entries(roots: &[FsRoot]) -> Vec<FileEntryDto> {
    roots
        .iter()
        .map(|root| FileEntryDto {
            name: root.name.clone(),
            path: root.path.clone(),
            kind: "dir".into(),
            size: 0,
            modified: 0,
        })
        .collect()
}

/// The explorer row of one WASM filesystem entry. Folders have no size; a
/// file whose guest did not report a size shows 0. A modification time before
/// 1970 (or none) shows as the epoch.
fn wasm_entry_dto(base: &str, entry: WasmFsEntry) -> FileEntryDto {
    let dir = entry.attrs.directory;
    FileEntryDto {
        name: entry.name.clone(),
        path: format!("{base}\\{}", entry.name),
        kind: if dir { "dir".into() } else { "file".into() },
        size: if dir { 0 } else { entry.size.unwrap_or(0) },
        modified: entry
            .modified
            .map(|time| time.seconds.max(0) as u64)
            .unwrap_or(0),
    }
}

/// Lists one plugin location for the explorer: `\\\` gives the enabled roots as
/// folders; `\\\Root[\Sub]` asks that plugin for the directory. Blocking —
/// called on the listing worker thread, never on the UI thread.
pub(crate) fn read_location(path: &str) -> Result<Vec<FileEntryDto>, String> {
    let Some(location) = locate(path) else {
        return Err(format!("not a plugin path: {path}"));
    };
    match location {
        Location::Roots => Ok(root_entries(&roots()?)),
        Location::Plugin { .. } => {
            let (root, internal) = resolve(path)?;
            // The explorer path of the directory just listed: `\\\Root` or
            // `\\\Root\Sub` (no trailing separator), so child paths are this
            // plus one backslash and the entry's name.
            let base = path.trim_end_matches('\\');
            match &root.backend {
                FsBackend::Tc => {
                    // The bridge session stays cached; a crash or a watchdog
                    // timeout is handled inside the host.
                    let plugin = plugin_for(&root)?;
                    let entries = plugin.list(&internal).map_err(|error| error.to_string())?;
                    let mut out = Vec::with_capacity(entries.len());
                    for entry in entries {
                        let dir = entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                        out.push(FileEntryDto {
                            name: entry.name.clone(),
                            path: format!("{base}\\{}", entry.name),
                            kind: if dir { "dir".into() } else { "file".into() },
                            size: if dir { 0 } else { entry.size },
                            modified: filetime_to_unix(entry.last_write),
                        });
                    }
                    Ok(out)
                }
                FsBackend::Wasm(_) => {
                    let entries = with_wasm_plugin(&root, |plugin| plugin.list(&internal, 64))?;
                    Ok(entries
                        .into_iter()
                        .map(|entry| wasm_entry_dto(base, entry))
                        .collect())
                }
            }
        }
    }
}

/// Where downloaded copies of plugin files live: below the profile so it is
/// writable even where the system temp folder is not, and removed with the
/// profile's cache.
fn open_cache_dir() -> PathBuf {
    // Tests keep their downloaded copies and transfer scratch below the
    // scratch profile too, never in the user's real cache.
    #[cfg(test)]
    if let Some(config_file) = lock(&TEST_PLUGINS_FILE).clone() {
        return config_file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("cache")
            .join("wfx-open");
    }
    paths::active_config_dir().join("cache").join("wfx-open")
}

/// A small stable hash (FNV-1a, 64 bit) so a plugin file's whole path picks
/// its cache folder without bringing in a dependency.
fn cache_key(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The file name of a downloaded plugin file, with anything Windows would not
/// accept in a file name replaced, so preview/Shell code that looks at the
/// extension keeps working.
fn download_name(internal: &str) -> String {
    let raw = internal.rsplit('\\').next().unwrap_or("file");
    let cleaned: String = raw
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "file".to_owned()
    } else {
        cleaned
    }
}

/// Downloads a plugin file (`FsGetFileW` for WFX, `get-file` over WASI streams
/// for WASM) to a local copy for preview, the built-in viewer or the system's
/// default program, and returns that copy. Both backends use the same cache
/// layout below the profile, so F3, the preview pane and upload-back after an
/// edit work the same way. Blocking: call from a background worker, never the
/// UI thread.
pub(crate) fn materialize(path: &str) -> Result<PathBuf, String> {
    let (root, internal) = resolve(path)?;
    if internal == "\\" || internal.ends_with('\\') {
        return Err("a plugin directory can not be downloaded as a file".into());
    }
    let directory = open_cache_dir()
        .join(&root.id)
        .join(format!("{:016x}", cache_key(&internal)));
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{} could not be made: {error}", directory.display()))?;
    let target = directory.join(download_name(&internal));
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            if let Err(error) = plugin.download(&internal, &target, true) {
                let _ = std::fs::remove_file(&target);
                return Err(error.to_string());
            }
        }
        FsBackend::Wasm(_) => {
            let bytes = match wasm_read_file(&root, &internal, None) {
                Ok(bytes) => bytes,
                Err(error) => {
                    // Do not leave an older copy of the file where a viewer
                    // would open it as if it were the current one.
                    let _ = std::fs::remove_file(&target);
                    return Err(error);
                }
            };
            if let Err(error) = std::fs::write(&target, &bytes) {
                let _ = std::fs::remove_file(&target);
                return Err(format!(
                    "{} could not be written: {error}",
                    target.display()
                ));
            }
        }
    }
    Ok(target)
}

/// What opening a plugin file with Enter/a double click led to.
#[derive(Debug)]
pub(crate) enum OpenedPlugin {
    /// The plugin handled the open itself (`FS_EXEC_OK`); refresh the pane.
    Done,
    /// A local copy the host downloads and opens (`FS_EXEC_YOURSELF`).
    Local(PathBuf),
    /// The plugin points at another place (`FS_EXEC_SYMLINK`); the explorer
    /// path to go to, which may be a plugin path or a local/UNC path.
    Navigate(String),
}

/// Turns where a plugin's `open` sent the explorer into an explorer path: an
/// explorer plugin path stays as it is, a plugin-internal path (`\子目录`)
/// gets the root put back, and anything else (a local or UNC path) stays as
/// given. A trailing separator is dropped.
fn navigate_target(root: &FsRoot, target: &str) -> String {
    let app_path = if target.starts_with(ROOTS) {
        // Already an explorer plugin path.
        target.to_string()
    } else if target.starts_with('\\') {
        // A plugin-internal path like `\子目录`: put the root back.
        format!("{}{}", root.path, target)
    } else {
        // A local drive or UNC path the plugin wants the pane at.
        target.to_string()
    };
    app_path.trim_end_matches('\\').to_string()
}

/// Have the plugin open a file (`FsExecuteFileW` with `open` for WFX,
/// `fs-provider::execute(open)` for WASM) and say what to do next. Blocking;
/// call from a background worker.
pub(crate) fn open_file(path: &str) -> Result<OpenedPlugin, String> {
    let (root, internal) = resolve(path)?;
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            let outcome = plugin
                .execute(&internal, "open")
                .map_err(|error| error.to_string())?;
            match outcome {
                FsExecuteResult::Done => Ok(OpenedPlugin::Done),
                FsExecuteResult::OpenLocally => Ok(OpenedPlugin::Local(materialize(path)?)),
                FsExecuteResult::Navigate(target) => {
                    Ok(OpenedPlugin::Navigate(navigate_target(&root, &target)))
                }
            }
        }
        FsBackend::Wasm(_) => {
            let outcome =
                with_wasm_plugin(&root, |plugin| plugin.execute(&internal, WasmFsVerb::Open))?;
            wasm_opened(&root, outcome, path)
        }
    }
}

/// What a WASM filesystem plugin's answer to `open` means for the explorer.
/// `OpenLocally` downloads the file with `get-file` and hands back the local
/// copy (`materialize`), just like the TC bridge's `FS_EXEC_YOURSELF`.
fn wasm_opened(root: &FsRoot, outcome: WasmExecResult, path: &str) -> Result<OpenedPlugin, String> {
    match outcome {
        WasmExecResult::Done => Ok(OpenedPlugin::Done),
        WasmExecResult::OpenLocally => Ok(OpenedPlugin::Local(materialize(path)?)),
        WasmExecResult::Navigate(target) => {
            Ok(OpenedPlugin::Navigate(navigate_target(root, &target)))
        }
    }
}

/// `FsPutFileW` (WFX) / `put-file` (WASM) with overwrite: sends the local copy
/// of an opened plugin file back over the original after the user confirmed it
/// changed. Blocking; call from a background worker.
pub(crate) fn upload_back(plugin_path: &str, local: &Path) -> Result<(), String> {
    let (root, internal) = resolve(plugin_path)?;
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            plugin
                .upload(local, &internal, true)
                .map_err(|error| format!("{}: {error}", local.display()))
        }
        FsBackend::Wasm(_) => {
            if let Ok(metadata) = std::fs::metadata(local)
                && metadata.len() > MAX_TRANSFER_BYTES
            {
                return Err(format!(
                    "{}: upload exceeds the {MAX_TRANSFER_BYTES}-byte transfer limit",
                    local.display()
                ));
            }
            let bytes =
                std::fs::read(local).map_err(|error| format!("{}: {error}", local.display()))?;
            wasm_write_file(&root, &internal, &bytes, true, None)
                .map_err(|error| format!("{}: {error}", local.display()))
        }
    }
}

/// `FsGetPreviewBitmapW` (WFX) / `fs-provider::preview` (WASM): the preview
/// bitmap a file system plugin draws for a file or folder in thumbnail view.
/// Blocking (a bridge or guest call); called on the thumbnail worker thread.
/// `None` when the plugin makes none, or does not export the function.
pub(crate) fn preview_bitmap(path: &str, edge: u32) -> Option<gpui::RenderImage> {
    let edge = edge.clamp(32, 1024);
    let (root, internal) = resolve(path).ok()?;
    match &root.backend {
        FsBackend::Tc => {
            let edge = edge as i32;
            let plugin = plugin_for(&root).ok()?;
            let shot = plugin.preview_bitmap(&internal, edge, edge).ok()??;
            bitmap_image(shot.width, shot.height, shot.bgra)
        }
        FsBackend::Wasm(_) => {
            let shot =
                with_wasm_plugin(&root, |plugin| plugin.preview(&internal, edge, edge)).ok()??;
            rgba_image(shot.width, shot.height, shot.rgba)
        }
    }
}

/// The bridge hands pixels over in GDI's BGRA order; the image buffer wants
/// RGBA. Swapping the red and blue bytes here keeps colours true for both the
/// plugin's preview bitmaps and its custom icons.
fn bitmap_image(width: u32, height: u32, mut bgra: Vec<u8>) -> Option<gpui::RenderImage> {
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    super::thumbnails::render_image(width, height, bgra)
}

/// Pixels a WASM plugin returns through the host (`WasmImage::rgba`) are
/// straight RGBA, while GPUI's image buffer is premultiplied BGRA — the same
/// layout the TC bridge's GDI bitmaps and the image/PDF loaders produce.
/// Premultiply and swap red and blue here, or a WASM icon or preview would
/// show its colours wrong (the samplefs blue icon rendered orange in the app
/// before this conversion).
pub(crate) fn rgba_image(width: u32, height: u32, rgba: Vec<u8>) -> Option<gpui::RenderImage> {
    if rgba.len() != width as usize * height as usize * 4 {
        return None;
    }
    let mut bgra = rgba;
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        let premultiply = |channel: u8| ((u16::from(channel) * alpha + 127) / 255) as u8;
        let (red, green, blue) = (pixel[0], pixel[1], pixel[2]);
        pixel[0] = premultiply(blue);
        pixel[1] = premultiply(green);
        pixel[2] = premultiply(red);
    }
    super::thumbnails::render_image(width, height, bgra)
}

/// `FsExtractCustomIconW` (WFX) / `fs-provider::icon` (WASM): the icon the
/// plugin draws for a file or folder, `None` when it has none (the caller
/// falls back to the built-in glyph).
pub(crate) fn custom_icon(path: &str, edge: u32) -> Option<gpui::RenderImage> {
    let (root, internal) = resolve(path).ok()?;
    match &root.backend {
        FsBackend::Tc => {
            let small = edge <= 24;
            let plugin = plugin_for(&root).ok()?;
            let shot = plugin.custom_icon(&internal, small).ok()??;
            bitmap_image(shot.width, shot.height, shot.bgra)
        }
        FsBackend::Wasm(_) => {
            let shot = with_wasm_plugin(&root, |plugin| plugin.icon(&internal, edge)).ok()??;
            rgba_image(shot.width, shot.height, shot.rgba)
        }
    }
}

/// Whether `path` is a folder in the plugin: a WFX listing of it succeeds, and
/// for a WASM root the entry is found as a directory in its parent's listing
/// (the root itself always is). Blocking: only call on a background worker.
pub(crate) fn is_directory(path: &str) -> bool {
    let Ok((root, internal)) = resolve(path) else {
        return false;
    };
    match &root.backend {
        FsBackend::Tc => {
            let Ok(plugin) = plugin_for(&root) else {
                return false;
            };
            plugin.list(&internal).is_ok()
        }
        FsBackend::Wasm(_) => {
            let trimmed = internal.trim_end_matches('\\');
            // The root of a WASM filesystem is a directory by definition.
            if trimmed.is_empty() {
                return true;
            }
            let Some((parent, name)) = trimmed.rsplit_once('\\') else {
                return false;
            };
            let parent = if parent.is_empty() { "\\" } else { parent };
            let Ok(entries) = with_wasm_plugin(&root, |plugin| plugin.list(parent, 64)) else {
                return false;
            };
            entries
                .iter()
                .any(|entry| entry.name == name && entry.attrs.directory)
        }
    }
}

/// `FsContentGetValueW`: one content column of one plugin file. `None` when
/// the value is empty or the path belongs to another plugin.
pub(crate) fn content_value(
    path: &str,
    plugin_id: &str,
    field: i32,
    unit: i32,
) -> Option<nohrs_plugins::tc::FsContentValue> {
    let (root, internal) = resolve(path).ok()?;
    // WASM filesystem roots have no TC content columns in this slice.
    if root.is_wasm() {
        return None;
    }
    if root.id != plugin_id {
        return None;
    }
    let plugin = plugin_for(&root).ok()?;
    plugin.content_value(&internal, field, unit).ok().flatten()
}

/// Inside a plugin every path is backslash-separated and starts at `\`.
fn child_internal(parent: &str, name: &str) -> String {
    let parent = parent.trim_end_matches('\\');
    format!("{parent}\\{name}")
}

/// A plugin-internal path with its trailing separator removed. The root stays
/// `\`; every other path becomes `\Name` / `\Dir\Name`.
fn canonical_internal(internal: &str) -> &str {
    let trimmed = internal.trim_end_matches('\\');
    if trimmed.is_empty() { "\\" } else { trimmed }
}

/// A name typed by the user for a new folder or a rename: one path component,
/// nothing Windows or a plugin could read as a path of its own.
fn valid_child_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(format!("the name {name:?} is not a valid file name"));
    }
    Ok(name)
}

/// `FsMkDirW` (WFX) / `make-dir` (WASM): creates one folder in the plugin
/// directory `cwd`. Blocking.
pub(crate) fn create_folder(cwd: &str, name: &str) -> Result<(), String> {
    let (root, internal) = resolve(cwd)?;
    let name = valid_child_name(name)?;
    let target = child_internal(&internal, name);
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            plugin.mkdir(&target).map_err(|error| error.to_string())
        }
        FsBackend::Wasm(_) => with_wasm_plugin(&root, |plugin| plugin.make_dir(&target)),
    }
}

/// `FsRenMovFileW` (WFX) / `transfer-within` (WASM): renames a file or folder
/// inside its plugin. A WASM directory is copied to the new name child by
/// child and the old tree removed (the guest's `transfer-within` moves files
/// only). Returns the new explorer path. Blocking.
pub(crate) fn rename(old_path: &str, new_name: &str) -> Result<String, String> {
    let (root, internal) = resolve(old_path)?;
    let new_name = valid_child_name(new_name)?;
    let trimmed = canonical_internal(&internal);
    if trimmed == "\\" {
        return Err("a plugin root can not be renamed".into());
    }
    let Some((parent_internal, _old_name)) = trimmed.rsplit_once('\\') else {
        return Err("a plugin root can not be renamed".into());
    };
    let parent_internal = if parent_internal.is_empty() {
        "\\"
    } else {
        parent_internal
    };
    let target = child_internal(parent_internal, new_name);
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            plugin
                .rename(&internal, &target, false)
                .map_err(|error| error.to_string())?;
        }
        FsBackend::Wasm(_) => {
            if trimmed != target {
                wasm_copy_tree(&root, trimmed, &target, true, false, None)?;
            }
        }
    }
    let parent_app = old_path
        .trim_end_matches('\\')
        .rsplit_once('\\')
        .map(|(parent, _)| parent)
        .unwrap_or(ROOTS);
    Ok(format!("{parent_app}\\{new_name}"))
}

/// Lists a plugin directory that is known to be a directory; the entries come
/// back as `(name, is_dir)`.
fn dir_kinds(plugin: &TcFsPlugin, internal: &str) -> Result<Vec<(String, bool)>, String> {
    let entries = plugin.list(internal).map_err(|error| error.to_string())?;
    Ok(entries
        .into_iter()
        .map(|entry| (entry.name, entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0))
        .collect())
}

/// Removes a directory in the plugin, children first: `FsDeleteFileW` for
/// files and `FsRemoveDirW` for the folders (`FsRemoveDirW` only removes an
/// empty folder). Blocking; callers must have asked the user first — there is
/// no recycle bin in a plugin.
fn remove_tree(plugin: &TcFsPlugin, internal: &str, app_path: &str) -> Result<(), String> {
    if internal == "\\" {
        return Err("a plugin root can not be removed".into());
    }
    for (name, is_dir) in dir_kinds(plugin, internal)? {
        let child = child_internal(internal, &name);
        let child_app = format!("{}\\{}", app_path.trim_end_matches('\\'), name);
        if is_dir {
            remove_tree(plugin, &child, &child_app)?;
        } else {
            plugin
                .delete_file(&child)
                .map_err(|error| format!("{child_app}: {error}"))?;
        }
    }
    plugin
        .remove_dir(internal)
        .map_err(|error| format!("{app_path}: {error}"))
}

/// Permanently deletes plugin files/folders: `FsDeleteFileW`/`FsRemoveDirW`
/// for WFX, `delete`/`remove-dir` for WASM (children first, so non-empty
/// folders go too). Blocking; no recycle bin. Callers confirm first.
pub(crate) fn delete_paths(paths: &[String]) -> Result<(), String> {
    // Resolve every path first, as before: a bad path fails the whole delete
    // before anything is removed.
    let mut resolved = Vec::with_capacity(paths.len());
    for path in paths {
        let (root, internal) = resolve(path)?;
        resolved.push((path, root, internal));
    }
    for (path, root, internal) in resolved {
        match &root.backend {
            FsBackend::Tc => {
                let trimmed = internal.trim_end_matches('\\');
                let Some((parent_internal, name)) = trimmed.rsplit_once('\\') else {
                    return Err("a plugin root can not be deleted".into());
                };
                let parent_internal = if parent_internal.is_empty() {
                    "\\"
                } else {
                    parent_internal
                };
                let plugin = plugin_for(&root)?;
                let kinds = dir_kinds(&plugin, parent_internal)?;
                let Some((_, is_dir)) = kinds.iter().find(|(known, _)| known == name) else {
                    return Err(format!("{path}: no such file or folder in the plugin"));
                };
                if *is_dir {
                    remove_tree(&plugin, &internal, path)?;
                } else {
                    plugin
                        .delete_file(&internal)
                        .map_err(|error| format!("{path}: {error}"))?;
                }
            }
            FsBackend::Wasm(_) => {
                let trimmed = canonical_internal(&internal);
                if trimmed == "\\" {
                    return Err("a plugin root can not be deleted".into());
                }
                wasm_remove_tree(&root, trimmed, path)?;
            }
        }
    }
    Ok(())
}

/// The second, third… name a colliding copy gets (`notes.txt` →
/// `notes (2).txt`, `Docs` → `Docs (2)`).
fn numbered_name(name: &str, number: u32) -> String {
    let path = Path::new(name);
    match (
        path.file_stem().and_then(|stem| stem.to_str()),
        path.extension().and_then(|extension| extension.to_str()),
    ) {
        (Some(stem), Some(extension)) if !stem.is_empty() => {
            format!("{stem} ({number}).{extension}")
        }
        _ => format!("{name} ({number})"),
    }
}

/// A destination name in a plugin directory that no entry has yet
/// (case-insensitively, as Windows compares names).
fn free_wfx_name(dest_dir: &str, name: &str) -> Result<String, String> {
    let entries = read_location(dest_dir)?;
    let taken = |candidate: &str| {
        entries
            .iter()
            .any(|entry| entry.name.eq_ignore_ascii_case(candidate))
    };
    if !taken(name) {
        return Ok(name.to_owned());
    }
    let mut number = 2_u32;
    loop {
        let candidate = numbered_name(name, number);
        if !taken(&candidate) {
            return Ok(candidate);
        }
        number += 1;
    }
}

/// A destination name in a local folder that does not exist yet.
fn free_local_name(dest_dir: &Path, name: &str) -> String {
    let exists = |candidate: &str| std::fs::symlink_metadata(dest_dir.join(candidate)).is_ok();
    if !exists(name) {
        return name.to_owned();
    }
    let mut number = 2_u32;
    loop {
        let candidate = numbered_name(name, number);
        if !exists(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// Marks the current step and, for a pause or a Cancel, waits or stops here.
/// For WFX bridges this is between files (a bridge call carries no byte-level
/// progress); WASM `get-file` / `put-file` additionally check the same board
/// inside the guest call, through `wasm_progress_callback`. `Err("cancelled")`
/// is how the caller tells the user's Cancel from a failure.
fn transfer_step(progress: Option<&Arc<TransferProgress>>, detail: String) -> Result<(), String> {
    let Some(progress) = progress else {
        return Ok(());
    };
    progress.set_detail(detail);
    progress.wait().map_err(|_| "cancelled".to_string())
}

/// Whether a plugin-internal path of a WASM root is a directory: the root
/// always is, otherwise its parent's listing says so. A missing entry is not a
/// directory (the caller's next guest call reports it as not found).
fn wasm_internal_is_dir(root: &FsRoot, internal: &str) -> Result<bool, String> {
    let internal = canonical_internal(internal);
    if internal == "\\" {
        return Ok(true);
    }
    let Some((parent, name)) = internal.rsplit_once('\\') else {
        return Ok(false);
    };
    let parent = if parent.is_empty() { "\\" } else { parent };
    let entries = with_wasm_plugin(root, |plugin| plugin.list(parent, 64))?;
    Ok(entries
        .iter()
        .any(|entry| entry.name == name && entry.attrs.directory))
}

/// Deletes a WASM file or directory tree bottom-up: `delete` for files,
/// `remove-dir` for directories once their children are gone. The root itself
/// is never removed, and only names the guest listed are joined to paths.
fn wasm_remove_tree(root: &FsRoot, internal: &str, app_path: &str) -> Result<(), String> {
    let internal = canonical_internal(internal);
    if internal == "\\" {
        return Err("a plugin root can not be removed".into());
    }
    let is_dir =
        wasm_internal_is_dir(root, internal).map_err(|error| format!("{app_path}: {error}"))?;
    if !is_dir {
        return with_wasm_plugin(root, |plugin| plugin.delete(internal))
            .map_err(|error| format!("{app_path}: {error}"));
    }
    let entries = with_wasm_plugin(root, |plugin| plugin.list(internal, 64))
        .map_err(|error| format!("{app_path}: {error}"))?;
    for entry in entries {
        let child = child_internal(internal, &entry.name);
        let child_app = format!("{}\\{}", app_path.trim_end_matches('\\'), entry.name);
        if entry.attrs.directory {
            wasm_remove_tree(root, &child, &child_app)?;
        } else {
            with_wasm_plugin(root, |plugin| plugin.delete(&child))
                .map_err(|error| format!("{child_app}: {error}"))?;
        }
    }
    with_wasm_plugin(root, |plugin| plugin.remove_dir(internal))
        .map_err(|error| format!("{app_path}: {error}"))
}

/// Copies (or, when `move_it`, moves) one entry inside a WASM root: each file
/// goes through `transfer-within`; a directory is created with `make-dir` and
/// its children are copied recursively (the guest's `transfer-within` only
/// handles files), then the emptied source directory is removed with
/// `remove-dir` for a move. `transfer-within` carries no progress handle, so
/// a same-root copy or move reports only steps and completed files; a
/// cross-root move downloads and uploads through the byte-reporting helpers.
fn wasm_copy_tree(
    root: &FsRoot,
    from: &str,
    to: &str,
    move_it: bool,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let from = canonical_internal(from);
    let to = canonical_internal(to);
    let from_is_dir = wasm_internal_is_dir(root, from)?;
    // Copying or moving a folder into one of its own subfolders would recurse
    // forever: refuse before creating any destination directory.
    if from_is_dir
        && to.len() > from.len()
        && to.starts_with(from)
        && to.as_bytes()[from.len()] == b'\\'
    {
        return Err(format!("{to}: a folder can not be copied into itself"));
    }
    if !from_is_dir {
        with_wasm_plugin(root, |plugin| {
            plugin.transfer_within(from, to, move_it, overwrite)
        })
        .map_err(|error| format!("{to}: {error}"))?;
        if let Some(progress) = progress {
            progress.file_done();
        }
        return Ok(());
    }
    if overwrite && wasm_internal_is_dir(root, to).unwrap_or(false) {
        wasm_remove_tree(root, to, to)?;
    }
    with_wasm_plugin(root, |plugin| plugin.make_dir(to))
        .map_err(|error| format!("{to}: {error}"))?;
    let entries = with_wasm_plugin(root, |plugin| plugin.list(from, 64))?;
    for entry in entries {
        let child_from = child_internal(from, &entry.name);
        let child_to = child_internal(to, &entry.name);
        if entry.attrs.directory {
            wasm_copy_tree(root, &child_from, &child_to, move_it, overwrite, progress)?;
        } else {
            transfer_step(
                progress,
                format!("{} {}", if move_it { "移动" } else { "复制" }, entry.name),
            )?;
            with_wasm_plugin(root, |plugin| {
                plugin.transfer_within(&child_from, &child_to, move_it, overwrite)
            })
            .map_err(|error| format!("{child_to}: {error}"))?;
            if let Some(progress) = progress {
                progress.file_done();
            }
        }
    }
    if move_it {
        with_wasm_plugin(root, |plugin| plugin.remove_dir(from))
            .map_err(|error| format!("{from}: {error}"))?;
    }
    Ok(())
}

/// `put-file` for a file, or `make-dir` + each child for a folder, into a WASM
/// root. Mirrors [`upload_tree`] for the bridge.
fn wasm_upload_tree(
    root: &FsRoot,
    local: &Path,
    internal: &str,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let name = local
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if local.is_dir() {
        transfer_step(progress, format!("上传文件夹 {name}"))?;
        with_wasm_plugin(root, |plugin| plugin.make_dir(internal))
            .map_err(|error| format!("{}: {error}", local.display()))?;
        let mut children: Vec<_> = std::fs::read_dir(local)
            .map_err(|error| format!("{}: {error}", local.display()))?
            .flatten()
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let child_name = child.file_name().to_string_lossy().into_owned();
            wasm_upload_tree(
                root,
                &child.path(),
                &child_internal(internal, &child_name),
                overwrite,
                progress,
            )?;
        }
        Ok(())
    } else {
        transfer_step(progress, format!("上传 {name}"))?;
        if let Ok(metadata) = std::fs::metadata(local)
            && metadata.len() > MAX_TRANSFER_BYTES
        {
            return Err(format!(
                "{}: upload exceeds the {MAX_TRANSFER_BYTES}-byte transfer limit",
                local.display()
            ));
        }
        let bytes =
            std::fs::read(local).map_err(|error| format!("{}: {error}", local.display()))?;
        wasm_write_file(root, internal, &bytes, overwrite, progress)
            .map_err(|error| wasm_transfer_error(local.display(), error))?;
        if let Some(progress) = progress {
            progress.file_done();
        }
        Ok(())
    }
}

/// Writes a local file downloaded from a WASM root, refusing to overwrite an
/// existing local path unless `overwrite` is set.
fn write_local_file(dest: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
    if !overwrite && std::fs::symlink_metadata(dest).is_ok() {
        return Err(format!("{}: already exists", dest.display()));
    }
    std::fs::write(dest, bytes).map_err(|error| format!("{}: {error}", dest.display()))
}

/// `get-file` for a file, or a local folder + each child for a directory,
/// from a WASM root. Mirrors [`download_tree`] for the bridge: a directory is
/// recognised because `list` succeeds for it.
fn wasm_download_tree(
    root: &FsRoot,
    internal: &str,
    dest: &Path,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let internal = canonical_internal(internal);
    match with_wasm_plugin(root, |plugin| plugin.list(internal, 64)) {
        Ok(entries) => {
            std::fs::create_dir_all(dest)
                .map_err(|error| format!("{}: {error}", dest.display()))?;
            for entry in entries {
                let child = child_internal(internal, &entry.name);
                let child_dest = dest.join(&entry.name);
                if entry.attrs.directory {
                    wasm_download_tree(root, &child, &child_dest, overwrite, progress)?;
                } else {
                    transfer_step(progress, format!("下载 {}", entry.name))?;
                    let bytes = wasm_read_file(root, &child, progress)
                        .map_err(|error| wasm_transfer_error(child_dest.display(), error))?;
                    write_local_file(&child_dest, &bytes, overwrite)?;
                    if let Some(progress) = progress {
                        progress.file_done();
                    }
                }
            }
            Ok(())
        }
        Err(_) => {
            let name = dest
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            transfer_step(progress, format!("下载 {name}"))?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            let bytes = wasm_read_file(root, internal, progress)
                .map_err(|error| wasm_transfer_error(dest.display(), error))?;
            write_local_file(dest, &bytes, overwrite)?;
            if let Some(progress) = progress {
                progress.file_done();
            }
            Ok(())
        }
    }
}

/// Removes a local file or directory tree after a move into a WASM root
/// succeeded. Only called for a WASM destination; WFX cuts keep their existing
/// handling.
fn remove_local_source(path: &Path) -> Result<(), String> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    result.map_err(|error| format!("{}: {error}", path.display()))
}

/// `FsPutFileW` for a file, or `FsMkDirW` + each child for a folder.
fn upload_tree(
    plugin: &TcFsPlugin,
    local: &Path,
    internal: &str,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let name = local
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if local.is_dir() {
        transfer_step(progress, format!("上传文件夹 {name}"))?;
        plugin
            .mkdir(internal)
            .map_err(|error| format!("{}: {error}", local.display()))?;
        let mut children: Vec<_> = std::fs::read_dir(local)
            .map_err(|error| format!("{}: {error}", local.display()))?
            .flatten()
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let child_name = child.file_name().to_string_lossy().into_owned();
            upload_tree(
                plugin,
                &child.path(),
                &child_internal(internal, &child_name),
                overwrite,
                progress,
            )?;
        }
        Ok(())
    } else {
        transfer_step(progress, format!("上传 {name}"))?;
        plugin
            .upload(local, internal, overwrite)
            .map_err(|error| format!("{}: {error}", local.display()))?;
        if let Some(progress) = progress {
            progress.file_done();
        }
        Ok(())
    }
}

/// `FsGetFileW` for a file, or `FsMkDir` locally + each child for a folder.
fn download_tree(
    plugin: &TcFsPlugin,
    internal: &str,
    dest: &Path,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    match plugin.list(internal) {
        Ok(entries) => {
            std::fs::create_dir_all(dest)
                .map_err(|error| format!("{}: {error}", dest.display()))?;
            for entry in entries {
                let child = child_internal(internal, &entry.name);
                let child_dest = dest.join(&entry.name);
                if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    download_tree(plugin, &child, &child_dest, overwrite, progress)?;
                } else {
                    transfer_step(progress, format!("下载 {}", entry.name))?;
                    plugin
                        .download(&child, &child_dest, overwrite)
                        .map_err(|error| format!("{}: {error}", child_dest.display()))?;
                    if let Some(progress) = progress {
                        progress.file_done();
                    }
                }
            }
            Ok(())
        }
        Err(_) => {
            let name = dest
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            transfer_step(progress, format!("下载 {name}"))?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            plugin
                .download(internal, dest, overwrite)
                .map_err(|error| format!("{}: {error}", dest.display()))?;
            if let Some(progress) = progress {
                progress.file_done();
            }
            Ok(())
        }
    }
}

fn upload_to(
    source: &Path,
    dest_app: &str,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let (root, dest_internal) = resolve(dest_app)?;
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            upload_tree(&plugin, source, &dest_internal, overwrite, progress)
        }
        FsBackend::Wasm(_) => wasm_upload_tree(&root, source, &dest_internal, overwrite, progress),
    }
}

fn download_from(
    source_app: &str,
    dest: &Path,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let (root, internal) = resolve(source_app)?;
    match &root.backend {
        FsBackend::Tc => {
            let plugin = plugin_for(&root)?;
            download_tree(&plugin, &internal, dest, overwrite, progress)
        }
        FsBackend::Wasm(_) => wasm_download_tree(&root, &internal, dest, overwrite, progress),
    }
}

/// Copies or moves one plugin entry inside the same plugin
/// (`FsRenMovFileW` for WFX, `transfer-within` and a recursive tree copy for
/// WASM), or through a temp download + upload when source and destination
/// belong to different plugins/roots (WASM bytes take the same `get-file` /
/// `put-file` path).
fn copy_or_move_within(
    source_app: &str,
    dest_app: &str,
    move_it: bool,
    overwrite: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<(), String> {
    let (source_root, source_internal) = resolve(source_app)?;
    let (dest_root, dest_internal) = resolve(dest_app)?;
    if source_root.path == dest_root.path {
        let name = last_component(source_app);
        transfer_step(
            progress,
            format!("{} {name}", if move_it { "移动" } else { "复制" }),
        )?;
        return match &source_root.backend {
            FsBackend::Tc => {
                let plugin = plugin_for(&source_root)?;
                if move_it {
                    plugin
                        .rename(&source_internal, &dest_internal, overwrite)
                        .map_err(|error| error.to_string())
                } else {
                    plugin
                        .copy_within(&source_internal, &dest_internal, overwrite)
                        .map_err(|error| error.to_string())
                }
            }
            FsBackend::Wasm(_) => wasm_copy_tree(
                &source_root,
                &source_internal,
                &dest_internal,
                move_it,
                overwrite,
                progress,
            ),
        };
    }
    // A → B across plugins/roots: get to a temp copy, put into B, delete the
    // source when moving, then drop the temp copy.
    let temp_dir = open_cache_dir().join("transfer").join(format!(
        "{:016x}",
        cache_key(&format!("{source_app}>{dest_app}"))
    ));
    let _ = std::fs::remove_dir_all(&temp_dir);
    let local_copy = temp_dir.join(download_name(&source_internal));
    let result = (|| {
        download_from(source_app, &local_copy, true, progress)?;
        upload_to(&local_copy, dest_app, overwrite, progress)?;
        if move_it {
            delete_paths(&[source_app.to_owned()])?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

/// Copies or moves entries into `dest_dir`, which may be a plugin directory or
/// a local folder. Sources may come from a plugin or from local disk. Blocking —
/// call on a background worker, never the UI thread. Returns the target paths.
///
/// Collisions are numbered here (`name (2).ext`) rather than overwriting an
/// existing entry: a plugin transfer is not guided by the local conflict
/// dialog. A cut onto the same directory is a no-op.
pub(crate) fn transfer(
    sources: &[PathBuf],
    dest_dir: &str,
    move_it: bool,
    progress: Option<&Arc<TransferProgress>>,
) -> Result<Vec<String>, String> {
    let dest_is_wfx = is_location(dest_dir);
    // A cut onto a WASM folder removes the local source once the upload is
    // done; WFX cuts keep their existing handling.
    let dest_is_wasm = is_wasm_location(dest_dir);
    let mut targets = Vec::new();
    for source in sources {
        if let Some(progress) = progress
            && progress.cancelled()
        {
            return Err("cancelled".into());
        }
        let source_text = source.to_string_lossy().into_owned();
        let source_is_wfx = is_location(&source_text);
        let Some(name) = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            return Err(format!("{}: no file name", source.display()));
        };
        transfer_step(progress, format!("准备 {name}"))?;
        if dest_is_wfx {
            let dest_base = dest_dir.trim_end_matches('\\');
            if source_is_wfx {
                let source_base = source_text.trim_end_matches('\\');
                let same_dir = source_base
                    .rsplit_once('\\')
                    .is_some_and(|(parent, _)| parent.eq_ignore_ascii_case(dest_base));
                if same_dir && move_it {
                    continue;
                }
                let target_name = free_wfx_name(dest_dir, &name)?;
                let dest_app = format!("{dest_base}\\{target_name}");
                copy_or_move_within(&source_text, &dest_app, move_it, false, progress)?;
                targets.push(dest_app);
            } else {
                if !source.exists() {
                    return Err(format!("{}: no such file or folder", source.display()));
                }
                let target_name = free_wfx_name(dest_dir, &name)?;
                let dest_app = format!("{dest_base}\\{target_name}");
                upload_to(source, &dest_app, true, progress)?;
                if move_it && dest_is_wasm {
                    remove_local_source(source)?;
                }
                targets.push(dest_app);
            }
        } else {
            if !source_is_wfx {
                return Err("not a plugin transfer".into());
            }
            let local_dir = Path::new(dest_dir);
            let target_name = free_local_name(local_dir, &name);
            let dest = local_dir.join(&target_name);
            download_from(&source_text, &dest, true, progress)?;
            if move_it {
                delete_paths(std::slice::from_ref(&source_text))?;
            }
            targets.push(dest.to_string_lossy().into_owned());
        }
        if let Some(progress) = progress {
            progress.item_done();
        }
    }
    Ok(targets)
}

impl ExplorerPane {
    /// Asks the sidebar's plugin roots to load when they have not been asked
    /// for yet, or when `plugins.toml` changed since the last answer (the
    /// generation moved). The bridges answer on a worker thread; the sidebar
    /// redraws, and a pane sitting in a plugin directory re-reads it (or goes
    /// back to the root list when its plugin was removed/disabled).
    pub(crate) fn ensure_fs_roots(&mut self, cx: &mut Context<Self>) {
        let generation = roots_generation();
        if self.fs_roots_loaded && self.fs_roots_generation == generation {
            return;
        }
        self.fs_roots_loaded = true;
        self.fs_roots_generation = generation;
        let task = cx.background_spawn(async move { roots() });
        cx.spawn(async move |this, cx| {
            let loaded = task.await.unwrap_or_default();
            this.update(cx, |pane, cx| {
                if pane.fs_roots_generation != generation {
                    return;
                }
                pane.fs_roots = loaded.clone();
                if is_location(&pane.cwd) {
                    let still_known = match locate(&pane.cwd) {
                        Some(Location::Roots) => true,
                        Some(Location::Plugin { root, .. }) => loaded
                            .iter()
                            .any(|known| known.name.eq_ignore_ascii_case(root)),
                        None => false,
                    };
                    if !still_known {
                        pane.cwd = ROOTS.to_string();
                        pane.listed_cwd = None;
                    }
                    pane.reload(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_paths_and_subdirectories_break_where_the_sdk_says() {
        assert_eq!(locate(ROOTS), Some(Location::Roots));
        assert_eq!(
            locate("\\\\\\Uninstaller64"),
            Some(Location::Plugin {
                root: "Uninstaller64",
                internal: "\\".into()
            })
        );
        assert_eq!(
            locate("\\\\\\Uninstaller64\\"),
            Some(Location::Plugin {
                root: "Uninstaller64",
                internal: "\\".into()
            })
        );
        assert_eq!(
            locate("\\\\\\WebDAV\\Quick connection\\Sub"),
            Some(Location::Plugin {
                root: "WebDAV",
                internal: "\\Quick connection\\Sub".into()
            })
        );
        assert_eq!(locate("C:\\Windows"), None);
        assert_eq!(locate("\\\\server\\share"), None);
        assert_eq!(locate("\\\\\\\\"), None);
    }

    #[test]
    fn up_walks_out_of_the_plugin_tree() {
        assert_eq!(
            parent_location("\\\\\\WebDAV\\Quick connection\\Sub"),
            Some("\\\\\\WebDAV\\Quick connection".to_string())
        );
        assert_eq!(
            parent_location("\\\\\\WebDAV\\Quick connection"),
            Some("\\\\\\WebDAV".to_string())
        );
        assert_eq!(parent_location("\\\\\\WebDAV"), Some(ROOTS.to_string()));
        assert_eq!(
            parent_location(ROOTS),
            Some(super::super::places::THIS_PC.to_string())
        );
        assert_eq!(parent_location("C:\\Windows"), None);
    }

    #[test]
    fn a_root_name_taken_already_gets_a_number() {
        let used = vec!["WebDAV".to_string(), "WebDAV (2)".to_string()];
        assert_eq!(unique_name("Uninstaller64", &used), "Uninstaller64");
        assert_eq!(unique_name("WebDAV", &used), "WebDAV (3)");
        // Compared without case, as Windows compares folder names.
        assert_eq!(unique_name("webdav", &used), "webdav (3)");
    }

    #[test]
    fn file_times_become_unix_seconds() {
        assert_eq!(filetime_to_unix(None), 0);
        assert_eq!(filetime_to_unix(Some(0)), 0);
        // 1970-01-01T00:00:00Z in Windows file time: 11644473600 seconds.
        assert_eq!(filetime_to_unix(Some(116_444_736_000_000_000)), 0);
        assert_eq!(
            filetime_to_unix(Some(116_444_736_000_000_000 + 10_000_000)),
            1
        );
    }

    #[test]
    fn a_location_path_has_the_root_name_and_type() {
        // The list is built from bridge entries; the shape of a path is the
        // same rule as `read_location`: base plus a backslash plus the name.
        let base = "\\\\\\WebDAV";
        assert_eq!(
            format!("{base}\\{}", "F7=new connection.txt"),
            "\\\\\\WebDAV\\F7=new connection.txt"
        );
    }

    // ---- WASM filesystem roots (`[[wasm]]` with kind `fs`) ----
    //
    // These tests drive the real WASM host with the committed samplefs
    // fixture. They point `TEST_PLUGINS_FILE` at a scratch `plugins.toml`
    // below `target/verify/` (with the plugin's data/cache below the same
    // scratch folder), so no test reads or writes the user's plugin list.

    const SAMPLEFS_MANIFEST: &str = r#"[plugin]
id = "samplefs"
name = "SampleFS"
version = "0.1.0"
api = "0.2"
kinds = ["fs"]
description = "In-memory read-write virtual filesystem for tests"

[fs]
root_name = "Sample FS"
"#;

    /// A second samplefs instance under its own id/root name, to exercise
    /// transfers between two WASM roots.
    const SAMPLEFS_B_MANIFEST: &str = r#"[plugin]
id = "samplefsb"
name = "SampleFS B"
version = "0.1.0"
api = "0.2"
kinds = ["fs"]
description = "Second in-memory virtual filesystem for tests"

[fs]
root_name = "Sample FS B"
"#;

    /// Serializes the tests that use the scratch profile and the global
    /// roots/sessions caches.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// A scratch profile: a temporary `plugins.toml` that `wfx` reads while
    /// this value lives. Dropping it clears the caches and removes the folder.
    struct Scratch {
        dir: PathBuf,
        config_file: PathBuf,
        _serial: MutexGuard<'static, ()>,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let serial = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
                .join("verify")
                .join(format!("p4-wfx-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch profile");
            let config_file = dir.join("plugins.toml");
            *lock(&TEST_PLUGINS_FILE) = Some(config_file.clone());
            invalidate_roots();
            Self {
                dir,
                config_file,
                _serial: serial,
            }
        }

        /// Writes a `plugins.toml` with the single samplefs `[[wasm]]` entry.
        fn write_config(&self, plugin_dir: &Path, enabled: bool) {
            let text = format!(
                "[[wasm]]\nid = \"samplefs\"\npath = '{}'\nenabled = {enabled}\n",
                plugin_dir.display()
            );
            self.write_raw_config(&text);
        }

        fn write_raw_config(&self, text: &str) {
            std::fs::write(&self.config_file, text).expect("write scratch plugins.toml");
        }

        /// A plugin folder with the samplefs manifest and the committed
        /// fixture component as its `dist/samplefs.wasm`.
        fn install_samplefs(&self) -> PathBuf {
            const FIXTURE: &[u8] = include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../nohrs-plugin-host/tests/fixtures/samplefs.wasm"
            ));
            let plugin_dir = self.dir.join("samplefs");
            let dist = plugin_dir.join("dist");
            std::fs::create_dir_all(&dist).expect("samplefs dist");
            std::fs::write(dist.join("samplefs.wasm"), FIXTURE).expect("fixture wasm");
            std::fs::write(plugin_dir.join("plugin.toml"), SAMPLEFS_MANIFEST.as_bytes())
                .expect("samplefs manifest");
            plugin_dir
        }

        /// A second plugin folder with the same fixture component under the
        /// `samplefsb` id and root name "Sample FS B".
        fn install_samplefs_b(&self) -> PathBuf {
            const FIXTURE: &[u8] = include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../nohrs-plugin-host/tests/fixtures/samplefs.wasm"
            ));
            let plugin_dir = self.dir.join("samplefsb");
            let dist = plugin_dir.join("dist");
            std::fs::create_dir_all(&dist).expect("samplefsb dist");
            std::fs::write(dist.join("samplefsb.wasm"), FIXTURE).expect("fixture wasm");
            std::fs::write(
                plugin_dir.join("plugin.toml"),
                SAMPLEFS_B_MANIFEST.as_bytes(),
            )
            .expect("samplefsb manifest");
            plugin_dir
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            invalidate_roots();
            *lock(&TEST_PLUGINS_FILE) = None;
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A root value for the pure mapping helpers; the paths are never opened.
    fn wasm_root_fixture() -> FsRoot {
        let manifest =
            PluginManifest::from_toml_str(SAMPLEFS_MANIFEST).expect("valid samplefs manifest");
        FsRoot {
            id: "samplefs".into(),
            name: "Sample FS".into(),
            path: "\\\\\\Sample FS".into(),
            backend: FsBackend::Wasm(Box::new(WasmRoot {
                dir: PathBuf::from(r"D:\scratch\samplefs"),
                wasm: PathBuf::from(r"D:\scratch\samplefs\dist\samplefs.wasm"),
                manifest,
            })),
        }
    }

    /// The names in one listing, sorted so tests do not depend on the order a
    /// guest appends uploaded entries in.
    fn names_sorted(path: &str) -> Vec<String> {
        let mut names: Vec<String> = read_location(path)
            .unwrap_or_else(|error| panic!("listing {path}: {error}"))
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn wasm_root_names_fall_back_from_guest_to_manifest_to_id() {
        assert_eq!(
            wasm_root_base(Some("Sample FS"), "Manifest Name", "samplefs"),
            "Sample FS"
        );
        assert_eq!(
            wasm_root_base(Some("  "), "Manifest Name", "samplefs"),
            "Manifest Name"
        );
        assert_eq!(
            wasm_root_base(None, " Manifest Name ", "samplefs"),
            "Manifest Name"
        );
        assert_eq!(wasm_root_base(Some(""), "  ", "samplefs"), "samplefs");
        assert_eq!(wasm_root_base(None, "", "samplefs"), "samplefs");
    }

    #[test]
    fn wasm_root_is_listed_with_wfx_roots() {
        let scratch = Scratch::new("roots");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);

        // The merge helper appends the WASM root after a WFX root and numbers
        // a colliding name the same way as for two WFX roots.
        let manifest =
            PluginManifest::from_toml_str(SAMPLEFS_MANIFEST).expect("valid samplefs manifest");
        let config = plugins_file::load(&scratch.config_file).expect("read scratch plugins.toml");
        let mut roots_with_wfx = vec![FsRoot {
            id: "webdav".into(),
            name: "Sample FS".into(),
            path: "\\\\\\Sample FS".into(),
            backend: FsBackend::Tc,
        }];
        let mut used = vec!["Sample FS".to_string()];
        let opened = collect_wasm_roots(
            &scratch.config_file,
            &config,
            &mut used,
            &mut roots_with_wfx,
        );
        assert_eq!(opened.len(), 1, "the WASM root was opened and cached");
        assert_eq!(roots_with_wfx.len(), 2);
        assert_eq!(roots_with_wfx[0].backend, FsBackend::Tc);
        assert_eq!(roots_with_wfx[0].name, "Sample FS");
        let wasm = &roots_with_wfx[1];
        assert_eq!(wasm.name, "Sample FS (2)");
        assert_eq!(wasm.path, "\\\\\\Sample FS (2)");
        assert_eq!(
            wasm.backend,
            FsBackend::Wasm(Box::new(WasmRoot {
                dir: plugin_dir.clone(),
                wasm: plugin_dir.join("dist").join("samplefs.wasm"),
                manifest,
            }))
        );
        assert_eq!(opened[0].0, "\\\\\\Sample FS (2)");
        let mixed_rows = root_entries(&roots_with_wfx);
        assert_eq!(
            mixed_rows
                .iter()
                .map(|row| (row.name.as_str(), row.path.as_str(), row.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Sample FS", "\\\\\\Sample FS", "dir"),
                ("Sample FS (2)", "\\\\\\Sample FS (2)", "dir"),
            ]
        );
        drop(opened);

        // Through the real root reader: the WASM root is offered and `\\\`
        // lists it as a folder.
        let loaded = roots().expect("roots");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Sample FS");
        assert_eq!(loaded[0].path, "\\\\\\Sample FS");
        assert!(matches!(&loaded[0].backend, FsBackend::Wasm(_)));
        let rows = read_location(ROOTS).expect("root list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Sample FS");
        assert_eq!(rows[0].path, "\\\\\\Sample FS");
        assert_eq!(rows[0].kind, "dir");
        assert_eq!((rows[0].size, rows[0].modified), (0, 0));
        assert!(is_location(&rows[0].path));

        // No WFX DLL fixture ships with the repo, so place a TC root in front
        // of the cached WASM root to see both backends in one `\\\` listing.
        {
            let mut cached = lock(cache());
            cached.as_mut().expect("roots cached").insert(
                0,
                FsRoot {
                    id: "webdav".into(),
                    name: "WebDAV".into(),
                    path: "\\\\\\WebDAV".into(),
                    backend: FsBackend::Tc,
                },
            );
        }
        let together = read_location(ROOTS).expect("mixed root list");
        assert_eq!(
            together
                .iter()
                .map(|row| (row.name.as_str(), row.path.as_str(), row.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("WebDAV", "\\\\\\WebDAV", "dir"),
                ("Sample FS", "\\\\\\Sample FS", "dir"),
            ]
        );
    }

    #[test]
    fn wasm_root_lists_its_directories_and_files() {
        let scratch = Scratch::new("listing");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);

        let root = read_location("\\\\\\Sample FS").expect("list WASM root");
        assert_eq!(
            root.iter()
                .map(|entry| (
                    entry.name.as_str(),
                    entry.path.as_str(),
                    entry.kind.as_str(),
                    entry.size,
                    entry.modified
                ))
                .collect::<Vec<_>>(),
            [
                ("docs", "\\\\\\Sample FS\\docs", "dir", 0, 1_767_225_600),
                (
                    "readme.txt",
                    "\\\\\\Sample FS\\readme.txt",
                    "file",
                    42,
                    1_767_225_600
                ),
                (
                    "logo.bin",
                    "\\\\\\Sample FS\\logo.bin",
                    "file",
                    4,
                    1_767_225_600
                ),
            ]
        );

        let docs = read_location("\\\\\\Sample FS\\docs").expect("list WASM subtree");
        assert_eq!(
            docs.iter()
                .map(|entry| (
                    entry.name.as_str(),
                    entry.path.as_str(),
                    entry.kind.as_str(),
                    entry.size,
                    entry.modified
                ))
                .collect::<Vec<_>>(),
            [
                (
                    "guide.txt",
                    "\\\\\\Sample FS\\docs\\guide.txt",
                    "file",
                    128,
                    1_767_225_600
                ),
                (
                    "notes.md",
                    "\\\\\\Sample FS\\docs\\notes.md",
                    "file",
                    64,
                    1_767_225_600
                ),
            ]
        );

        // A guest plugin error becomes Err(String), which the listing UI shows;
        // the healthy instance stays usable for the next listing.
        assert!(read_location("\\\\\\Sample FS\\missing").is_err());
        assert!(read_location("\\\\\\Sample FS\\readme.txt").is_err());
        assert!(read_location("\\\\\\No Such Root").is_err());
        assert!(read_location("C:\\Windows").is_err());

        // Directories are recognised from the parent's listing; the root itself
        // always is, and a missing name never crashes.
        assert!(is_directory("\\\\\\Sample FS"));
        assert!(is_directory("\\\\\\Sample FS\\"));
        assert!(is_directory("\\\\\\Sample FS\\docs"));
        assert!(!is_directory("\\\\\\Sample FS\\readme.txt"));
        assert!(!is_directory("\\\\\\Sample FS\\docs\\guide.txt"));
        assert!(!is_directory("\\\\\\Sample FS\\missing"));
        assert!(!is_directory("\\\\\\Sample FS\\docs\\missing"));
        assert!(!is_directory("C:\\Windows"));
    }

    #[test]
    fn wasm_roots_are_cached_and_invalidated_with_their_hosts() {
        let scratch = Scratch::new("cache");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root_key = "\\\\\\Sample FS";

        let generation = roots_generation();
        let first = roots().expect("first roots");
        assert_eq!(first.len(), 1);
        let slot = {
            let open = lock(wasm_sessions());
            assert_eq!(open.len(), 1, "discovery caches the opened host");
            Arc::clone(open.get(root_key).expect("host keyed by root path"))
        };
        // A listing reuses the very instance the root was discovered with.
        let _ = read_location(root_key).expect("listing after discovery");
        {
            let open = lock(wasm_sessions());
            let after = open.get(root_key).expect("host still cached");
            assert!(Arc::ptr_eq(&slot, after));
        }
        let weak = Arc::downgrade(&slot);
        drop(slot);

        // Without an invalidation the cached roots answer again unchanged.
        assert_eq!(roots().expect("cached roots"), first);
        assert_eq!(roots_generation(), generation);

        // Disabling the plugin and invalidating drops the root and clears the
        // WASM host cache (the last reference shuts the guest down).
        scratch.write_config(&plugin_dir, false);
        invalidate_roots();
        assert_eq!(roots_generation(), generation + 1);
        assert!(weak.upgrade().is_none(), "the cached host was released");
        assert!(lock(wasm_sessions()).is_empty());
        assert!(roots().expect("roots after disable").is_empty());
        assert!(
            read_location(ROOTS)
                .expect("root list after disable")
                .is_empty()
        );
        assert!(read_location(root_key).is_err());

        // Enabling it again makes a fresh host and root.
        scratch.write_config(&plugin_dir, true);
        invalidate_roots();
        assert_eq!(roots_generation(), generation + 2);
        let after = roots().expect("roots after re-enable");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "Sample FS");
        let fresh = lock(wasm_sessions())
            .get(root_key)
            .cloned()
            .expect("fresh host cached");
        let _ = read_location(root_key).expect("listing on the fresh host");
        let again = lock(wasm_sessions())
            .get(root_key)
            .cloned()
            .expect("cached");
        assert!(Arc::ptr_eq(&fresh, &again), "listing reuses the fresh host");
    }

    #[test]
    fn wasm_open_file_maps_done_navigate_and_errors() {
        let scratch = Scratch::new("open");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);

        assert!(matches!(
            open_file("\\\\\\Sample FS\\readme.txt").expect("open readme"),
            OpenedPlugin::Done
        ));
        match open_file("\\\\\\Sample FS\\docs").expect("open docs") {
            OpenedPlugin::Navigate(target) => assert_eq!(target, "\\\\\\Sample FS\\docs"),
            other => panic!("expected Navigate, got {other:?}"),
        }
        match open_file("\\\\\\Sample FS\\docs\\").expect("open docs with trailing separator") {
            OpenedPlugin::Navigate(target) => assert_eq!(target, "\\\\\\Sample FS\\docs"),
            other => panic!("expected Navigate, got {other:?}"),
        }
        // A guest `plugin-error` propagates as Err(String) (NotSupported for
        // logo.bin); an unknown root fails before touching any plugin.
        let error = open_file("\\\\\\Sample FS\\logo.bin").expect_err("logo.bin is not openable");
        assert!(!error.is_empty());
        assert!(open_file("\\\\\\No Such Root\\readme.txt").is_err());
    }

    #[test]
    fn wasm_navigation_targets_become_explorer_paths() {
        let root = wasm_root_fixture();
        assert_eq!(
            navigate_target(&root, "\\docs\\"),
            "\\\\\\Sample FS\\docs",
            "plugin-internal path gets the root back, trailing separator dropped"
        );
        assert_eq!(
            navigate_target(&root, "\\docs\\sub"),
            "\\\\\\Sample FS\\docs\\sub"
        );
        assert_eq!(
            navigate_target(&root, "\\\\\\Other\\dir\\"),
            "\\\\\\Other\\dir",
            "an explorer plugin path is kept"
        );
        assert_eq!(navigate_target(&root, "C:\\Temp\\"), "C:\\Temp");

        assert!(matches!(
            wasm_opened(&root, WasmExecResult::Done, "").expect("done"),
            OpenedPlugin::Done
        ));
        match wasm_opened(&root, WasmExecResult::Navigate("\\docs\\".into()), "").expect("navigate")
        {
            OpenedPlugin::Navigate(target) => assert_eq!(target, "\\\\\\Sample FS\\docs"),
            other => panic!("expected Navigate, got {other:?}"),
        }
        // OpenLocally downloads through `materialize`; the scratch-profile path
        // is covered by `wasm_materialize_and_upload_back_round_trip`.
    }

    #[test]
    fn wasm_preview_and_icon_become_gpu_layout_images() {
        let scratch = Scratch::new("images");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);

        let preview =
            preview_bitmap("\\\\\\Sample FS\\readme.txt", 64).expect("samplefs preview image");
        assert_eq!(preview.frame_count(), 1);
        assert_eq!((preview.size(0).width.0, preview.size(0).height.0), (2, 2));
        // The guest's RGBA pixels arrive in GPUI's premultiplied BGRA layout:
        // red stays red (BGRA 0,0,255), green stays green, blue's R and B swap.
        assert_eq!(
            preview.as_bytes(0).expect("preview pixels"),
            &[
                0, 0, 255, 255, // red (RGBA 255,0,0,255)
                0, 255, 0, 255, // green
                255, 0, 0, 255, // blue (RGBA 0,0,255,255)
                255, 255, 255, 255, // white
            ]
        );

        // No preview for a folder or a file the guest draws none for.
        assert!(preview_bitmap("\\\\\\Sample FS\\docs", 64).is_none());
        assert!(preview_bitmap("\\\\\\Sample FS\\missing", 64).is_none());
        assert!(preview_bitmap("\\\\\\No Such Root\\readme.txt", 64).is_none());

        let icon = custom_icon("\\\\\\Sample FS\\docs", 16).expect("samplefs icon image");
        assert_eq!(icon.frame_count(), 1);
        assert_eq!((icon.size(0).width.0, icon.size(0).height.0), (1, 1));
        // samplefs draws RGBA (10, 80, 200, 255): a blue icon, so BGRA is
        // (200, 80, 10, 255).
        assert_eq!(icon.as_bytes(0).expect("icon pixels"), &[200, 80, 10, 255]);
        assert!(custom_icon("\\\\\\No Such Root\\docs", 16).is_none());

        // A semi-transparent pixel is premultiplied and swapped:
        // RGBA (200, 100, 50, 128) -> BGRA (25, 50, 100, 128).
        let alpha = rgba_image(1, 1, vec![200, 100, 50, 128]).expect("1x1 image");
        assert_eq!(alpha.as_bytes(0).expect("alpha pixel"), &[25, 50, 100, 128]);
        // A buffer that does not match the dimensions is refused, not panicked on.
        assert!(rgba_image(2, 2, vec![0; 4]).is_none());
    }

    #[test]
    fn wasm_materialize_and_upload_back_round_trip() {
        let scratch = Scratch::new("materialize");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let readme = "\\\\\\Sample FS\\readme.txt";

        // get-file → a local copy in the same cache layout the TC bridge uses.
        let local = materialize(readme).expect("materialize readme");
        assert!(
            local.starts_with(&scratch.dir),
            "the cache stays below the scratch profile: {}",
            local.display()
        );
        let parts: Vec<String> = local
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        assert!(parts.iter().any(|part| part == "cache"), "{parts:?}");
        assert!(parts.iter().any(|part| part == "wfx-open"), "{parts:?}");
        assert!(parts.iter().any(|part| part == "samplefs"), "{parts:?}");
        assert_eq!(
            local.file_name().and_then(|name| name.to_str()),
            Some("readme.txt")
        );
        let bytes = std::fs::read(&local).expect("cached bytes");
        assert_eq!(bytes.len(), 42);
        assert!(bytes.starts_with(b"SampleFS virtual file: hello, LumaFiles!"));
        assert_eq!(bytes.last(), Some(&b'\n'));

        // A folder or a missing file fails cleanly; an unknown root too.
        assert!(materialize(root).is_err());
        assert!(materialize("\\\\\\Sample FS\\docs").is_err());
        assert!(materialize("\\\\\\Sample FS\\missing.txt").is_err());
        assert!(materialize("\\\\\\No Such Root\\readme.txt").is_err());

        // OpenLocally (the WASM `FS_EXEC_YOURSELF`) hands back the local copy.
        let fixture_root = wasm_root_fixture();
        match wasm_opened(&fixture_root, WasmExecResult::OpenLocally, readme)
            .expect("OpenLocally materializes")
        {
            OpenedPlugin::Local(copy) => {
                assert_eq!(std::fs::read(&copy).expect("local copy bytes"), bytes);
            }
            other => panic!("expected Local, got {other:?}"),
        }

        // Edit the downloaded copy, upload_back with put-file(overwrite, 0),
        // and see the new bytes and size through get-file and the listing.
        let edited = b"edited in the local copy\n";
        std::fs::write(&local, edited).expect("edit cached copy");
        upload_back(readme, &local).expect("upload back readme");
        let after = materialize(readme).expect("materialize after upload");
        assert_eq!(std::fs::read(&after).expect("re-read"), edited);
        let rows = read_location(root).expect("root listing");
        let row = rows
            .iter()
            .find(|row| row.name == "readme.txt")
            .expect("readme row");
        assert_eq!(row.size, edited.len() as u64);

        // Upload-back also replaces a file in a subdirectory.
        let guide = "\\\\\\Sample FS\\docs\\guide.txt";
        let guide_local = materialize(guide).expect("materialize guide");
        assert_eq!(std::fs::read(&guide_local).unwrap().len(), 128);
        std::fs::write(&guide_local, b"short guide").unwrap();
        upload_back(guide, &guide_local).expect("upload back guide");
        assert_eq!(
            std::fs::read(materialize(guide).unwrap()).unwrap(),
            b"short guide"
        );

        // A missing local file is an error, not a panic.
        assert!(upload_back(readme, &scratch.dir.join("nope.bin")).is_err());
        // No content columns for WASM roots; cancelling a transfer still skips
        // the WASM host (there is no TC bridge to kill).
        assert!(content_value(readme, "samplefs", 0, 0).is_none());
        assert!(content_value(readme, "other", 0, 0).is_none());
        kill_transfer_bridges(&[PathBuf::from(readme), scratch.dir.join("local.txt")]);
    }

    #[test]
    fn wasm_create_folder_and_rename_mutate_the_tree() {
        let scratch = Scratch::new("mutate");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let docs = "\\\\\\Sample FS\\docs";
        assert_eq!(names_sorted(root), ["docs", "logo.bin", "readme.txt"]);

        // make-dir at the root and below an existing folder.
        create_folder(root, "new folder").expect("create root folder");
        create_folder(docs, "sub").expect("create nested folder");
        assert_eq!(
            names_sorted(root),
            ["docs", "logo.bin", "new folder", "readme.txt"]
        );
        assert_eq!(names_sorted(docs), ["guide.txt", "notes.md", "sub"]);
        assert!(is_directory("\\\\\\Sample FS\\new folder"));
        assert!(is_directory("\\\\\\Sample FS\\docs\\sub"));
        // Existing names, missing parents and invalid names are refused.
        assert!(create_folder(root, "docs").is_err());
        assert!(create_folder("\\\\\\Sample FS\\missing", "child").is_err());
        assert!(create_folder(root, "bad/name").is_err());
        assert!(create_folder(root, "..").is_err());
        assert!(create_folder(root, "   ").is_err());
        assert!(create_folder(root, "a:b").is_err());

        // Rename a file: same bytes under the new name, the old name is gone.
        let readme = "\\\\\\Sample FS\\readme.txt";
        let original =
            std::fs::read(materialize(readme).expect("materialize readme before rename")).unwrap();
        let renamed = rename(readme, "renamed.txt").expect("rename readme");
        assert_eq!(renamed, "\\\\\\Sample FS\\renamed.txt");
        assert_eq!(
            names_sorted(root),
            ["docs", "logo.bin", "new folder", "renamed.txt"]
        );
        assert!(read_location(readme).is_err());
        assert_eq!(
            std::fs::read(materialize(&renamed).unwrap()).unwrap(),
            original
        );
        // An existing target, a missing source, the root and an invalid name
        // are refused and change nothing.
        assert!(rename(&renamed, "logo.bin").is_err());
        assert!(rename("\\\\\\Sample FS\\missing.txt", "other.txt").is_err());
        assert!(rename(root, "Other Root").is_err());
        assert!(rename(&renamed, "bad/name").is_err());
        assert_eq!(
            names_sorted(root),
            ["docs", "logo.bin", "new folder", "renamed.txt"]
        );

        // Rename a directory: the whole tree follows. The guest's
        // transfer-within only moves files, so the explorer copies the
        // children one by one and removes the emptied source directory.
        let moved = rename(docs, "manuals").expect("rename docs");
        assert_eq!(moved, "\\\\\\Sample FS\\manuals");
        assert_eq!(
            names_sorted(root),
            ["logo.bin", "manuals", "new folder", "renamed.txt"]
        );
        assert!(read_location(docs).is_err());
        assert_eq!(names_sorted(&moved), ["guide.txt", "notes.md", "sub"]);
        let guide = format!("{moved}\\guide.txt");
        assert_eq!(
            std::fs::read(materialize(&guide).unwrap()).unwrap().len(),
            128
        );
        // Rename a file inside the moved directory.
        let renamed_guide = rename(&guide, "manual.txt").expect("rename guide");
        assert_eq!(renamed_guide, "\\\\\\Sample FS\\manuals\\manual.txt");
        assert_eq!(names_sorted(&moved), ["manual.txt", "notes.md", "sub"]);

        // Rename an empty folder created above.
        let folder =
            rename("\\\\\\Sample FS\\new folder", "renamed folder").expect("rename folder");
        assert_eq!(folder, "\\\\\\Sample FS\\renamed folder");
        assert_eq!(
            names_sorted(root),
            ["logo.bin", "manuals", "renamed folder", "renamed.txt"]
        );
    }

    #[test]
    fn wasm_delete_paths_removes_files_and_folders() {
        let scratch = Scratch::new("delete");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let docs = "\\\\\\Sample FS\\docs";
        let readme = "\\\\\\Sample FS\\readme.txt";

        // delete a file
        delete_paths(&[readme.to_owned()]).expect("delete readme");
        assert_eq!(names_sorted(root), ["docs", "logo.bin"]);
        assert!(materialize(readme).is_err());
        // deleting it again fails cleanly
        assert!(delete_paths(&[readme.to_owned()]).is_err());

        // delete a non-empty directory: children go first, then remove-dir
        assert_eq!(names_sorted(docs), ["guide.txt", "notes.md"]);
        delete_paths(&[docs.to_owned()]).expect("delete non-empty docs");
        assert_eq!(names_sorted(root), ["logo.bin"]);
        assert!(read_location(docs).is_err());

        // A nested tree filled by an upload goes bottom-up as well.
        create_folder(root, "tree").expect("create tree");
        create_folder("\\\\\\Sample FS\\tree", "sub").expect("create tree sub");
        let local = scratch.dir.join("leaf.txt");
        std::fs::write(&local, b"leaf").unwrap();
        let targets = transfer(
            std::slice::from_ref(&local),
            "\\\\\\Sample FS\\tree\\sub",
            false,
            None,
        )
        .expect("upload leaf");
        assert_eq!(targets, ["\\\\\\Sample FS\\tree\\sub\\leaf.txt"]);
        assert!(is_directory("\\\\\\Sample FS\\tree\\sub"));
        assert!(is_directory("\\\\\\Sample FS\\tree"));
        delete_paths(&["\\\\\\Sample FS\\tree".to_owned()]).expect("delete tree");
        assert_eq!(names_sorted(root), ["logo.bin"]);

        // A selection with a file and a non-empty folder deletes both.
        let extra = scratch.dir.join("extra.txt");
        std::fs::write(&extra, b"extra").unwrap();
        transfer(std::slice::from_ref(&extra), root, false, None).expect("upload extra");
        create_folder(root, "empty-ish").expect("create empty-ish");
        create_folder("\\\\\\Sample FS\\empty-ish", "inner").expect("create inner");
        delete_paths(&[
            "\\\\\\Sample FS\\extra.txt".to_owned(),
            "\\\\\\Sample FS\\empty-ish".to_owned(),
        ])
        .expect("delete file and folder");
        assert_eq!(names_sorted(root), ["logo.bin"]);

        // A bad path anywhere in the selection refuses the whole delete
        // before the valid entry is removed.
        assert!(
            delete_paths(&[
                "\\\\\\Sample FS\\logo.bin".to_owned(),
                "\\\\\\No Such Root\\x".to_owned(),
            ])
            .is_err()
        );
        assert_eq!(names_sorted(root), ["logo.bin"]);

        // The root cannot be deleted; an empty selection is a no-op.
        assert!(delete_paths(&[root.to_owned()]).is_err());
        assert!(delete_paths(&[]).is_ok());
        assert_eq!(names_sorted(root), ["logo.bin"]);
    }

    #[test]
    fn wasm_transfer_within_copies_and_moves_files_and_folders() {
        let scratch = Scratch::new("within");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let docs = "\\\\\\Sample FS\\docs";
        let readme = "\\\\\\Sample FS\\readme.txt";
        let original = std::fs::read(materialize(readme).unwrap()).unwrap();

        // Copy a file into its own folder: numbered name, original intact.
        let copied =
            transfer(&[PathBuf::from(readme)], root, false, None).expect("copy readme in place");
        assert_eq!(copied, ["\\\\\\Sample FS\\readme (2).txt"]);
        assert_eq!(
            names_sorted(root),
            ["docs", "logo.bin", "readme (2).txt", "readme.txt"]
        );
        assert_eq!(
            std::fs::read(materialize(&copied[0]).unwrap()).unwrap(),
            original
        );
        let copied_again =
            transfer(&[PathBuf::from(readme)], root, false, None).expect("second copy");
        assert_eq!(copied_again, ["\\\\\\Sample FS\\readme (3).txt"]);

        // A cut onto the same directory is a no-op.
        let noop = transfer(&[PathBuf::from(readme)], root, true, None).expect("cut in place");
        assert!(noop.is_empty());
        assert_eq!(
            names_sorted(root),
            [
                "docs",
                "logo.bin",
                "readme (2).txt",
                "readme (3).txt",
                "readme.txt"
            ]
        );

        // Moving a file into a subdirectory transfers within the same root.
        let progress = TransferProgress::new(1);
        let moved = transfer(&[PathBuf::from(readme)], docs, true, Some(&progress))
            .expect("move readme to docs");
        assert_eq!(moved, ["\\\\\\Sample FS\\docs\\readme.txt"]);
        assert_eq!(
            names_sorted(root),
            ["docs", "logo.bin", "readme (2).txt", "readme (3).txt"]
        );
        assert_eq!(names_sorted(docs), ["guide.txt", "notes.md", "readme.txt"]);
        assert_eq!(
            std::fs::read(materialize(&moved[0]).unwrap()).unwrap(),
            original
        );
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.items_done, 1);
        assert!(
            snapshot.files_done >= 1,
            "the moved file was counted: {snapshot:?}"
        );

        // Copying a folder: make-dir + transfer-within for each file.
        let docs_copy =
            transfer(&[PathBuf::from(docs)], root, false, None).expect("copy docs folder");
        assert_eq!(docs_copy, ["\\\\\\Sample FS\\docs (2)"]);
        assert_eq!(
            names_sorted(&docs_copy[0]),
            ["guide.txt", "notes.md", "readme.txt"]
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\docs (2)\\guide.txt").unwrap())
                .unwrap()
                .len(),
            128
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\docs (2)\\readme.txt").unwrap()).unwrap(),
            original
        );
        assert_eq!(
            names_sorted(docs),
            ["guide.txt", "notes.md", "readme.txt"],
            "the source folder is intact after a copy"
        );

        // Moving a folder: children move one by one, then the emptied source
        // directory is removed.
        create_folder(root, "archive").expect("create archive");
        let moved_docs = transfer(
            &[PathBuf::from(docs)],
            "\\\\\\Sample FS\\archive",
            true,
            None,
        )
        .expect("move docs into archive");
        assert_eq!(moved_docs, ["\\\\\\Sample FS\\archive\\docs"]);
        assert!(read_location(docs).is_err());
        assert_eq!(
            names_sorted(&moved_docs[0]),
            ["guide.txt", "notes.md", "readme.txt"]
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\archive\\docs\\readme.txt").unwrap())
                .unwrap(),
            original
        );
        assert_eq!(
            names_sorted(root),
            [
                "archive",
                "docs (2)",
                "logo.bin",
                "readme (2).txt",
                "readme (3).txt"
            ]
        );

        // Explicit overwrite semantics inside one root: without overwrite an
        // existing file is refused; with overwrite the destination is replaced
        // and the source stays.
        let logo = "\\\\\\Sample FS\\logo.bin";
        let logo_bytes = std::fs::read(materialize(logo).unwrap()).unwrap();
        assert_eq!(logo_bytes.len(), 4);
        let existing = "\\\\\\Sample FS\\readme (2).txt";
        let refused = copy_or_move_within(logo, existing, false, false, None);
        assert!(
            refused.is_err(),
            "copying onto an existing file without overwrite must fail"
        );
        copy_or_move_within(logo, existing, false, true, None)
            .expect("copy over an existing file with overwrite");
        assert_eq!(
            std::fs::read(materialize(existing).unwrap()).unwrap(),
            logo_bytes
        );
        assert!(
            names_sorted(root).contains(&"logo.bin".to_owned()),
            "the source of the overwriting copy stays"
        );

        // A cancelled transfer stops before touching the plugin.
        let cancelled = TransferProgress::new(1);
        cancelled.cancel();
        let error = transfer(&[PathBuf::from(logo)], root, false, Some(&cancelled))
            .expect_err("a cancelled transfer must stop");
        assert_eq!(error, "cancelled");
        assert!(names_sorted(root).contains(&"logo.bin".to_owned()));

        // A folder copied or moved into one of its own subfolders is refused
        // instead of recursing.
        create_folder(root, "self").expect("create self");
        create_folder("\\\\\\Sample FS\\self", "sub").expect("create self sub");
        let nested = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\self")],
            "\\\\\\Sample FS\\self\\sub",
            false,
            None,
        );
        assert!(
            nested.is_err(),
            "a folder can not be copied into its own subfolder"
        );
        assert!(
            names_sorted("\\\\\\Sample FS\\self\\sub").is_empty(),
            "the refused copy created nothing"
        );
        delete_paths(&["\\\\\\Sample FS\\self".to_owned()]).expect("delete self");
        assert!(!names_sorted(root).contains(&"self".to_owned()));
    }

    #[test]
    fn wasm_transfers_with_local_files_and_folders() {
        let scratch = Scratch::new("local");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let local_dir = scratch.dir.join("local");
        std::fs::create_dir_all(&local_dir).unwrap();
        let local_file = local_dir.join("hello.txt");
        std::fs::write(&local_file, b"hello wasm").unwrap();

        // local → WASM copy: put-file; the local file stays.
        let uploaded =
            transfer(std::slice::from_ref(&local_file), root, false, None).expect("upload file");
        assert_eq!(uploaded, ["\\\\\\Sample FS\\hello.txt"]);
        assert_eq!(
            std::fs::read(materialize(&uploaded[0]).unwrap()).unwrap(),
            b"hello wasm"
        );
        assert!(local_file.is_file(), "copy keeps the local source");
        // A second copy gets a numbered name in the plugin folder.
        let again =
            transfer(std::slice::from_ref(&local_file), root, false, None).expect("upload again");
        assert_eq!(again, ["\\\\\\Sample FS\\hello (2).txt"]);

        // local → WASM cut: put-file, then the local source is removed.
        let cut = local_dir.join("cut.txt");
        std::fs::write(&cut, b"cut me").unwrap();
        let moved =
            transfer(std::slice::from_ref(&cut), root, true, None).expect("cut file into WASM");
        assert_eq!(moved, ["\\\\\\Sample FS\\cut.txt"]);
        assert_eq!(
            std::fs::read(materialize(&moved[0]).unwrap()).unwrap(),
            b"cut me"
        );
        assert!(!cut.exists(), "cut removes the local source after upload");

        // local folder → WASM copy: make-dir + put-file per child, recursively.
        let folder = local_dir.join("folder");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("a.txt"), b"aaa").unwrap();
        std::fs::write(folder.join("sub/b.txt"), b"bbb").unwrap();
        let progress = TransferProgress::new(1);
        let copied_dir = transfer(std::slice::from_ref(&folder), root, false, Some(&progress))
            .expect("upload folder");
        assert_eq!(copied_dir, ["\\\\\\Sample FS\\folder"]);
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\folder\\a.txt").unwrap()).unwrap(),
            b"aaa"
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\folder\\sub\\b.txt").unwrap()).unwrap(),
            b"bbb"
        );
        assert!(folder.is_dir(), "copy keeps the local folder");
        assert_eq!(progress.snapshot().items_done, 1);
        assert_eq!(
            progress.snapshot().files_done,
            2,
            "both uploaded files were counted"
        );

        // local folder → WASM cut removes the local tree after uploading it.
        let moved_folder = local_dir.join("moved");
        std::fs::create_dir_all(moved_folder.join("inner")).unwrap();
        std::fs::write(moved_folder.join("inner/leaf.txt"), b"leaf").unwrap();
        let moved_dir = transfer(std::slice::from_ref(&moved_folder), root, true, None)
            .expect("cut folder into WASM");
        assert_eq!(moved_dir, ["\\\\\\Sample FS\\moved"]);
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\moved\\inner\\leaf.txt").unwrap()).unwrap(),
            b"leaf"
        );
        assert!(
            !moved_folder.exists(),
            "cut removes the local folder after upload"
        );

        // WASM → local copy: get-file writes the local copy; the plugin file
        // stays.
        let out_dir = scratch.dir.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let out_text = out_dir.to_string_lossy().into_owned();
        let readme_out = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\readme.txt")],
            &out_text,
            false,
            None,
        )
        .expect("download readme");
        assert_eq!(
            readme_out,
            [out_dir.join("readme.txt").to_string_lossy().into_owned()]
        );
        let downloaded = std::fs::read(&readme_out[0]).unwrap();
        assert_eq!(downloaded.len(), 42);
        assert!(downloaded.starts_with(b"SampleFS virtual file:"));
        assert!(names_sorted(root).contains(&"readme.txt".to_owned()));

        // A second download gets a numbered local name.
        let readme_again = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\readme.txt")],
            &out_text,
            false,
            None,
        )
        .expect("download again");
        assert_eq!(
            readme_again,
            [out_dir
                .join("readme (2).txt")
                .to_string_lossy()
                .into_owned()]
        );

        // WASM → local cut: get-file, then the plugin source is deleted.
        let logo_out = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\logo.bin")],
            &out_text,
            true,
            None,
        )
        .expect("cut logo to local");
        assert_eq!(
            logo_out,
            [out_dir.join("logo.bin").to_string_lossy().into_owned()]
        );
        assert_eq!(
            std::fs::read(&logo_out[0]).unwrap(),
            [0x4C, 0x46, 0x53, 0x01]
        );
        assert!(
            !names_sorted(root).contains(&"logo.bin".to_owned()),
            "cut removes the WASM source"
        );

        // WASM folder → local (copy, then move), recursively.
        let docs_out = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\docs")],
            &out_text,
            false,
            None,
        )
        .expect("download docs folder");
        let docs_local = out_dir.join("docs");
        assert_eq!(docs_out, [docs_local.to_string_lossy().into_owned()]);
        assert_eq!(
            std::fs::read(docs_local.join("guide.txt")).unwrap().len(),
            128
        );
        assert_eq!(
            std::fs::read(docs_local.join("notes.md")).unwrap().len(),
            64
        );
        assert_eq!(
            names_sorted("\\\\\\Sample FS\\docs"),
            ["guide.txt", "notes.md"],
            "copy keeps the WASM folder"
        );

        let moved_docs = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\docs")],
            &out_text,
            true,
            None,
        )
        .expect("move docs folder to local");
        let moved_docs_local = out_dir.join("docs (2)");
        assert_eq!(
            moved_docs,
            [moved_docs_local.to_string_lossy().into_owned()]
        );
        assert_eq!(
            std::fs::read(moved_docs_local.join("guide.txt"))
                .unwrap()
                .len(),
            128
        );
        assert!(
            read_location("\\\\\\Sample FS\\docs").is_err(),
            "move removes the WASM folder"
        );
        assert_eq!(
            names_sorted(root),
            [
                "cut.txt",
                "folder",
                "hello (2).txt",
                "hello.txt",
                "moved",
                "readme.txt"
            ]
        );
    }

    #[test]
    fn wasm_transfers_between_two_wasm_roots() {
        let scratch = Scratch::new("cross");
        let a = scratch.install_samplefs();
        let b = scratch.install_samplefs_b();
        scratch.write_raw_config(&format!(
            "[[wasm]]\nid = \"samplefs\"\npath = '{}'\nenabled = true\n\n[[wasm]]\nid = \"samplefsb\"\npath = '{}'\nenabled = true\n",
            a.display(),
            b.display()
        ));
        let root_a = "\\\\\\Sample FS";
        let root_b = "\\\\\\Sample FS B";
        assert_eq!(
            roots()
                .unwrap()
                .iter()
                .map(|root| root.name.as_str())
                .collect::<Vec<_>>(),
            ["Sample FS", "Sample FS B"]
        );
        assert_eq!(names_sorted(root_a), ["docs", "logo.bin", "readme.txt"]);
        assert_eq!(names_sorted(root_b), ["docs", "logo.bin", "readme.txt"]);

        // File copy from A into B: temp download + upload. B already has a
        // readme, so the copy is numbered; A keeps its file.
        let copy = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\readme.txt")],
            root_b,
            false,
            None,
        )
        .expect("copy A→B file");
        assert_eq!(copy, ["\\\\\\Sample FS B\\readme (2).txt"]);
        assert_eq!(
            std::fs::read(materialize(&copy[0]).unwrap()).unwrap().len(),
            42
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS\\readme.txt").unwrap())
                .unwrap()
                .len(),
            42,
            "A keeps its file after the copy"
        );

        // File move from A into B\docs: B gets the file, A loses it.
        let moved = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\logo.bin")],
            "\\\\\\Sample FS B\\docs",
            true,
            None,
        )
        .expect("move A→B file");
        assert_eq!(moved, ["\\\\\\Sample FS B\\docs\\logo.bin"]);
        assert_eq!(
            std::fs::read(materialize(&moved[0]).unwrap()).unwrap(),
            [0x4C, 0x46, 0x53, 0x01]
        );
        assert!(!names_sorted(root_a).contains(&"logo.bin".to_owned()));

        // Folder copy A→B: B already has a default docs, so the copy is
        // numbered; A keeps its folder.
        let docs_copy = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\docs")],
            root_b,
            false,
            None,
        )
        .expect("copy A→B folder");
        assert_eq!(docs_copy, ["\\\\\\Sample FS B\\docs (2)"]);
        assert_eq!(
            names_sorted("\\\\\\Sample FS B\\docs (2)"),
            ["guide.txt", "notes.md"]
        );
        assert_eq!(
            std::fs::read(materialize("\\\\\\Sample FS B\\docs (2)\\guide.txt").unwrap())
                .unwrap()
                .len(),
            128
        );
        assert_eq!(
            names_sorted(root_a),
            ["docs", "readme.txt"],
            "A keeps its folder after the copy"
        );

        // Folder move A→B: the whole tree arrives in B and A's folder is gone.
        let docs_move = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\docs")],
            root_b,
            true,
            None,
        )
        .expect("move A→B folder");
        assert_eq!(docs_move, ["\\\\\\Sample FS B\\docs (3)"]);
        assert_eq!(
            names_sorted("\\\\\\Sample FS B\\docs (3)"),
            ["guide.txt", "notes.md"]
        );
        assert!(read_location("\\\\\\Sample FS\\docs").is_err());
        assert_eq!(names_sorted(root_a), ["readme.txt"]);
        assert_eq!(
            names_sorted(root_b),
            [
                "docs",
                "docs (2)",
                "docs (3)",
                "logo.bin",
                "readme (2).txt",
                "readme.txt"
            ]
        );
    }

    #[test]
    fn local_paths_are_not_treated_as_wasm_roots() {
        let local_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join(format!("p4t-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local_dir);
        std::fs::create_dir_all(&local_dir).unwrap();
        let file = local_dir.join("a.txt");
        std::fs::write(&file, b"a").unwrap();
        let local_text = local_dir.to_string_lossy().into_owned();
        let file_text = file.to_string_lossy().into_owned();

        // Local-to-local is still not a plugin transfer; local paths never
        // reach the WASM host.
        let error = transfer(std::slice::from_ref(&file), &local_text, false, None)
            .expect_err("local move stays local");
        assert!(error.contains("not a plugin transfer"), "{error}");
        assert!(materialize(&file_text).is_err());
        assert!(create_folder(&local_text, "x").is_err());
        assert!(rename(&file_text, "b.txt").is_err());
        assert!(delete_paths(&[file_text.clone()]).is_err());
        assert!(!is_directory(&local_text));
        assert!(content_value(&file_text, "samplefs", 0, 0).is_none());
        assert!(
            file.is_file(),
            "the refused operations left the local file alone"
        );
        let _ = std::fs::remove_dir_all(&local_dir);
    }

    /// Deterministic bytes for a transfer spanning several progress reports.
    fn patterned(len: usize) -> Vec<u8> {
        (0..len)
            .map(|index| (index.wrapping_mul(31).wrapping_add(7) & 0xff) as u8)
            .collect()
    }

    #[test]
    fn wasm_progress_callback_mirrors_bytes_and_blocks_for_pause_and_cancel() {
        use std::time::Duration;

        // A single file: cumulative guest bytes become deltas on the board and
        // the first total sets the bar's denominator.
        let progress = TransferProgress::new(1);
        let mut first = wasm_progress_callback(&progress, None);
        assert!(first(0, Some(100)));
        assert!(first(40, Some(100)));
        let snapshot = progress.snapshot();
        assert_eq!((snapshot.done, snapshot.total), (40, 100));
        // Non-monotonic or over-total reports are clamped, never double-counted.
        assert!(first(30, Some(100)));
        assert!(first(120, Some(100)));
        let snapshot = progress.snapshot();
        assert_eq!((snapshot.done, snapshot.total), (100, 100));

        // A second file continues the batch: its bytes add to `done` and its
        // total adds to the running `total`, so the bar still ends at 100%.
        let mut second = wasm_progress_callback(&progress, None);
        assert!(second(0, Some(50)));
        assert_eq!(
            (progress.snapshot().done, progress.snapshot().total),
            (100, 150)
        );
        assert!(second(50, Some(50)));
        let snapshot = progress.snapshot();
        assert_eq!((snapshot.done, snapshot.total), (150, 150));

        // Uploads pass the data length as the cap: a guest claiming more is
        // clamped to what the host actually handed it.
        let upload = TransferProgress::new(1);
        let mut reporter = wasm_progress_callback(&upload, Some(10));
        assert!(reporter(0, Some(10)));
        assert!(reporter(99, Some(99)));
        let snapshot = upload.snapshot();
        assert_eq!((snapshot.done, snapshot.total), (10, 10));

        // A paused board blocks the callback inside `wait`: the guest is held
        // at the chunk boundary until the pause is lifted.
        let paused = TransferProgress::new(1);
        paused.pause();
        let waiter = {
            let board = Arc::clone(&paused);
            std::thread::spawn(move || {
                let mut reporter = wasm_progress_callback(&board, None);
                reporter(40, Some(80))
            })
        };
        // The bytes are added before the wait, so `done == 40` tells us the
        // callback reached its blocked wait.
        for _ in 0..400 {
            if paused.snapshot().done == 40 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(paused.snapshot().done, 40);
        std::thread::sleep(Duration::from_millis(40));
        assert!(!waiter.is_finished(), "a paused reporter must keep waiting");
        paused.resume();
        assert!(
            waiter.join().unwrap(),
            "the resumed callback lets the guest go on"
        );
        assert_eq!(paused.snapshot().done, 40);

        // Cancelling while paused wakes the same wait and answers `false`.
        paused.pause();
        let waiter = {
            let board = Arc::clone(&paused);
            std::thread::spawn(move || {
                let mut reporter = wasm_progress_callback(&board, None);
                reporter(60, Some(80))
            })
        };
        for _ in 0..400 {
            if paused.snapshot().done == 100 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            paused.snapshot().done,
            100,
            "a second file adds 60 more bytes"
        );
        std::thread::sleep(Duration::from_millis(40));
        assert!(!waiter.is_finished());
        paused.cancel();
        assert!(
            !waiter.join().unwrap(),
            "a cancel while paused tells the guest to stop"
        );
    }

    #[test]
    fn wasm_transfers_report_byte_progress_for_files_and_folders() {
        let scratch = Scratch::new("progress-bytes");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let local_dir = scratch.dir.join("local");
        std::fs::create_dir_all(&local_dir).unwrap();
        let out_dir = scratch.dir.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let out_text = out_dir.to_string_lossy().into_owned();

        // One file, not a multiple of the 16 KiB report interval, so the final
        // partial chunk still has to be reported.
        let single = patterned(300 * 1024);
        let single_file = local_dir.join("upload.bin");
        std::fs::write(&single_file, &single).unwrap();
        let progress = TransferProgress::new(1);
        let uploaded = transfer(
            std::slice::from_ref(&single_file),
            root,
            false,
            Some(&progress),
        )
        .expect("upload with progress");
        assert_eq!(uploaded, ["\\\\\\Sample FS\\upload.bin"]);
        let snapshot = progress.snapshot();
        assert_eq!(
            (snapshot.done, snapshot.total),
            (single.len() as u64, single.len() as u64),
            "a single upload fills the bar by bytes: {snapshot:?}"
        );
        assert_eq!((snapshot.items_done, snapshot.files_done), (1, 1));
        assert_eq!(
            std::fs::read(materialize(&uploaded[0]).unwrap()).unwrap(),
            single
        );

        let progress = TransferProgress::new(1);
        let downloaded = transfer(
            &[PathBuf::from(uploaded[0].as_str())],
            &out_text,
            false,
            Some(&progress),
        )
        .expect("download with progress");
        assert_eq!(
            downloaded,
            [out_dir.join("upload.bin").to_string_lossy().into_owned()]
        );
        let snapshot = progress.snapshot();
        assert_eq!(
            (snapshot.done, snapshot.total),
            (single.len() as u64, single.len() as u64),
            "a single download fills the bar by bytes: {snapshot:?}"
        );
        assert_eq!((snapshot.items_done, snapshot.files_done), (1, 1));
        assert_eq!(std::fs::read(&downloaded[0]).unwrap(), single);

        // A folder: the batch total is the sum of the files the guest reported
        // (one 40 KiB file and one 72 KiB + 3 byte file), and `done` reaches
        // it after the second file without double-counting either file.
        let folder = local_dir.join("bundle");
        std::fs::create_dir_all(&folder).unwrap();
        let a = patterned(40 * 1024);
        let b = patterned(72 * 1024 + 3);
        std::fs::write(folder.join("a.bin"), &a).unwrap();
        std::fs::write(folder.join("b.bin"), &b).unwrap();
        let folder_total = (a.len() + b.len()) as u64;

        let progress = TransferProgress::new(1);
        let uploaded_dir = transfer(std::slice::from_ref(&folder), root, false, Some(&progress))
            .expect("upload folder with progress");
        assert_eq!(uploaded_dir, ["\\\\\\Sample FS\\bundle"]);
        let snapshot = progress.snapshot();
        assert_eq!(
            (snapshot.done, snapshot.total),
            (folder_total, folder_total),
            "a folder upload sums its files' bytes: {snapshot:?}"
        );
        assert_eq!((snapshot.items_done, snapshot.files_done), (1, 2));

        let progress = TransferProgress::new(1);
        let downloaded_dir = transfer(
            &[PathBuf::from("\\\\\\Sample FS\\bundle")],
            &out_text,
            false,
            Some(&progress),
        )
        .expect("download folder with progress");
        assert_eq!(
            downloaded_dir,
            [out_dir.join("bundle").to_string_lossy().into_owned()]
        );
        let snapshot = progress.snapshot();
        assert_eq!(
            (snapshot.done, snapshot.total),
            (folder_total, folder_total),
            "a folder download sums its files' bytes: {snapshot:?}"
        );
        assert_eq!((snapshot.items_done, snapshot.files_done), (1, 2));
        assert_eq!(
            std::fs::read(out_dir.join("bundle").join("a.bin")).unwrap(),
            a
        );
        assert_eq!(
            std::fs::read(out_dir.join("bundle").join("b.bin")).unwrap(),
            b
        );
    }

    #[test]
    fn wasm_cancelled_transfer_maps_to_cancelled_and_keeps_the_cached_host() {
        use std::sync::atomic::{AtomicU64, Ordering};

        let scratch = Scratch::new("progress-cancel");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root_app = "\\\\\\Sample FS";
        let payload = patterned(256 * 1024);
        let local = scratch.dir.join("cancel-me.bin");
        std::fs::write(&local, &payload).unwrap();
        let uploaded = transfer(std::slice::from_ref(&local), root_app, false, None)
            .expect("seed the big guest file");
        let (root, _) = resolve(&uploaded[0]).unwrap();

        // Cancel a download at 64 KiB: the host maps the guest's `aborted` to
        // HostError::Cancelled and wfx presents it as the bare `"cancelled"`
        // marker the worker classifies on (never `"path: cancelled"`).
        let calls = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&calls);
        let error = with_wasm_plugin(&root, move |plugin| {
            plugin.get_file_with_progress("\\cancel-me.bin", 0, move |done, _total| {
                counter.fetch_add(1, Ordering::Relaxed);
                done < 64 * 1024
            })
        })
        .expect_err("a cancelled download must fail");
        assert_eq!(error, "cancelled");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            5,
            "reports at 0, 16, 32, 48 and 64 KiB; the last one cancelled"
        );
        assert!(
            lock(wasm_sessions()).contains_key(&root.path),
            "a cancellation keeps the healthy host cached"
        );
        assert_eq!(
            wasm_read_file(&root, "\\cancel-me.bin", None).unwrap(),
            payload,
            "the cached host is still usable after a cancelled download"
        );

        // Cancel an upload at 32 KiB: the project's guest commits nothing on
        // abort, so no partial destination appears and the host stays cached.
        let error = with_wasm_plugin(&root, |plugin| {
            plugin.put_file_with_progress(
                "\\cancel-upload.bin",
                &payload,
                false,
                0,
                |done, _total| done < 32 * 1024,
            )
        })
        .expect_err("a cancelled upload must fail");
        assert_eq!(error, "cancelled");
        assert!(wasm_read_file(&root, "\\cancel-upload.bin", None).is_err());
        assert!(lock(wasm_sessions()).contains_key(&root.path));

        // Path formatting only applies to real failures.
        assert_eq!(
            wasm_transfer_error("D:\\out\\file.bin", "cancelled".to_owned()),
            "cancelled"
        );
        assert_eq!(
            wasm_transfer_error("D:\\out\\file.bin", "plugin error: Exists".to_owned()),
            "D:\\out\\file.bin: plugin error: Exists"
        );
        assert_eq!(
            with_wasm_plugin(&root, |plugin| plugin.get_file("\\missing.bin", 0)).unwrap_err(),
            "plugin error: PluginError::NotFound"
        );
        assert!(lock(wasm_sessions()).contains_key(&root.path));
    }

    #[test]
    fn wasm_upload_can_be_paused_and_cancelled_mid_file_from_another_thread() {
        use std::time::{Duration, Instant};

        let scratch = Scratch::new("progress-midfile");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        // Big enough that the transfer takes long enough for the controller
        // thread to observe the first reported bytes and pause it.
        let payload = patterned(24 * 1024 * 1024);
        let local = scratch.dir.join("midfile.bin");
        std::fs::write(&local, &payload).unwrap();

        let mut paused_and_cancelled = false;
        for _attempt in 0..3 {
            let progress = TransferProgress::new(1);
            let controller = {
                let board = Arc::clone(&progress);
                std::thread::spawn(move || {
                    // `done` only moves inside the guest's progress callback,
                    // so seeing it above zero means the upload is mid-file.
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while board.snapshot().done == 0 {
                        if Instant::now() > deadline {
                            return None;
                        }
                        std::hint::spin_loop();
                    }
                    let first = board.snapshot();
                    if first.done >= first.total && first.total > 0 {
                        return None; // finished before the controller could pause
                    }
                    board.pause();
                    // Wait until the worker has actually stopped: `done` stops
                    // changing once its callback blocks in `wait`.
                    let mut last = board.snapshot().done;
                    let mut stable_since = Instant::now();
                    loop {
                        std::thread::sleep(Duration::from_millis(2));
                        let now = board.snapshot().done;
                        if now != last {
                            last = now;
                            stable_since = Instant::now();
                        } else if stable_since.elapsed() >= Duration::from_millis(40) {
                            break;
                        }
                        if stable_since.elapsed() > Duration::from_secs(10) {
                            break;
                        }
                    }
                    let held = last;
                    // The paused reporter must not let another byte through.
                    std::thread::sleep(Duration::from_millis(80));
                    let after = board.snapshot().done;
                    board.cancel();
                    Some((held, after, board.snapshot().total))
                })
            };
            let result = transfer(std::slice::from_ref(&local), root, false, Some(&progress));
            let observed = controller.join().expect("controller thread");
            match result {
                Err(error) => {
                    assert_eq!(error, "cancelled", "the worker reports a bare cancellation");
                    let (held, after, total) = observed.expect("controller paused mid-file");
                    assert!(
                        held > 0 && held < total,
                        "paused mid-file at {held} of {total} bytes"
                    );
                    assert_eq!(
                        after, held,
                        "no bytes moved while the transfer was paused ({held} -> {after})"
                    );
                    assert!(
                        !names_sorted(root).contains(&"midfile.bin".to_owned()),
                        "an upload cancelled mid-file leaves no partial entry"
                    );
                    assert!(
                        lock(wasm_sessions()).contains_key(root),
                        "a cancellation keeps the cached healthy host"
                    );
                    paused_and_cancelled = true;
                    break;
                }
                Ok(targets) => {
                    // The in-memory transfer beat the controller on this run;
                    // remove the uploaded copy and try again with a fresh board.
                    assert!(
                        observed.is_none(),
                        "a completed upload cannot also have been paused mid-file"
                    );
                    delete_paths(&targets).expect("clean up the completed attempt");
                }
            }
        }
        assert!(
            paused_and_cancelled,
            "the controller never managed to pause the upload mid-file"
        );

        // Normal transfers still work after the cancelled one, and the cached
        // host was not reopened or poisoned.
        let small = scratch.dir.join("after.bin");
        std::fs::write(&small, b"after cancel").unwrap();
        let after = transfer(std::slice::from_ref(&small), root, false, None)
            .expect("upload after a cancelled one");
        assert_eq!(after, ["\\\\\\Sample FS\\after.bin"]);
        assert_eq!(
            std::fs::read(materialize(&after[0]).unwrap()).unwrap(),
            b"after cancel"
        );
    }
}
