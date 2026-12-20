//! F3 — the Lister: show the selected file or folder the way Total Commander
//! does (design §9.1, P2-b).
//!
//! F3 in the listing hands the selected file, or folder, to the first enabled
//! viewer plugin (WLX) whose detection expression claims it. The plugin draws
//! in its own window, owned by another process (the bridge, P2-a), and that
//! window stays above this program's main window. The first plugin whose
//! expression matches and whose `ListLoadW` gives a window wins; when none
//! claims the file or none can open it, the built-in preview opens instead
//! (`LumaPreview.exe`), as §9.4 says.
//!
//! Everything that loads a plugin, asks for its detection string, evaluates it
//! or opens a window runs on a thread of its own: the UI thread only hands the
//! selection over and shows what came of it as a notification. The winning
//! session is kept alive in a process-wide slot so its bridge — and the window
//! — stay up after the worker returns; the next F3 closes it first.
//!
//! Not here yet (later P2 steps): the TC Lister's own menu and keys (`N`/`P`
//! for the next/previous plugin, `Esc` to close, `Space`/`Backspace` for the
//! next file, search, copy, dark-mode menu), thumbnails, and the order setting
//! `builtin_first`. This is the F3 path only: plugin first, built-in preview
//! as the fallback.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use gpui::{Context, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;
use nohrs_core::config::paths;
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_plugins::config::{self as plugins_file, ViewerPlugin};
use nohrs_plugins::detect::DetectExpr;
use nohrs_plugins::tc::{TcOptions, TcViewerPlugin, Timeouts};
use nohrs_plugins::viewer::ViewOptions;

use super::ExplorerPane;

/// What one F3 came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Opened {
    /// A viewer plugin's window is up. `plugin` is its id in `plugins.toml`.
    Plugin { plugin: String, title: String },
    /// No plugin window is up: no plugin claimed the file, or none that did
    /// could open it (or `plugins.toml` could not be read). The built-in
    /// preview opens instead; `trouble` says why, when there is something to
    /// report beyond "nothing claimed it".
    Fallback { trouble: Option<String> },
}

/// The viewer session that owns the open window, kept so it outlives the
/// worker thread. Dropping it closes the window and ends the bridge.
struct Active {
    #[allow(dead_code)]
    plugin: TcViewerPlugin,
    #[allow(dead_code)]
    id: String,
}

fn active() -> &'static Mutex<Option<Active>> {
    static ACTIVE: OnceLock<Mutex<Option<Active>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

/// One F3 at a time: a second press waits here (on its own worker thread, not
/// on the UI thread) for the first to settle, then replaces its window.
fn gate() -> &'static Mutex<()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// F3's work, off the UI thread: chooses the viewer plugin for `file` and has
/// it open its window, or says that the built-in preview should take over.
///
/// `owner` is this program's main window (`HWND` as an integer): the viewer
/// window is owned by it, so it stays above the listing and is minimized with
/// it. `dark` passes the dark theme's `lcp_*` flags to the plugin.
pub(crate) fn open_in_lister(file: &Path, owner: Option<isize>, dark: bool) -> Opened {
    let _serial = lock(gate());
    // Whatever F3 opened before goes first: there is one Lister window at a
    // time, as in Total Commander.
    drop(lock(active()).take());

    let config = match plugins_file::load(&paths::plugins_file()) {
        Ok(config) => config,
        Err(error) => {
            return Opened::Fallback {
                trouble: Some(error.to_string()),
            };
        }
    };
    let enabled: Vec<&ViewerPlugin> = config
        .viewer
        .iter()
        .filter(|plugin| plugin.enabled)
        .collect();
    if enabled.is_empty() {
        return Opened::Fallback { trouble: None };
    }

    let settings = paths::tc_ini_dir();
    let mut trouble: Vec<String> = Vec::new();
    for plugin in enabled {
        let path = absolute(&plugin.path);
        // One ini name per plugin, beside the content plugins' own (§5.6).
        let ini = settings.join(format!("{}.ini", plugin.id));
        let viewer = match TcViewerPlugin::open(
            &path,
            TcOptions {
                ini_name: ini,
                bridge: None,
                timeouts: Timeouts::default(),
            },
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                trouble.push(format!("{}: {error}", plugin.id));
                continue;
            }
        };

        // The plugin's own detection string, unless the user set one for it.
        // `detect_string` starts the bridge and loads the plugin; a plugin
        // that cannot be loaded ends up with no string here and fails again
        // below when asked for a window, which is where it is reported.
        let detect_text = if plugin.detect.trim().is_empty() {
            viewer.detect_string().unwrap_or_default()
        } else {
            plugin.detect.clone()
        };
        let expression = match DetectExpr::parse(&detect_text) {
            Ok(expression) => expression,
            Err(error) => {
                // §4.1: an expression that cannot be read is treated like an
                // empty detection string — try every file — and reported.
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "plugin {} has a detection string this build cannot read ({error}); treating it as empty",
                    plugin.id
                );
                DetectExpr::catch_all()
            }
        };
        // `force` is false: FORCE only holds when the user picks a plugin by
        // hand, never when the viewer is chosen automatically.
        if !expression.matches_path(file, false) {
            continue;
        }

        let options = ViewOptions {
            dark,
            ..ViewOptions::default()
        };
        match viewer.open_window(file, options, owner) {
            Ok(window) => {
                let title = window.title.clone();
                *lock(active()) = Some(Active {
                    plugin: viewer,
                    id: plugin.id.clone(),
                });
                return Opened::Plugin {
                    plugin: plugin.id.clone(),
                    title,
                };
            }
            Err(error) => trouble.push(format!("{}: {error}", plugin.id)),
        }
        // `viewer` (the losing candidate) is dropped here: its bridge closes
        // the empty window and leaves.
    }

    Opened::Fallback {
        trouble: (!trouble.is_empty()).then(|| trouble.join("; ")),
    }
}

/// A plugin path made full: relative paths are relative to `plugins.toml`,
/// exactly as the settings page and the content-plugin columns resolve them.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        paths::plugins_file()
            .parent()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|| path.to_path_buf())
    }
}

impl ExplorerPane {
    /// F3: view the selected file or folder — in the first matching viewer
    /// plugin's own window, or in the built-in preview when no plugin opens
    /// it. With nothing selected, ask for an object to be selected (as Total
    /// Commander does) and open nothing.
    ///
    /// Reports go through in-app notifications: the footer's status slot is
    /// squeezed by the filter field and counters in a split pane (a line
    /// there can shrink to "…"), and the prompt must be readable.
    pub(crate) fn view_in_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_paths().into_iter().next() else {
            window.push_notification(
                Notification::warning(t!("Selecione um arquivo ou pasta para ver.")),
                cx,
            );
            cx.notify();
            return;
        };
        let owner = crate::ipc::window_hwnd(window).map(|handle| handle as isize);
        let dark = nohrs_ui::theme::theme::is_dark();
        let work_path = PathBuf::from(&path);
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let outcome = open_in_lister(&work_path, owner, dark);
            if sender.send_blocking(outcome).is_err() {
                tracing::debug!("an F3 outcome arrived after the window went away");
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(outcome) = receiver.recv().await else {
                return;
            };
            this.update_in(cx, |_pane, window, cx| {
                let fallback = match &outcome {
                    Opened::Plugin { title, plugin } => {
                        tracing::debug!(
                            target: "lumafiles::plugin",
                            "F3 opened the viewer: {title} ({plugin})"
                        );
                        None
                    }
                    Opened::Fallback { .. } => Some(path.clone()),
                };
                match &outcome {
                    Opened::Plugin { .. } => {}
                    Opened::Fallback { trouble: None } => {
                        window.push_notification(
                            Notification::info(t!(
                                "Nenhum plugin de visualizador para este arquivo; abrindo a pré-visualização interna."
                            )),
                            cx,
                        );
                    }
                    Opened::Fallback {
                        trouble: Some(trouble),
                    } => {
                        let message = tf!(
                            "O visualizador de plugins não abriu o arquivo ({errors}); abrindo a pré-visualização interna.",
                            errors = trouble
                        );
                        window.push_notification(Notification::warning(message), cx);
                    }
                }
                if let Some(file) = &fallback
                    && let Err(error) = crate::preview_process::open_in_new_process(file)
                {
                    let message = tf!(
                        "Não foi possível abrir a pré-visualização: {error}",
                        error = error
                    );
                    window.push_notification(Notification::error(message), cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fallback_without_trouble_is_what_no_matching_plugin_comes_to() {
        // What the notification picks: trouble present means plugins were
        // tried and failed (a warning), absent means nothing claimed the file
        // (plain information).
        let none = Opened::Fallback { trouble: None };
        let failed = Opened::Fallback {
            trouble: Some("slister: the plugin could not show the file".into()),
        };
        assert_ne!(none, failed);
        assert!(matches!(none, Opened::Fallback { trouble: None }));
    }
}
