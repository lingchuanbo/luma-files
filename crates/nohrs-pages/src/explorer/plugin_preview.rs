//! Viewer-plugin previews in the preview panel (WLX), chosen ahead of the
//! built-in previewers the way Total Commander's Quick View chooses a Lister
//! plugin.
//!
//! The panel asks the enabled `[[viewer]]` plugins in configured order. A
//! plugin whose detect string claims the file is opened on a worker thread and
//! asked to draw it (`ListLoadW`) in a borderless popup at the panel's
//! rectangle. When a plugin opens its window, its popup fills the preview's
//! content area and the built-in preview does not run; when no plugin claims
//! the file or none can open it, the built-in preview runs as before.
//!
//! Blocking work (reading the config, probing plugins, opening the bridge)
//! happens on the caller's worker thread, never on the UI thread. The popup is
//! kept on the panel's rectangle by a small slot thread that ends — and closes
//! the plugin window — when the pane hides or replaces the preview.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nohrs_core::config::paths;
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::detect::DetectExpr;
use nohrs_plugins::tc::{TcOptions, TcViewerPlugin, Timeouts, ViewerPopupRect};
use nohrs_plugins::viewer::ViewOptions;

use super::plugin_slot::{self, BoundsSink};
use super::viewer_thumb;

/// How long a plugin may take to answer `ListLoadW` before its bridge is
/// ended and the next candidate (or the built-in preview) takes over.
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);
/// How often the slot thread looks at the panel's last painted rectangle.
const SLOT_TICK: Duration = Duration::from_millis(16);
/// Where a popup waits until the panel has painted its rectangle once.
const PARKED: ViewerPopupRect = ViewerPopupRect {
    x: -32000,
    y: -32000,
    width: 64,
    height: 64,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A viewer plugin currently showing a file in a pane's preview panel.
pub(crate) struct PluginPreview {
    /// Distinguishes this session from an earlier one in async callbacks.
    pub(crate) id: u64,
    /// The plugin's id in `plugins.toml`.
    pub(crate) plugin: String,
    /// The file the popup shows.
    pub(crate) path: String,
    stop: Arc<AtomicBool>,
    closed: async_channel::Receiver<()>,
    /// The slot thread; dropped (detached) with the preview, and it ends on
    /// its own once `stop` is set.
    _thread: Mutex<Option<JoinHandle<()>>>,
}

impl PluginPreview {
    /// Tells the slot thread to close the plugin window and leave.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Fires when the plugin window went away — because the preview was
    /// replaced, or because the plugin closed it itself.
    pub(crate) fn closed(&self) -> async_channel::Receiver<()> {
        self.closed.clone()
    }
}

impl Drop for PluginPreview {
    fn drop(&mut self) {
        // Any path that drops the preview (a replaced file, a closed tab, a
        // dropped pane) stops its slot thread; the plugin window closes with
        // the viewer the thread owns.
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Asks the enabled `[[viewer]]` plugins whether one shows `file` in the
/// preview panel. Returns the plugin preview that opened, if any. Blocking:
/// run on a worker thread, never on the UI thread.
pub(crate) fn try_open(
    file: &Path,
    sink: &BoundsSink,
    owner: isize,
    scale: f32,
) -> Option<PluginPreview> {
    tracing::debug!(
        target: "lumafiles::plugin",
        "viewer preview: looking for a plugin for {}",
        file.display()
    );
    let config_file = paths::plugins_file();
    let config = plugins_file::load(&config_file)
        .map_err(|error| {
            tracing::warn!(target: "lumafiles::plugin", "viewer previews need plugins.toml: {error}");
            error
        })
        .ok()?;
    for plugin in config.viewer.iter().filter(|plugin| plugin.enabled) {
        let dll = viewer_thumb::absolute(&plugin.path, &config_file);
        let probe = viewer_thumb::probe(plugin, &dll);
        tracing::debug!(
            target: "lumafiles::plugin",
            "viewer preview: plugin {} probe detect={:?} preview={}",
            plugin.id,
            probe.detect,
            probe.preview
        );
        // The plugin's own detect string, unless the user set one for it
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
                    "viewer {} has a detection string this build cannot read ({error}); treating it as empty for the preview panel",
                    plugin.id
                );
                DetectExpr::catch_all()
            }
        };
        if !expression.matches_path(file, false) {
            continue;
        }
        tracing::debug!(
            target: "lumafiles::plugin",
            "viewer preview: plugin {} claims {}",
            plugin.id,
            file.display()
        );
        let viewer = match TcViewerPlugin::open(
            &dll,
            TcOptions {
                ini_name: paths::tc_ini_dir().join(format!("{}.ini", plugin.id)),
                bridge: None,
                timeouts: Timeouts {
                    slow_value: OPEN_TIMEOUT,
                    ..Timeouts::default()
                },
            },
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "viewer {} could not be opened for the preview panel: {error}",
                    plugin.id
                );
                continue;
            }
        };
        // The panel shows the plugin first, so the built-in media player is
        // not started for this file; the plugin gets the dark show flags.
        let options = ViewOptions {
            dark: nohrs_ui::theme::theme::is_dark(),
            ..ViewOptions::default()
        };
        let initial = sink
            .get()
            .and_then(|bounds| plugin_slot::screen_rect(owner, bounds, scale))
            .map_or(PARKED, |(x, y, width, height)| ViewerPopupRect {
                x,
                y,
                width,
                height,
            });
        let window = match viewer.open_popup(file, initial, Some(owner), options) {
            Ok(window) => window,
            Err(error) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "viewer {} could not show {} in the preview panel: {error}",
                    plugin.id,
                    file.display()
                );
                continue;
            }
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let popup = window.window as isize;
        let slot_plugin = plugin.id.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_sink = sink.clone();
        let (closed_tx, closed) = async_channel::bounded(1);
        let thread = std::thread::Builder::new()
            .name("luma-preview-slot".into())
            .spawn(move || {
                let mut last = None;
                loop {
                    if thread_stop.load(Ordering::SeqCst) {
                        tracing::debug!(
                            target: "lumafiles::plugin",
                            "slot {id} for {slot_plugin}: stop requested"
                        );
                        break;
                    }
                    if let Some(bounds) = thread_sink.get()
                        && let Some(rect) = plugin_slot::screen_rect(owner, bounds, scale)
                        && last != Some(rect)
                    {
                        plugin_slot::place(popup, rect);
                        last = Some(rect);
                    }
                    if !plugin_slot::exists(popup) {
                        tracing::debug!(
                            target: "lumafiles::plugin",
                            "slot {id} for {slot_plugin}: popup {popup:#x} is gone"
                        );
                        break;
                    }
                    std::thread::sleep(SLOT_TICK);
                }
                // The pane hears first, so it can put the built-in preview in
                // place while the bridge (and the plugin) are still closing.
                let _ = closed_tx.send_blocking(());
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "slot {id} for {slot_plugin}: notified, closing the viewer"
                );
                drop(viewer);
            });
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "the preview slot thread could not be started: {error}"
                );
                continue;
            }
        };
        tracing::info!(
            target: "lumafiles::plugin",
            "viewer {} shows {} in the preview panel",
            plugin.id,
            file.display()
        );
        return Some(PluginPreview {
            id,
            plugin: plugin.id.clone(),
            path: file.to_string_lossy().into_owned(),
            stop,
            closed,
            _thread: Mutex::new(Some(thread)),
        });
    }
    None
}
