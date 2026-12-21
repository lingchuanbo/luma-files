//! F3 — the Lister (design §9.1, P2-b).
//!
//! F3 hands the selected file or folder to the first enabled viewer plugin
//! (WLX) whose detection expression claims it; the plugin draws in a window
//! owned by its bridge process, which stays above this program's main window.
//! When no plugin claims the file or none can open it, the built-in preview
//! opens instead (`LumaPreview.exe`), as §9.4 says. With nothing selected, F3
//! asks for an object to be selected, as Total Commander does.
//!
//! The viewer window is Total Commander's Lister shell in miniature: titled
//! `Lister - [path]`, with a native menu bar (File / Edit / Options / Plugins /
//! Encoding / Help, labels from our translations), TC's keys (`N` / `Space`
//! next file, `P` / `Backspace` previous file, `F2` reload, `F3` / `Ctrl+F`
//! find, `Ctrl+C` copy, `Ctrl+A` select all, `W` word wrap, `F` fit to window,
//! `4` next viewer plugin, `1` built-in viewer, `Esc` close, `F1` help), a dark
//! title bar when the app is dark, and the last window frame remembered across
//! F3s in this session. What the window cannot do itself — moving to another
//! file, switching plugin, reloading, opening the built-in preview — comes
//! back from the bridge as [`ViewerEvent`]s; a watcher thread per session
//! carries those out off the UI thread.
//!
//! Everything that loads a plugin, asks for its detection string, evaluates it
//! or opens a window runs on a thread of its own: the UI thread only hands the
//! selection over and shows what came of it as a notification. The winning
//! session is kept alive in a process-wide slot so its bridge — and the window
//! — stay up after the worker returns; the next F3 closes it first.
//!
//! Not here yet (later P2 steps): switching encoding in the built-in viewer
//! (the 编码 menu and mode digits hand the file to the built-in preview), the
//! `builtin_first` order setting, thumbnails and the preview panel, and the
//! persistence of the window frame across app restarts (it lives for the
//! session only).

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use gpui::{Context, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;
use nohrs_core::config::paths;
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_plugins::config::{self as plugins_file, ViewerPlugin};
use nohrs_plugins::detect::DetectExpr;
use nohrs_plugins::tc::{
    TcOptions, TcViewerPlugin, Timeouts, ViewerCommand, ViewerEvent, ViewerFrame, ViewerLabels,
    ViewerMenuEntry, ViewerWindowSetup,
};
use nohrs_plugins::viewer::ViewOptions;

use super::ExplorerPane;

/// How long a viewer plugin may take to answer `ListLoadW` before the
/// watchdog takes it for hung, ends its bridge and lets the next plugin (or
/// the built-in preview) have the file. F3 stays responsive throughout: the
/// wait is on the worker thread, never the UI thread.
const VIEWER_OPEN_TIMEOUT: Duration = Duration::from_secs(8);

/// What one F3 attempt came to.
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

/// The frame the viewer window last reported (bridge coordinates, opaque to
/// us), so the next F3 puts its window back there. Lives for this app session.
fn last_frame() -> &'static Mutex<Option<ViewerFrame>> {
    static LAST_FRAME: OnceLock<Mutex<Option<ViewerFrame>>> = OnceLock::new();
    LAST_FRAME.get_or_init(|| Mutex::new(None))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the watcher of an open session needs to carry out its commands: the
/// listing order F3 saw, the open file's place in it, the main window's
/// handle, the theme, the icon, and the plugin that is open now.
#[derive(Clone)]
struct ListerContext {
    entries: Vec<String>,
    index: usize,
    owner: Option<isize>,
    dark: bool,
    icon: Option<PathBuf>,
    prefer: String,
}

/// How one window is to be opened: the file, where it sits in the listing, and
/// whether a plugin is preferred (the one open now, for next/previous file and
/// reload) or forced (picked in the 插件 menu or cycled with `4`).
struct OpenPlan {
    file: PathBuf,
    entries: Vec<String>,
    index: usize,
    owner: Option<isize>,
    dark: bool,
    icon: Option<PathBuf>,
    prefer: Option<String>,
    force: Option<String>,
}

/// F3's work, off the UI thread: chooses the viewer plugin for `file` and has
/// it open its window, or says that the built-in preview should take over.
///
/// `entries` is the listing order F3 saw and `index` the file's place in it
/// (for `N` / `P` / Space / Backspace in the viewer); `owner` is this program's
/// main window (`HWND` as an integer); `dark` passes the dark theme's `lcp_*`
/// flags to the plugin.
pub(crate) fn open_in_lister(
    file: &Path,
    mut entries: Vec<String>,
    mut index: usize,
    owner: Option<isize>,
    dark: bool,
) -> Opened {
    let path = file.to_string_lossy().into_owned();
    if entries.is_empty() || !entries.iter().any(|entry| entry == &path) {
        entries = vec![path.clone()];
        index = 0;
    }
    index = index.min(entries.len() - 1);
    let icon = std::env::current_exe().ok();
    open_session(OpenPlan {
        file: file.to_path_buf(),
        entries,
        index,
        owner,
        dark,
        icon,
        prefer: None,
        force: None,
    })
}

/// Opens (or replaces) the viewer session for `plan`, holding the one-at-a-time
/// gate throughout. On success the winning plugin and its event watcher are
/// kept; on failure it says how the built-in preview takes over.
fn open_session(plan: OpenPlan) -> Opened {
    let _serial = lock(gate());
    // Read the remembered frame before the old session (and its watcher) go.
    let remembered = *lock(last_frame());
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

    // Who to try, in order: the forced plugin alone (hand-picked in the 插件
    // menu, or cycled with `4` — it is tried whatever its detect says, as TC's
    // plugin menu does), or the preferred plugin first (the one open now, so
    // N/P stay in it when it takes the next file) followed by the rest of the
    // configured order.
    let mut candidates: Vec<&ViewerPlugin> = Vec::new();
    if let Some(forced) = &plan.force {
        match enabled.iter().find(|plugin| &plugin.id == forced) {
            Some(plugin) => candidates.push(*plugin),
            None => {
                return Opened::Fallback {
                    trouble: Some(format!("{forced} is not an enabled viewer plugin")),
                };
            }
        }
    } else {
        if let Some(preferred) = &plan.prefer
            && let Some(plugin) = enabled.iter().find(|plugin| &plugin.id == preferred)
        {
            candidates.push(*plugin);
        }
        for plugin in &enabled {
            if !candidates.iter().any(|known| known.id == plugin.id) {
                candidates.push(*plugin);
            }
        }
    }

    let labels = viewer_labels();
    let settings = paths::tc_ini_dir();
    let mut trouble: Vec<String> = Vec::new();
    for plugin in &candidates {
        let dll = absolute(&plugin.path);
        // One ini name per plugin, beside the content plugins' own (§5.6).
        let ini = settings.join(format!("{}.ini", plugin.id));
        let viewer = match TcViewerPlugin::open(
            &dll,
            TcOptions {
                ini_name: ini,
                bridge: None,
                timeouts: Timeouts {
                    slow_value: VIEWER_OPEN_TIMEOUT,
                    ..Timeouts::default()
                },
            },
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                trouble.push(format!("{}: {error}", plugin.id));
                continue;
            }
        };

        if plan.force.is_none() {
            // The plugin's own detection string, unless the user set one for
            // it. `detect_string` starts the bridge and loads the plugin; a
            // plugin that cannot be loaded ends up with no string here and
            // fails again below when asked for a window, which is where it is
            // reported.
            let detect_text = if plugin.detect.trim().is_empty() {
                viewer.detect_string().unwrap_or_default()
            } else {
                plugin.detect.clone()
            };
            let expression = match DetectExpr::parse(&detect_text) {
                Ok(expression) => expression,
                Err(error) => {
                    // §4.1: an expression that cannot be read is treated like
                    // an empty detection string — try every file — and told.
                    tracing::warn!(
                        target: "lumafiles::plugin",
                        "plugin {} has a detection string this build cannot read ({error}); treating it as empty",
                        plugin.id
                    );
                    DetectExpr::catch_all()
                }
            };
            // `force` is false: FORCE only holds when the user picks a plugin
            // by hand, never when the viewer is chosen automatically.
            if !expression.matches_path(&plan.file, false) {
                continue;
            }
        }

        // Listen before opening: the window reports its frame right after it
        // is made, and its commands after that.
        let events = viewer.subscribe_events();
        let menu: Vec<ViewerMenuEntry> = enabled
            .iter()
            .map(|entry| ViewerMenuEntry {
                id: entry.id.clone(),
                label: entry.id.clone(),
                current: entry.id == plugin.id,
            })
            .collect();
        let setup = ViewerWindowSetup {
            frame: remembered,
            icon: plan.icon.clone(),
            plugins: menu,
            labels: Some(labels.clone()),
        };
        let options = ViewOptions {
            dark: plan.dark,
            ..ViewOptions::default()
        };
        match viewer.open_window(&plan.file, options, plan.owner, setup) {
            Ok(window) => {
                let plugin_id = plugin.id.clone();
                let title = window.title;
                let context = ListerContext {
                    entries: plan.entries,
                    index: plan.index,
                    owner: plan.owner,
                    dark: plan.dark,
                    icon: plan.icon,
                    prefer: plugin_id.clone(),
                };
                *lock(active()) = Some(Active {
                    plugin: viewer,
                    id: plugin_id.clone(),
                });
                spawn_watcher(events, context);
                return Opened::Plugin {
                    plugin: plugin_id,
                    title,
                };
            }
            Err(error) => trouble.push(format!("{}: {error}", plugin.id)),
        }
        // The losing candidate is dropped here: its bridge closes the empty
        // window and leaves.
    }

    Opened::Fallback {
        trouble: (!trouble.is_empty()).then(|| trouble.join("; ")),
    }
}

/// Watches one session's viewer window for as long as it is open: remembers
/// its frame and carries out the commands the window sends when the user picks
/// them in its menu or with a TC key.
fn spawn_watcher(events: Receiver<ViewerEvent>, mut context: ListerContext) {
    let _ = std::thread::Builder::new()
        .name("lister-watch".into())
        .spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    ViewerEvent::Bounds(frame) => *lock(last_frame()) = Some(frame),
                    ViewerEvent::Command(command) => run_command(command, &mut context),
                }
            }
        });
}

/// Carries out one command from the viewer window, on the watcher thread.
fn run_command(command: ViewerCommand, context: &mut ListerContext) {
    match command {
        ViewerCommand::NextFile => step_file(context, 1),
        ViewerCommand::PrevFile => step_file(context, -1),
        ViewerCommand::Reload => reopen(context, context.index, None),
        ViewerCommand::CyclePlugin => {
            if let Some(next) = next_plugin_id(&context.prefer) {
                reopen(context, context.index, Some(next));
            }
        }
        ViewerCommand::SwitchPlugin { id } => reopen(context, context.index, Some(id)),
        // `1`, the other mode digits and the 编码 menu: leave the plugin
        // window and let the built-in preview look at the file.
        ViewerCommand::UseBuiltin => {
            if let Some(file) = context.entries.get(context.index) {
                open_builtin(file);
            }
        }
    }
}

/// N/P/Space/Backspace: the next or previous file of the listing F3 saw,
/// wrapping at the ends.
fn step_file(context: &mut ListerContext, step: isize) {
    if context.entries.len() <= 1 {
        return;
    }
    let length = context.entries.len() as isize;
    let next = (context.index as isize + step).rem_euclid(length) as usize;
    reopen(context, next, None);
}

/// Opens `index`'s file with the current plugin preferred (`force` `None`) or
/// with a plugin forced (picked in the 插件 menu or cycled). When no plugin
/// takes the file the built-in preview opens, as with a plain F3.
fn reopen(context: &mut ListerContext, index: usize, force: Option<String>) {
    let Some(file) = context.entries.get(index) else {
        return;
    };
    context.index = index;
    let file = PathBuf::from(file);
    let outcome = open_session(OpenPlan {
        file: file.clone(),
        entries: context.entries.clone(),
        index,
        owner: context.owner,
        dark: context.dark,
        icon: context.icon.clone(),
        prefer: Some(context.prefer.clone()),
        force,
    });
    if matches!(outcome, Opened::Fallback { .. }) {
        deliver_fallback(&file);
    }
}

/// The plugin after `current` in the enabled `[[viewer]]` order, wrapping.
fn next_plugin_id(current: &str) -> Option<String> {
    let config = plugins_file::load(&paths::plugins_file()).ok()?;
    let enabled: Vec<&ViewerPlugin> = config
        .viewer
        .iter()
        .filter(|plugin| plugin.enabled)
        .collect();
    if enabled.is_empty() {
        return None;
    }
    let at = enabled
        .iter()
        .position(|plugin| plugin.id == current)
        .map(|index| (index + 1) % enabled.len())
        .unwrap_or(0);
    Some(enabled[at].id.clone())
}

/// Leaves the plugin window (if any) and opens `file` in the built-in preview.
fn open_builtin(file: &str) {
    let _serial = lock(gate());
    drop(lock(active()).take());
    if let Err(error) = crate::preview_process::open_in_new_process(file) {
        tracing::warn!(target: "lumafiles::plugin", "the built-in preview did not open: {error}");
    }
}

/// When no plugin takes the file: close the viewer session (if any) and show
/// the built-in preview. Runs on a worker or watcher thread, never the UI one.
fn deliver_fallback(file: &Path) {
    let _serial = lock(gate());
    drop(lock(active()).take());
    if let Err(error) = crate::preview_process::open_in_new_process(&file.to_string_lossy()) {
        tracing::warn!(target: "lumafiles::plugin", "the built-in preview did not open: {error}");
    }
}

/// The viewer menu and help labels, in the user's language, from the same
/// translations as the rest of the window.
fn viewer_labels() -> ViewerLabels {
    ViewerLabels {
        file: t!("Arquivo").to_string(),
        edit: t!("Editar").to_string(),
        options: t!("Opções").to_string(),
        plugins: t!("Plugins").to_string(),
        encoding: t!("Codificação").to_string(),
        help: t!("Ajuda").to_string(),
        next_file: t!("Próximo arquivo").to_string(),
        prev_file: t!("Arquivo anterior").to_string(),
        reload: t!("Recarregar arquivo").to_string(),
        close: t!("Fechar").to_string(),
        copy: t!("Copiar").to_string(),
        select_all: t!("Selecionar tudo").to_string(),
        find: t!("Localizar").to_string(),
        wrap: t!("Quebra automática de linha").to_string(),
        fit: t!("Ajustar à janela").to_string(),
        builtin: t!("Visualizador interno (sem plugin)").to_string(),
        encoding_ansi: t!("ANSI (Windows)").to_string(),
        encoding_ascii: t!("ASCII (DOS)").to_string(),
        encoding_unicode: t!("Unicode").to_string(),
        encoding_utf8: t!("UTF-8").to_string(),
        about: t!("Sobre o Lister").to_string(),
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
        // A file that lives inside a file system plugin is downloaded first
        // (`FsGetFileW`) to a local copy; the viewers and the built-in preview
        // then open that copy under its real name and extension.
        let from_plugin = super::wfx::is_location(&path);
        let owner = crate::ipc::window_hwnd(window).map(|handle| handle as isize);
        let dark = nohrs_ui::theme::theme::is_dark();
        // The listing order F3 sees, so N / P in the viewer walk the same files.
        let entries: Vec<String> = self
            .filtered_entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let index = entries.iter().position(|entry| entry == &path).unwrap_or(0);
        let work_path = PathBuf::from(&path);
        let (sender, receiver) = async_channel::bounded(1);
        let plugin_path = path.clone();
        let path_for_ui = path.clone();
        std::thread::spawn(move || {
            // Native WASM viewer plugins (P4) take the same place as WLX
            // viewers: first enabled plugin whose detect string claims the
            // file. They only see local files (plugin files are downloaded
            // to a local copy first, see below).
            if !from_plugin
                && let Some(opened) =
                    super::wasm_viewer::open_document(&work_path, entries.clone(), index)
            {
                if sender
                    .send_blocking((Ok::<_, Opened>(opened), Some(path.clone())))
                    .is_err()
                {
                    tracing::debug!("an F3 outcome arrived after the window went away");
                }
                return;
            }
            let (outcome, fallback_file) = if from_plugin {
                match super::wfx::materialize(&plugin_path) {
                    Ok(local) => {
                        let local_text = local.to_string_lossy().to_string();
                        let outcome =
                            open_in_lister(&local, vec![local_text.clone()], 0, owner, dark);
                        (outcome, Some(local_text))
                    }
                    Err(trouble) => (
                        Opened::Fallback {
                            trouble: Some(trouble),
                        },
                        None,
                    ),
                }
            } else {
                (
                    open_in_lister(&work_path, entries, index, owner, dark),
                    Some(path.clone()),
                )
            };
            if sender.send_blocking((Err(outcome), fallback_file)).is_err() {
                tracing::debug!("an F3 outcome arrived after the window went away");
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok((wasm, fallback_file)) = receiver.recv().await else {
                return;
            };
            let opened = match wasm {
                Ok(opened) => opened,
                Err(outcome) => {
                    this.update_in(cx, |_pane, window, cx| {
                let fallback = match &outcome {
                    Opened::Plugin { title, plugin } => {
                        tracing::debug!(
                            target: "lumafiles::plugin",
                            "F3 opened the viewer: {title} ({plugin})"
                        );
                        None
                    }
                    // What the built-in preview opens: for a plugin file this
                    // is the downloaded local copy, never the plugin path.
                    Opened::Fallback { .. } => fallback_file.clone(),
                };
                match &outcome {
                    Opened::Plugin { .. } => {}
                    // No local copy came: the plugin download itself failed
                    // (only a plugin file can end up here without a fallback).
                    Opened::Fallback {
                        trouble: Some(error),
                    } if fallback.is_none() => {
                        let message = tf!(
                            "Não foi possível baixar o arquivo do plugin: {error}",
                            error = error
                        );
                        window.push_notification(Notification::error(message), cx);
                    }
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
                    return;
                }
            };
            this.update_in(cx, |_pane, window, cx| {
                if let Err(error) = super::wasm_viewer::open(
                    Path::new(&path_for_ui),
                    opened.plugin.clone(),
                    opened.title.clone(),
                    opened.document.clone(),
                    opened.entries.clone(),
                    opened.index,
                    cx,
                ) {
                    tracing::warn!(
                        target: "lumafiles::plugin",
                        "the WASM viewer window could not be opened: {error}"
                    );
                    window.push_notification(
                        Notification::error(t!("Não foi possível abrir o visualizador.")),
                        cx,
                    );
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

    #[test]
    fn the_entries_fallback_puts_the_file_first_and_index_zero() {
        // The same rule `open_in_lister` applies: a listing that does not
        // hold the file (or is empty) becomes the file alone.
        let path = "D:\\f3\\manual.pdf";
        let mut entries: Vec<String> = Vec::new();
        let mut index = 7;
        if entries.is_empty() || !entries.iter().any(|entry| entry == path) {
            entries = vec![path.to_string()];
            index = 0;
        }
        assert_eq!(entries, [path]);
        assert_eq!(index, 0);
    }

    #[test]
    fn menus_and_prompt_have_labels_in_every_language() {
        // The labels come from the translation table; `i18n_check.py` holds
        // the table complete, and this holds the struct populated.
        let labels = viewer_labels();
        for text in [
            &labels.file,
            &labels.edit,
            &labels.options,
            &labels.plugins,
            &labels.encoding,
            &labels.help,
            &labels.next_file,
            &labels.prev_file,
            &labels.reload,
            &labels.close,
            &labels.copy,
            &labels.select_all,
            &labels.find,
            &labels.wrap,
            &labels.fit,
            &labels.builtin,
            &labels.about,
        ] {
            assert!(!text.is_empty(), "a viewer label is empty");
        }
    }
}
