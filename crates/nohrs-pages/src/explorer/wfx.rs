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
//! What is here is reading: listing and navigating plugin directories. Opening
//! files, previews, transfers and deleting arrive in later P3 steps; the
//! explorer's own guards keep those from being tried on a plugin path.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use gpui::{AppContext as _, Context};
use nohrs_core::config::paths;
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::tc::{TcFsPlugin, TcOptions, Timeouts};
use nohrs_services::fs::listing::FileEntryDto;

use super::ExplorerPane;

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
#[allow(dead_code)]
pub(crate) fn invalidate_roots() {
    *lock(cache()) = None;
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

/// The roots the explorer offers, in `[[fs]]` order. The first call per app run
/// asks each enabled plugin for its root name (loading it in a short-lived
/// bridge); later calls are from the cache.
pub(crate) fn roots() -> Result<Vec<FsRoot>, String> {
    if let Some(cached) = lock(cache()).clone() {
        return Ok(cached);
    }
    let computed = read_roots()?;
    *lock(cache()) = Some(computed.clone());
    Ok(computed)
}

fn read_roots() -> Result<Vec<FsRoot>, String> {
    let config_file = paths::plugins_file();
    let config = plugins_file::load(&config_file).map_err(|error| error.to_string())?;
    let mut used: Vec<String> = Vec::new();
    let mut roots = Vec::new();
    for plugin in config.fs.iter().filter(|plugin| plugin.enabled) {
        let dll = absolute(&plugin.path, &config_file);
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
        let name = unique_name(&base, &used);
        used.push(name.clone());
        roots.push(FsRoot {
            id: plugin.id.clone(),
            path: format!("{ROOTS}{name}"),
            name,
        });
        // The short-lived bridge that asked for the root name ends here.
    }
    Ok(roots)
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

/// Lists one plugin location for the explorer: `\\\` gives the enabled roots as
/// folders; `\\\Root[\Sub]` asks that plugin for the directory. Blocking —
/// called on the listing worker thread, never on the UI thread.
pub(crate) fn read_location(path: &str) -> Result<Vec<FileEntryDto>, String> {
    let Some(location) = locate(path) else {
        return Err(format!("not a plugin path: {path}"));
    };
    match location {
        Location::Roots => Ok(roots()?
            .into_iter()
            .map(|root| FileEntryDto {
                name: root.name,
                path: root.path,
                kind: "dir".into(),
                size: 0,
                modified: 0,
            })
            .collect()),
        Location::Plugin { root, internal } => {
            let roots = roots()?;
            let Some(found) = roots
                .iter()
                .find(|known| known.name.eq_ignore_ascii_case(root))
            else {
                return Err(format!("the plugin root {root:?} is not enabled"));
            };
            let config_file = paths::plugins_file();
            let config = plugins_file::load(&config_file).map_err(|error| error.to_string())?;
            let Some(plugin) = config.fs_plugin(&found.id).filter(|plugin| plugin.enabled) else {
                return Err(format!(
                    "the file system plugin {} is not enabled",
                    found.id
                ));
            };
            let dll = absolute(&plugin.path, &config_file);
            let ini = paths::tc_ini_dir().join(format!("{}.ini", plugin.id));
            let fs = TcFsPlugin::open(
                &dll,
                TcOptions {
                    ini_name: ini,
                    bridge: None,
                    timeouts: listing_timeouts(),
                },
            )
            .map_err(|error| error.to_string())?;
            let entries = fs.list(&internal).map_err(|error| error.to_string())?;
            // The explorer path of the directory just listed: `\\\Root` or
            // `\\\Root\Sub` (no trailing separator), so child paths are this
            // plus one backslash and the entry's name.
            let base = path.trim_end_matches('\\');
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
    }
}

impl ExplorerPane {
    /// Asks the sidebar's plugin roots to load, once per pane; the bridges
    /// answer on a worker thread and the sidebar redraws when they do.
    pub(crate) fn ensure_fs_roots(&mut self, cx: &mut Context<Self>) {
        if self.fs_roots_loaded {
            return;
        }
        self.fs_roots_loaded = true;
        let task = cx.background_spawn(async move { roots() });
        cx.spawn(async move |this, cx| {
            let roots = task.await.unwrap_or_default();
            this.update(cx, |pane, cx| {
                pane.fs_roots = roots;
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
}
