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
//! `fs` kind are offered as read-only roots in the same list. They run in
//! wasmtime inside LumaFiles (`WasmFsPlugin`) instead of a bridge process; the
//! compiled instance is kept for the run, so the sidebar and every listing
//! reuse it. Listing, `open` (including navigation), previews and icons go
//! through the WASM host; this slice has no file transfer, so anything that
//! would write to or download from a WASM root answers with
//! [`WASM_READ_ONLY`] instead of reaching the TC bridge.
//!
//! Opening WFX files, previews, transfers and deleting arrive in later P3
//! steps; the explorer's own guards keep those from being tried on a plugin
//! path.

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
    HostError, HostOptions, PluginManifest, WasmExecResult, WasmFsEntry, WasmFsPlugin, WasmFsVerb,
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

/// What every entry point that would write to — or download from — a WASM
/// filesystem root answers. The WASM host slice is read-only.
const WASM_READ_ONLY: &str = "WASM filesystem plugins are read-only in this build";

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
    /// A read-only WASM filesystem plugin (`[[wasm]]` with kind `fs`).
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

/// Appends one read-only root per enabled `[[wasm]]` entry whose manifest has
/// the `fs` kind, after the WFX roots, and returns the opened hosts keyed by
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
        return Err(WASM_READ_ONLY.to_owned());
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

/// Runs one blocking call on the root's WASM filesystem host. A trap leaves
/// the wasmtime instance unusable, so the cached host is dropped and the next
/// call opens a fresh one; a guest plugin error (a missing folder, say) keeps
/// the healthy instance cached.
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
            if matches!(error, HostError::Wasm(_)) {
                lock(wasm_sessions()).remove(&root.path);
            }
            Err(error.to_string())
        }
    }
}

/// Refuses a WASM root for an operation the read-only slice does not support
/// (any write, transfer or download); TC roots pass through untouched.
fn ensure_tc_root(root: &FsRoot) -> Result<(), String> {
    if root.is_wasm() {
        Err(WASM_READ_ONLY.to_owned())
    } else {
        Ok(())
    }
}

/// Whether `path` is inside a WASM filesystem root; local paths, the root
/// list and WFX paths are not.
fn is_wasm_location(path: &str) -> bool {
    resolve(path).is_ok_and(|(root, _)| root.is_wasm())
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

/// Downloads a plugin file (`FsGetFileW`) to a local copy for preview, the
/// built-in viewer or the system's default program, and returns that copy.
/// Blocking: call from a background worker, never the UI thread.
pub(crate) fn materialize(path: &str) -> Result<PathBuf, String> {
    let (root, internal) = resolve(path)?;
    // The WASM host slice has no get-file; F3 / preview download is not
    // available for a WASM root yet.
    ensure_tc_root(&root)?;
    if internal == "\\" || internal.ends_with('\\') {
        return Err("a plugin directory can not be downloaded as a file".into());
    }
    let plugin = plugin_for(&root)?;
    let directory = open_cache_dir()
        .join(&root.id)
        .join(format!("{:016x}", cache_key(&internal)));
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{} could not be made: {error}", directory.display()))?;
    let target = directory.join(download_name(&internal));
    if let Err(error) = plugin.download(&internal, &target, true) {
        let _ = std::fs::remove_file(&target);
        return Err(error.to_string());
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
            wasm_opened(&root, outcome)
        }
    }
}

/// What a WASM filesystem plugin's answer to `open` means for the explorer.
/// `OpenLocally` would need the get-file transfer the host slice does not
/// have yet, so it is an error rather than a silent no-op.
fn wasm_opened(root: &FsRoot, outcome: WasmExecResult) -> Result<OpenedPlugin, String> {
    match outcome {
        WasmExecResult::Done => Ok(OpenedPlugin::Done),
        WasmExecResult::OpenLocally => {
            Err("opening a WASM filesystem file locally is not supported yet".into())
        }
        WasmExecResult::Navigate(target) => {
            Ok(OpenedPlugin::Navigate(navigate_target(root, &target)))
        }
    }
}

/// `FsPutFileW` with overwrite: sends the local copy of an opened plugin file
/// back over the original after the user confirmed it changed. Blocking; call
/// from a background worker.
pub(crate) fn upload_back(plugin_path: &str, local: &Path) -> Result<(), String> {
    let (root, internal) = resolve(plugin_path)?;
    ensure_tc_root(&root)?;
    let plugin = plugin_for(&root)?;
    plugin
        .upload(local, &internal, true)
        .map_err(|error| format!("{}: {error}", local.display()))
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

/// `FsMkDirW`: creates one folder in the plugin directory `cwd`. Blocking.
pub(crate) fn create_folder(cwd: &str, name: &str) -> Result<(), String> {
    let (root, internal) = resolve(cwd)?;
    ensure_tc_root(&root)?;
    let name = valid_child_name(name)?;
    let plugin = plugin_for(&root)?;
    let target = child_internal(&internal, name);
    plugin.mkdir(&target).map_err(|error| error.to_string())
}

/// `FsRenMovFileW` (move): renames a file or folder inside its plugin. Returns
/// the new explorer path. Blocking.
pub(crate) fn rename(old_path: &str, new_name: &str) -> Result<String, String> {
    let (root, internal) = resolve(old_path)?;
    ensure_tc_root(&root)?;
    let new_name = valid_child_name(new_name)?;
    let trimmed = internal.trim_end_matches('\\');
    let Some((parent_internal, _old_name)) = trimmed.rsplit_once('\\') else {
        return Err("a plugin root can not be renamed".into());
    };
    let parent_internal = if parent_internal.is_empty() {
        "\\"
    } else {
        parent_internal
    };
    let target = child_internal(parent_internal, new_name);
    let plugin = plugin_for(&root)?;
    plugin
        .rename(&internal, &target, false)
        .map_err(|error| error.to_string())?;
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

/// Permanently deletes plugin files/folders (`FsDeleteFileW`, `FsRemoveDirW`
/// recursively). Blocking; no recycle bin. Callers confirm first.
pub(crate) fn delete_paths(paths: &[String]) -> Result<(), String> {
    // Check every path first so a WASM root in the selection refuses the
    // whole delete before anything is removed.
    let mut resolved = Vec::with_capacity(paths.len());
    for path in paths {
        let (root, internal) = resolve(path)?;
        ensure_tc_root(&root)?;
        resolved.push((path, root, internal));
    }
    for (path, root, internal) in resolved {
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

/// Marks the current step and, for a pause or a Cancel, waits or stops here
/// (between files, never inside a plugin call). `Err("cancelled")` is how the
/// caller tells the user's Cancel from a failure.
fn transfer_step(progress: Option<&TransferProgress>, detail: String) -> Result<(), String> {
    let Some(progress) = progress else {
        return Ok(());
    };
    progress.set_detail(detail);
    progress.wait().map_err(|_| "cancelled".to_string())
}

/// `FsPutFileW` for a file, or `FsMkDirW` + each child for a folder.
fn upload_tree(
    plugin: &TcFsPlugin,
    local: &Path,
    internal: &str,
    overwrite: bool,
    progress: Option<&TransferProgress>,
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
    progress: Option<&TransferProgress>,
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
    progress: Option<&TransferProgress>,
) -> Result<(), String> {
    let (root, dest_internal) = resolve(dest_app)?;
    ensure_tc_root(&root)?;
    let plugin = plugin_for(&root)?;
    upload_tree(&plugin, source, &dest_internal, overwrite, progress)
}

fn download_from(
    source_app: &str,
    dest: &Path,
    overwrite: bool,
    progress: Option<&TransferProgress>,
) -> Result<(), String> {
    let (root, internal) = resolve(source_app)?;
    ensure_tc_root(&root)?;
    let plugin = plugin_for(&root)?;
    download_tree(&plugin, &internal, dest, overwrite, progress)
}

/// Copies or moves one plugin entry inside the same plugin
/// (`FsRenMovFileW`), or through a temp download + upload when source and
/// destination belong to different plugins.
fn copy_or_move_within(
    source_app: &str,
    dest_app: &str,
    move_it: bool,
    overwrite: bool,
    progress: Option<&TransferProgress>,
) -> Result<(), String> {
    let (source_root, source_internal) = resolve(source_app)?;
    let (dest_root, dest_internal) = resolve(dest_app)?;
    ensure_tc_root(&source_root)?;
    ensure_tc_root(&dest_root)?;
    if source_root.id == dest_root.id {
        let plugin = plugin_for(&source_root)?;
        let name = last_component(source_app);
        transfer_step(
            progress,
            format!("{} {name}", if move_it { "移动" } else { "复制" }),
        )?;
        return if move_it {
            plugin
                .rename(&source_internal, &dest_internal, overwrite)
                .map_err(|error| error.to_string())
        } else {
            plugin
                .copy_within(&source_internal, &dest_internal, overwrite)
                .map_err(|error| error.to_string())
        };
    }
    // A → B across plugins: get to a temp copy, put into B, delete the source
    // when moving, then drop the temp copy.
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
    progress: Option<&TransferProgress>,
) -> Result<Vec<String>, String> {
    // The WASM host slice has no transfer operations: a WASM root as the
    // destination or as any source refuses the whole transfer before
    // anything is touched.
    if is_wasm_location(dest_dir) {
        return Err(WASM_READ_ONLY.to_owned());
    }
    for source in sources {
        if is_wasm_location(&source.to_string_lossy()) {
            return Err(WASM_READ_ONLY.to_owned());
        }
    }
    let dest_is_wfx = is_location(dest_dir);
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
description = "Read-only virtual filesystem for tests"

[fs]
root_name = "Sample FS"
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
            wasm_opened(&root, WasmExecResult::Done).expect("done"),
            OpenedPlugin::Done
        ));
        match wasm_opened(&root, WasmExecResult::Navigate("\\docs\\".into())).expect("navigate") {
            OpenedPlugin::Navigate(target) => assert_eq!(target, "\\\\\\Sample FS\\docs"),
            other => panic!("expected Navigate, got {other:?}"),
        }
        // OpenLocally needs get-file, which this host slice does not have.
        let error = wasm_opened(&root, WasmExecResult::OpenLocally)
            .expect_err("OpenLocally is not supported yet");
        assert!(error.contains("not supported yet"), "{error}");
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
    fn wasm_roots_refuse_writes_transfers_and_downloads() {
        let scratch = Scratch::new("readonly");
        let plugin_dir = scratch.install_samplefs();
        scratch.write_config(&plugin_dir, true);
        let root = "\\\\\\Sample FS";
        let docs = "\\\\\\Sample FS\\docs";
        let file = "\\\\\\Sample FS\\readme.txt";
        let local = scratch.dir.join("local.txt");
        std::fs::write(&local, b"local").expect("local file");
        let local_dir = scratch.dir.join("local-dir");
        std::fs::create_dir_all(&local_dir).expect("local folder");

        fn refused<T>(result: Result<T, String>) {
            let error = result.err().expect("WASM root must refuse the operation");
            assert!(
                error.contains(WASM_READ_ONLY),
                "expected the read-only message, got: {error}"
            );
        }
        refused(create_folder(root, "new-folder"));
        refused(create_folder(docs, "new-folder"));
        refused(delete_paths(&[file.to_owned()]));
        refused(delete_paths(&[root.to_owned()]));
        // A WASM path refuses the whole selection before anything is removed.
        refused(delete_paths(&[file.to_owned(), "C:\\nope".to_owned()]));
        refused(transfer(std::slice::from_ref(&local), root, false, None));
        refused(transfer(std::slice::from_ref(&local), docs, true, None));
        refused(transfer(
            &[PathBuf::from(file)],
            &local_dir.to_string_lossy(),
            false,
            None,
        ));
        refused(transfer(
            &[PathBuf::from(file)],
            &local_dir.to_string_lossy(),
            true,
            None,
        ));
        refused(upload_back(file, &local));
        // F3 / preview materialization is not part of this slice either.
        refused(materialize(file));
        refused(materialize(root));

        let error = rename(docs, "renamed").expect_err("rename must be refused");
        assert!(error.contains(WASM_READ_ONLY), "{error}");
        let error = rename(file, "new.txt").expect_err("rename must be refused");
        assert!(error.contains(WASM_READ_ONLY), "{error}");

        // No content columns for WASM roots, and cancelling a (refused)
        // transfer touches no TC bridge.
        assert!(content_value(file, "samplefs", 0, 0).is_none());
        assert!(content_value(file, "other", 0, 0).is_none());
        kill_transfer_bridges(&[PathBuf::from(file), local.clone()]);

        // The refused calls left the read-only tree untouched.
        assert_eq!(
            read_location(root)
                .expect("listing after refused writes")
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>(),
            ["docs", "readme.txt", "logo.bin"]
        );
        assert!(
            std::fs::read_dir(&local_dir)
                .expect("local dir")
                .next()
                .is_none()
        );
        // A plain empty delete is still a no-op.
        assert!(delete_paths(&[]).is_ok());
    }
}
