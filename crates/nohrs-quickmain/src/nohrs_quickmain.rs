//! QuickMain: the category menu a global hotkey summons.
//!
//! The menu is a tree of categories and commands the user writes in
//! `quickmain.toml`; choosing a command runs it against what the file manager
//! has selected (docs/QuickMain-设计文档.md). This crate is the menu's own half
//! of the feature — its model, its file, its variable and placeholder expansion,
//! its runner and its window. It knows nothing about the explorer: what is
//! selected arrives through [`set_context_source`], which the binary installs,
//! the same shape the launcher uses for its quick-launch hooks.
//!
//! The milestone this implements is M1 of §14: a fixed menu file, the global
//! hotkey, the pop-up and the command runner. The editor UI (M2) and the
//! remaining placeholder edge cases of M3 are not here yet.

pub mod config;
pub mod editor;
pub mod hotkey;
pub mod menu;
pub mod placeholders;
pub mod runner;
pub mod variables;
pub mod view;
pub mod window;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AsyncApp, Global};

use crate::config::QuickMainConfig;
use crate::placeholders::SelectionContext;
use crate::view::Notice;

pub use view::QuickMainView;

/// Where the menu asks what the file manager has selected.
///
/// A function pointer rather than a trait object: the binary installs it once,
/// it never changes, and it must be callable from any window's update.
#[derive(Clone, Copy)]
pub struct ContextSource {
    /// The current selection, or `None` when no explorer window can answer.
    pub snapshot: fn(&App) -> Option<SelectionContext>,
}

/// The source, once the binary has installed it.
#[derive(Clone, Copy)]
struct InstalledSource(Option<ContextSource>);

impl Global for InstalledSource {}

/// Installs what the menu reads the selection from.
pub fn set_context_source(cx: &mut App, source: ContextSource) {
    cx.set_global(InstalledSource(Some(source)));
}

/// The selection the menu acts on.
///
/// Nothing selected and no answer from the explorer are the same thing to a
/// menu entry: `%D` still works, and everything else is greyed out (§8).
#[must_use]
pub fn current_selection(cx: &App) -> SelectionContext {
    cx.try_global::<InstalledSource>()
        .and_then(|installed| installed.0)
        .and_then(|source| (source.snapshot)(cx))
        .unwrap_or_default()
}

/// Where the menu file lives for this run.
#[derive(Clone)]
struct ConfigurationFile(PathBuf);

impl Global for ConfigurationFile {}

/// What the menu needs to be summoned from anywhere in the program.
#[derive(Clone)]
struct Installed {
    /// The chord, while it is registered.
    hotkey: Option<hotkey::HotkeyId>,
    /// The text that chord was registered from, to recognize a re-save of it.
    text: Option<String>,
}

impl Global for Installed {}

/// The channel a command reports a failure on after the menu has closed (§7 ⑨).
struct FailureReporter(async_channel::Sender<String>);

impl Global for FailureReporter {}

/// Where a background run sends its failure, when this process has a menu.
pub(crate) fn failure_reporter(cx: &App) -> Option<async_channel::Sender<String>> {
    cx.try_global::<FailureReporter>()
        .map(|reporter| reporter.0.clone())
}

/// Starts the listener that turns a reported failure into a panel.
///
/// The task belongs to the application, not to a window: the failure arrives
/// precisely when the menu window is already gone.
fn watch_failures(cx: &mut App) {
    let (sender, receiver) = async_channel::unbounded::<String>();
    cx.set_global(FailureReporter(sender));
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(text) = receiver.recv().await {
            let opened = cx.update(|cx| {
                if let Err(error) = window::open_message(cx, "QuickMain 命令执行失败", &text)
                {
                    tracing::error!("could not open the command failure panel: {error:#}");
                }
            });
            if opened.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Reads the menu file and registers its hotkey (§3.1, §6).
///
/// Never fatal: a chord the OS will not give up, or a menu file that could not
/// be read, leaves the program running — the menu is simply not summoned by the
/// chord until it is fixed.
pub fn start(cx: &mut App) {
    let file = nohrs_core::config::paths::quick_main_file();
    cx.set_global(ConfigurationFile(file.clone()));
    cx.set_global(Installed {
        hotkey: None,
        text: None,
    });
    watch_failures(cx);

    // A first run has no menu at all: writing the starter entries is what makes
    // the hotkey show something instead of an empty panel.
    match config::ensure_exists(&file) {
        Ok(true) => tracing::info!("wrote the starter quick menu to {}", file.display()),
        Ok(false) => {}
        Err(error) => tracing::warn!(
            "could not write the starter quick menu to {}: {error}",
            file.display()
        ),
    }

    let loaded = config::load(&file);
    report(&loaded.notices);
    if loaded.recovered {
        tracing::warn!(
            "the quick menu file {} was damaged and the menu started empty",
            file.display()
        );
    }
    install_hotkey(cx, &loaded.config.global_hotkey);
}

/// Registers `text` as the menu's chord, replacing whatever was registered.
///
/// This is what the editor (M2) calls after a change; M1 calls it once from
/// [`start`].
pub fn install_hotkey(cx: &mut App, text: &str) {
    if let Err(error) = try_install_hotkey(cx, text) {
        tracing::warn!(
            "could not register the quick menu chord {text:?}; the menu has no hotkey: {error}"
        );
    }
}

/// Registers `text`, reporting the reason when the system refuses it.
///
/// The new chord is registered **before** the previous one is given up, so a
/// chord the system will not grant leaves the working one in place; and a save
/// that only changed the capitals of the same chord registers nothing.
fn try_install_hotkey(cx: &mut App, text: &str) -> Result<(), String> {
    if cx.try_global::<Installed>().is_none() {
        cx.set_global(Installed {
            hotkey: None,
            text: None,
        });
    }
    let (previous, previous_text) = cx
        .try_global::<Installed>()
        .map(|installed| (installed.hotkey, installed.text.clone()))
        .unwrap_or((None, None));
    if previous_text
        .as_deref()
        .is_some_and(|registered| hotkey::same_chord(registered, text))
    {
        return Ok(());
    }
    hotkey::check(text)?;
    match hotkey::install(cx, text, toggle) {
        Ok(id) => {
            if let Some(previous) = previous
                && let Err(error) = hotkey::remove(cx, previous)
            {
                tracing::warn!("could not take back the previous quick menu chord: {error:#}");
            }
            let installed = cx.global_mut::<Installed>();
            installed.hotkey = Some(id);
            installed.text = Some(text.to_string());
            tracing::info!("quick menu listening on {text}");
            Ok(())
        }
        Err(error) => Err(format!("{error:#}")),
    }
}

/// Re-registers the chord for a configuration change (§3.1).
///
/// Does nothing until [`start`] has run: an editor opened on its own — a test, or
/// a future standalone settings window — must not grab a system-wide key.
pub(crate) fn refresh_hotkey(cx: &mut App, text: &str) -> Result<(), String> {
    if cx.try_global::<Installed>().is_none() {
        return Ok(());
    }
    try_install_hotkey(cx, text)
}

/// Opens the menu, or closes it when it is already open.
///
/// The file is read on every summon so a hand edit takes effect on the next
/// press of the hotkey, without a restart.
pub fn toggle(cx: &mut App) {
    let file = configuration_file(cx);
    let loaded = config::load(&file);
    report(&loaded.notices);
    let notice = loaded.notices.first().map(|notice| {
        if loaded.recovered {
            // A damaged file is the one thing the menu paints in red (§6.6).
            Notice::error(notice.clone())
        } else {
            Notice::warning(notice.clone())
        }
    });
    let config: Arc<QuickMainConfig> = Arc::new(loaded.config);
    if let Err(error) = window::toggle(cx, config, current_selection(cx), file, notice) {
        tracing::error!("could not open the quick menu: {error:#}");
    }
}

/// Logs every notice the file produced, once.
fn report(notices: &[String]) {
    for notice in notices {
        tracing::warn!("quick menu: {notice}");
    }
}

/// Where this run's menu file is: the one [`start`] chose, or the default path.
pub(crate) fn configuration_file(cx: &App) -> PathBuf {
    cx.try_global::<ConfigurationFile>()
        .map(|installed| installed.0.clone())
        .unwrap_or_else(nohrs_core::config::paths::quick_main_file)
}

/// Points the editor at `path` for a test, without starting the menu.
#[cfg(test)]
pub(crate) fn use_configuration_file_for_tests(cx: &mut App, path: PathBuf) {
    cx.set_global(ConfigurationFile(path));
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    /// An editor opened on its own — as the tests do — must not grab a
    /// system-wide key, so the refresh is a no-op until `start` has run.
    #[gpui::test]
    fn refreshing_the_hotkey_before_start_touches_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(refresh_hotkey(cx, "Alt+G").is_ok());
            assert!(
                cx.try_global::<Installed>().is_none(),
                "starting the menu is what installs the registry entry"
            );
        });
    }
}
