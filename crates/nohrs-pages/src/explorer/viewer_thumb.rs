//! Viewer-plugin thumbnails (`ListGetPreviewBitmapW`), for files Windows has
//! no picture for (design §9.3, P2-d).
//!
//! The order for a file's own picture is: a custom picture the app makes
//! itself → the Shell's thumbnail → a viewer plugin's `thumbnail()` → the
//! file type's icon. This module is the third step, called from the slow
//! thumbnail workers after the Shell has declined a file.
//!
//! Enabled `[[viewer]]` plugins are asked in configured order. A plugin is
//! only asked when it exports `ListGetPreviewBitmapW`; whether it does, and
//! what its own detect string is, is cached per plugin file (keyed by its
//! modification time), so a plugin without the function costs one probe per
//! app run, not one bridge per thumbnail. The plugin's detect string must
//! claim the file (FORCE is false here, as for an automatic F3).
//!
//! Each thumbnail is made in a bridge of its own (the plugin's `ListLoadW`
//! window is never touched) with a short watchdog: a plugin that hangs while
//! drawing its preview loses only that bridge, and the next plugin — or the
//! type icon — takes over. Everything here runs on a thumbnail worker thread,
//! never on the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use gpui::RenderImage;
use nohrs_core::config::paths;
use nohrs_plugins::config::{self as plugins_file, ViewerPlugin};
use nohrs_plugins::detect::DetectExpr;
use nohrs_plugins::tc::{TcOptions, TcViewerPlugin, Timeouts};

/// How long one viewer plugin gets for its thumbnail before its bridge is
/// ended and the next candidate (or the icon) takes over.
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(6);
/// How long loading a plugin for the capability probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// What asking a plugin once taught us about it: its own detect string and
/// whether it exports `ListGetPreviewBitmapW`.
#[derive(Clone)]
pub(crate) struct Probe {
    pub(crate) detect: Option<String>,
    pub(crate) preview: bool,
}

struct Cached {
    modified: Option<SystemTime>,
    probe: Probe,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Timeouts for the short-lived bridges this module starts: the plugin's
/// own load is bounded by `PROBE_TIMEOUT`/`THUMBNAIL_TIMEOUT`, and giving up
/// on a windowless bridge should not take the usual half minute.
fn short_timeouts(after: Duration) -> Timeouts {
    Timeouts {
        call: after,
        slow_value: after,
        unload: Duration::from_millis(800),
        ..Timeouts::default()
    }
}

fn ini_for(plugin: &ViewerPlugin) -> PathBuf {
    paths::tc_ini_dir().join(format!("{}.ini", plugin.id))
}

/// A viewer plugin's absolute path: relative entries are relative to
/// `plugins.toml`, as everywhere else.
pub(crate) fn absolute(path: &Path, config_file: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        config_file
            .parent()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|| path.to_path_buf())
    }
}

/// Capability probe for one plugin: loads it in a bridge of its own (once per
/// file modification time per app run), asks for its detect string and
/// whether it exports `ListGetPreviewBitmapW`, and lets the bridge go.
///
/// Reads the filesystem on a background worker; called from the thumbnail
/// thread only.
#[allow(clippy::disallowed_methods)]
pub(crate) fn probe(plugin: &ViewerPlugin, dll: &Path) -> Probe {
    let modified = std::fs::metadata(dll).and_then(|meta| meta.modified()).ok();
    if let Some(hit) = lock(cache())
        .get(dll)
        .filter(|cached| cached.modified == modified)
    {
        return hit.probe.clone();
    }
    let probed = match TcViewerPlugin::open(
        dll,
        TcOptions {
            ini_name: ini_for(plugin),
            bridge: None,
            timeouts: short_timeouts(PROBE_TIMEOUT),
        },
    ) {
        Ok(viewer) => {
            let detect = viewer.detect_string();
            let preview = viewer.preview_bitmap_supported();
            tracing::debug!(
                target: "lumafiles::plugin",
                "viewer {}: preview bitmap = {preview}",
                plugin.id
            );
            Probe { detect, preview }
        }
        Err(error) => {
            tracing::debug!(
                target: "lumafiles::plugin",
                "viewer {} could not be probed for thumbnails: {error}",
                plugin.id
            );
            Probe {
                detect: None,
                preview: false,
            }
        }
    };
    lock(cache()).insert(
        dll.to_path_buf(),
        Cached {
            modified,
            probe: probed.clone(),
        },
    );
    probed
}

/// A viewer plugin's thumbnail of `path`, if one of the enabled `[[viewer]]`
/// plugins claims the file, exports `ListGetPreviewBitmapW`, and makes a
/// picture for it. `edge` is the largest width/height wanted, in pixels.
///
/// Blocking: called from a slow thumbnail worker, never the UI thread.
pub(crate) fn viewer_thumbnail(path: &Path, edge: u32) -> Option<RenderImage> {
    let config_file = paths::plugins_file();
    let config = plugins_file::load(&config_file).ok()?;
    let enabled: Vec<&ViewerPlugin> = config
        .viewer
        .iter()
        .filter(|plugin| plugin.enabled)
        .collect();
    let edge = edge.clamp(32, 1024) as i32;
    for plugin in enabled {
        let dll = absolute(&plugin.path, &config_file);
        let probe = probe(plugin, &dll);
        if !probe.preview {
            continue;
        }
        // The plugin's own detection string, unless the user set one for it
        // (same rule as F3). FORCE is false: this is an automatic choice.
        let detect_text = if plugin.detect.trim().is_empty() {
            probe.detect.unwrap_or_default()
        } else {
            plugin.detect.clone()
        };
        let expression = match DetectExpr::parse(&detect_text) {
            Ok(expression) => expression,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "viewer {} has a detection string this build cannot read ({error}); treating it as empty for thumbnails",
                    plugin.id
                );
                DetectExpr::catch_all()
            }
        };
        if !expression.matches_path(path, false) {
            continue;
        }
        let viewer = match TcViewerPlugin::open(
            &dll,
            TcOptions {
                ini_name: ini_for(plugin),
                bridge: None,
                timeouts: short_timeouts(THUMBNAIL_TIMEOUT),
            },
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "viewer {} could not be opened for a thumbnail: {error}",
                    plugin.id
                );
                continue;
            }
        };
        match viewer.thumbnail(path, edge, edge) {
            Ok(Some(shot)) => {
                if let Some(image) =
                    super::thumbnails::render_image(shot.width, shot.height, shot.bgra)
                {
                    tracing::debug!(
                        target: "lumafiles::plugin",
                        "viewer {} made a {}x{} thumbnail for {}",
                        plugin.id,
                        shot.width,
                        shot.height,
                        path.display()
                    );
                    return Some(image);
                }
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "viewer {} returned a thumbnail whose pixels do not fit its size",
                    plugin.id
                );
            }
            Ok(None) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "viewer {} has no thumbnail for {}",
                    plugin.id,
                    path.display()
                );
            }
            Err(error) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "viewer {} did not make a thumbnail for {}: {error}",
                    plugin.id,
                    path.display()
                );
            }
        }
        // The bridge for this attempt goes when `viewer` drops here.
    }
    // Native WASM viewer plugins (P4) come after the WLX plugins and before
    // the file type's icon.
    if let Some(image) = super::wasm_viewer::thumbnail(path, edge as u32) {
        return Some(image);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_plugin_paths_are_resolved_beside_the_plugins_file() {
        let config = Path::new("D:\\cfg\\userdata\\plugins.toml");
        assert_eq!(
            absolute(Path::new("wlx\\slister.wlx64"), config),
            PathBuf::from("D:\\cfg\\userdata\\wlx\\slister.wlx64")
        );
        assert_eq!(
            absolute(Path::new("D:\\plugins\\a.wlx64"), config),
            PathBuf::from("D:\\plugins\\a.wlx64")
        );
    }

    #[test]
    fn short_timeouts_bound_the_thumbnail_bridges() {
        let timeouts = short_timeouts(THUMBNAIL_TIMEOUT);
        assert_eq!(timeouts.slow_value, THUMBNAIL_TIMEOUT);
        assert_eq!(timeouts.call, THUMBNAIL_TIMEOUT);
        assert!(timeouts.unload < Duration::from_secs(1));
        // Everything not named keeps the plugin defaults.
        assert_eq!(timeouts.handshake, Timeouts::default().handshake);
    }
}
