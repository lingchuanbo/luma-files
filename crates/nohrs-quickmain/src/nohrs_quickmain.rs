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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AsyncApp, Global};

use crate::config::{HotkeyScope, QuickMainConfig};
use crate::placeholders::SelectionContext;
use crate::variables::VariableContext;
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

/// How this crate asks about, and takes, the foreground, once the binary has
/// told it.
///
/// The retrying helper lives in `nohrs-pages` (it Alt-taps, then tries
/// `SetForegroundWindow`, `SwitchToThisWindow` and `BringWindowToTop` a few
/// times), which this crate may not depend on: the binary wires the pillars
/// together. Windows only hands the foreground to a process that asks at the
/// right moment, and a menu that never asked comes up behind whatever was in
/// front — invisible, while the window reports itself open.
#[derive(Clone, Copy)]
pub struct ForegroundHooks {
    /// Brings one of this process's windows to the front.
    pub bring_to_front: fn(&gpui::Window),
    /// Dresses that window so the compositor paints no light frame around it.
    /// The colour is the panel's own (0xRRGGBB), used for the frame it draws.
    pub dress_frame: fn(&gpui::Window, u32),
    /// The executable name (lowercase, no directory) of the process whose window
    /// is in front right now, for the blocked-programs list.
    pub foreground_program: fn() -> Option<String>,
}

/// The hooks, if they were installed. The binary installs them once, at start-up.
static FOREGROUND_HOOKS: std::sync::OnceLock<ForegroundHooks> = std::sync::OnceLock::new();

/// Installs the binary's way of asking about and taking the foreground.
///
/// A second call is ignored: the first installation is the one this process
/// lives with, the same rule as [`set_context_source`].
pub fn set_foreground_hook(hooks: ForegroundHooks) {
    let _ = FOREGROUND_HOOKS.set(hooks);
}

/// Takes the foreground for `window`, when the binary installed a way to.
pub(crate) fn take_foreground(window: &gpui::Window) {
    if let Some(hooks) = FOREGROUND_HOOKS.get() {
        (hooks.bring_to_front)(window);
    }
}

/// Dresses `window` for the compositor, when the binary installed a way.
///
/// `background` is the panel's own colour (`0xRRGGBB`): the compositor's frame
/// is painted in it, which is what makes the frame disappear into the menu.
pub(crate) fn dress_frame(window: &gpui::Window, background: u32) {
    if let Some(hooks) = FOREGROUND_HOOKS.get() {
        (hooks.dress_frame)(window, background);
    }
}

/// The executable name of the process whose window is in front, when the
/// binary installed a way to ask.
fn front_program() -> Option<String> {
    FOREGROUND_HOOKS
        .get()
        .and_then(|hooks| (hooks.foreground_program)())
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

/// One chord the process currently holds, and where it opens the menu.
struct Registration {
    /// The text it was registered from, to recognize a re-save of it.
    text: String,
    /// The category the chord opens at; empty for the menu's own root.
    trail: Vec<usize>,
    /// The OS handle, for taking the chord back.
    id: hotkey::HotkeyId,
}

/// The chords the process holds while the menu runs.
#[derive(Default)]
struct Installed {
    registrations: Vec<Registration>,
    /// Whether the feature is switched on: off means no chord is held and the
    /// menu cannot be summoned, while the editor keeps working.
    enabled: bool,
}

impl Global for Installed {}

/// The in-app keystroke interceptor a [`HotkeyScope::App`] menu listens with.
///
/// Kept in a global rather than next to `Installed` because dropping the
/// subscription is what takes the interceptor back, and a global lives as long
/// as the application does.
struct InAppHotkeys(Option<gpui::Subscription>);

impl Global for InAppHotkeys {}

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
pub fn start(cx: &mut App, enabled: bool) {
    let file = nohrs_core::config::paths::quick_main_file();
    cx.set_global(ConfigurationFile(file.clone()));
    cx.set_global(Installed {
        registrations: Vec::new(),
        enabled,
    });
    cx.set_global(InAppHotkeys(None));
    cx.set_global(CachedVariables(VariableContext::current()));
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

    let loaded = load_menu(cx, &file);
    report(&loaded.notices);
    if loaded.recovered {
        tracing::warn!(
            "the quick menu file {} was damaged and the menu started empty",
            file.display()
        );
    }
    let problems = sync_hotkeys(cx, &loaded.config);
    for problem in problems {
        tracing::warn!("quick menu hotkey: {problem}");
    }
}

/// The chords a menu asks for: the root's first, then the categories that name
/// their own, in tree order (§3.1).
///
/// One chord can only mean one thing, so the first spelling of it wins and every
/// later one is reported instead: the root chord beats a category's, and an
/// earlier category beats a later one with the same chord.
pub(crate) fn desired_hotkeys(
    config: &QuickMainConfig,
) -> (Vec<(String, Vec<usize>)>, Vec<String>) {
    let mut desired: Vec<(String, Vec<usize>)> = Vec::new();
    let mut problems = Vec::new();
    let mut chords: Vec<String> = Vec::new();

    let mut add = |text: &str, trail: Vec<usize>, problems: &mut Vec<String>| {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let key = text.to_ascii_lowercase();
        if chords.contains(&key) {
            problems.push(format!("热键 {text:?} 被重复使用,后一个已忽略"));
            return;
        }
        chords.push(key);
        desired.push((text.to_string(), trail));
    };

    add(&config.global_hotkey, Vec::new(), &mut problems);
    for (trail, text) in config.hotkey_bindings() {
        add(&text, trail, &mut problems);
    }
    (desired, problems)
}

/// Brings the registered chords in line with `config` (§3.1).
///
/// Chords that are no longer wanted are taken back; the ones that are stay
/// registered, so a re-save does not churn them; new ones are registered and a
/// refusal is reported rather than hidden. Does nothing until [`start`] has run,
/// so an editor opened on its own never grabs a system-wide key.
pub(crate) fn sync_hotkeys(cx: &mut App, config: &QuickMainConfig) -> Vec<String> {
    let Some(installed) = cx.try_global::<Installed>() else {
        return Vec::new();
    };
    if !installed.enabled {
        clear_hotkeys(cx);
        return Vec::new();
    }
    let (mut desired, mut problems) = desired_hotkeys(config);
    // The scope decides who listens: the OS holds the chord anywhere, or the
    // application intercepts the keystroke itself while one of its windows has
    // focus. Switching either way must leave the other listener with nothing.
    if config.hotkey_scope == HotkeyScope::App {
        // Releasing every held chord is the loop below with nothing to add.
        desired.clear();
        install_in_app_hotkeys(cx);
    } else {
        clear_in_app_hotkeys(cx);
    }
    let previous = std::mem::take(&mut cx.global_mut::<Installed>().registrations);
    let mut kept: Vec<Registration> = Vec::new();
    for registration in previous {
        let wanted = desired.iter().any(|(text, trail)| {
            registration.trail == *trail && hotkey::same_chord(&registration.text, text)
        });
        if wanted {
            kept.push(registration);
        } else if let Err(error) = hotkey::remove(cx, registration.id) {
            tracing::warn!("could not take back a quick menu chord: {error:#}");
        }
    }
    for (text, trail) in desired {
        let already = kept.iter().any(|registration| {
            registration.trail == trail && hotkey::same_chord(&registration.text, &text)
        });
        if already {
            continue;
        }
        let open_at = trail.clone();
        match hotkey::install(cx, &text, move |cx| {
            if blocked_by_foreground(cx) {
                return;
            }
            toggle_at(cx, open_at.clone());
        }) {
            Ok(id) => {
                kept.push(Registration {
                    text: text.clone(),
                    trail,
                    id,
                });
                tracing::info!("quick menu listening on {text}");
            }
            Err(error) => problems.push(format!("热键 {text} 注册失败: {error:#}")),
        }
    }
    cx.global_mut::<Installed>().registrations = kept;
    problems
}

/// Gives every held chord back, for a feature switch being turned off.
///
/// Both listeners are taken back: an in-app interceptor left behind would
/// swallow the chord even though the menu can no longer open.
fn clear_hotkeys(cx: &mut App) {
    clear_in_app_hotkeys(cx);
    let Some(installed) = cx.try_global::<Installed>() else {
        return;
    };
    let ids: Vec<hotkey::HotkeyId> = installed
        .registrations
        .iter()
        .map(|registration| registration.id)
        .collect();
    for id in ids {
        if let Err(error) = hotkey::remove(cx, id) {
            tracing::warn!("could not take back a quick menu chord: {error:#}");
        }
    }
    cx.global_mut::<Installed>().registrations.clear();
}

/// Installs the in-app keystroke interceptor [`HotkeyScope::App`] summons with.
///
/// `intercept_keystrokes` runs before action dispatch, so the chord cannot also
/// type into the focused field or trigger a menu command; the interceptor reads
/// the cached menu, so a re-save changes which chord toggles without
/// reinstalling it. Called on every sync, and does nothing when one is already
/// installed.
fn install_in_app_hotkeys(cx: &mut App) {
    if cx.try_global::<InAppHotkeys>().is_none() {
        cx.set_global(InAppHotkeys(None));
    }
    if cx
        .try_global::<InAppHotkeys>()
        .is_some_and(|hotkeys| hotkeys.0.is_some())
    {
        return;
    }
    let subscription = cx.intercept_keystrokes(move |event, _window, cx| {
        let Some(config) = cx
            .try_global::<MenuCache>()
            .and_then(|cache| cache.config.clone())
        else {
            return;
        };
        let Some(trail) = config::chord_trail(&config, &event.keystroke) else {
            return;
        };
        cx.stop_propagation();
        // The interceptor runs inside the focused window's key dispatch, where
        // reading that window again — `cursor_point` does — panics with
        // "attempted to read a window that is already on the stack". The menu
        // is opened once the dispatch is over instead.
        cx.defer(move |cx| toggle_at(cx, trail));
    });
    cx.global_mut::<InAppHotkeys>().0 = Some(subscription);
}

/// Takes the in-app interceptor back, if one is installed.
fn clear_in_app_hotkeys(cx: &mut App) {
    if cx
        .try_global::<InAppHotkeys>()
        .is_some_and(|hotkeys| hotkeys.0.is_some())
    {
        cx.global_mut::<InAppHotkeys>().0 = None;
    }
}

/// Whether the program in front is on the menu's blocked list (§3.1).
///
/// An OS-registered chord reaches the whole desktop, so a program that owns the
/// keyboard (a game, a full-screen player) can keep the menu quiet while it is
/// in front. The list is read from the cached menu — the same tree the
/// registration was made from — and only applies to the global scope: an in-app
/// chord already requires LumaFiles to be the front application.
fn blocked_by_foreground(cx: &App) -> bool {
    let Some(config) = cx
        .try_global::<MenuCache>()
        .and_then(|cache| cache.config.clone())
    else {
        return false;
    };
    if config.blocked_programs.is_empty() {
        return false;
    }
    let Some(program) = front_program() else {
        return false;
    };
    config::program_is_blocked(&config.blocked_programs, &program)
}

/// Turns the feature on or off at runtime, from the settings switch.
///
/// Off releases every global chord, so the keys go back to whatever else wanted
/// them, and the menu stops being summonable; on re-reads the menu file and
/// registers the chords it names. The editor is unaffected either way.
pub fn set_enabled(cx: &mut App, enabled: bool) {
    if cx.try_global::<Installed>().is_none() {
        return;
    }
    cx.global_mut::<Installed>().enabled = enabled;
    if !enabled {
        clear_hotkeys(cx);
        tracing::info!("quick menu switched off");
        return;
    }
    let file = configuration_file(cx);
    let loaded = load_menu(cx, &file);
    for problem in sync_hotkeys(cx, &loaded.config) {
        tracing::warn!("quick menu hotkey: {problem}");
    }
    tracing::info!("quick menu switched on");
}

/// Opens the menu at its root, or closes it when it is already open.
pub fn toggle(cx: &mut App) {
    toggle_at(cx, Vec::new());
}

/// Opens the menu at `trail`, or closes it when it is already open.
///
/// A chord that belongs to a category passes that category's trail, which is how
/// a second group (`Alt+H`) opens its own level instead of the root.
///
/// The file is re-read only when its size or modification time changed since the
/// last read, so pressing the hotkey twice does no disk work the second time
/// while a hand edit still takes effect on the next press.
pub fn toggle_at(cx: &mut App, trail: Vec<usize>) {
    if !cx
        .try_global::<Installed>()
        .is_some_and(|installed| installed.enabled)
    {
        return;
    }
    // The one line that says the chord reached the menu at all: without it, a
    // "the hotkey did nothing" report cannot be told apart from a menu that
    // opened and closed again. `info` rather than `debug` on purpose — the file
    // sink records `info` by default, which is the only log a user has.
    tracing::debug!(?trail, "quick menu summoned");
    let file = configuration_file(cx);
    let loaded = load_menu(cx, &file);
    report(&loaded.notices);
    let notice = loaded.notices.first().map(|notice| {
        if loaded.recovered {
            // A damaged file is the one thing the menu paints in red (§6.6).
            Notice::error(notice.clone())
        } else {
            Notice::warning(notice.clone())
        }
    });
    if let Err(error) = window::toggle(
        cx,
        loaded.config,
        current_selection(cx),
        file,
        trail,
        notice,
    ) {
        tracing::error!("could not open the quick menu: {error:#}");
    }
}

/// A menu as read from disk, with what the reader had to report about it.
#[derive(Clone)]
pub(crate) struct LoadedMenu {
    /// The parsed menu, shared so a cached read is a pointer copy.
    pub config: Arc<QuickMainConfig>,
    /// Anything wrong the file reports.
    pub notices: Vec<String>,
    /// Whether the file was damaged and moved aside.
    pub recovered: bool,
}

/// A file's identifying stamp: length and modification time.
type FileStamp = (u64, Option<std::time::SystemTime>);

/// The last menu read, keyed by its file's size and modification time.
#[derive(Default)]
struct MenuCache {
    path: Option<PathBuf>,
    stamp: Option<FileStamp>,
    config: Option<Arc<QuickMainConfig>>,
    notices: Vec<String>,
    recovered: bool,
}

impl Global for MenuCache {}

/// The identifying stamp of `path`: its length and modification time.
///
/// `None` when it cannot be stat-ed (missing, unreadable), which never matches a
/// cached stamp and so always falls through to a read.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

/// Reads the menu at `path`, reusing the last read when the file has not moved.
///
/// This is the settings/reload path's only way to the file: the parse and the
/// file read happen at most once per edit, and every caller gets the same shared
/// tree afterwards.
pub(crate) fn load_menu(cx: &mut App, path: &Path) -> LoadedMenu {
    let stamp = file_stamp(path);
    if let Some(cache) = cx.try_global::<MenuCache>()
        && cache.path.as_deref() == Some(path)
        && cache.stamp == stamp
        && let Some(config) = cache.config.clone()
    {
        return LoadedMenu {
            config,
            notices: cache.notices.clone(),
            recovered: cache.recovered,
        };
    }
    let loaded = config::load(path);
    let config = Arc::new(loaded.config);
    // Stamped after the read: a damaged file is renamed by `load`, so the stamp
    // taken before it would already be stale.
    cx.set_global(MenuCache {
        path: Some(path.to_path_buf()),
        stamp: file_stamp(path),
        config: Some(config.clone()),
        notices: loaded.notices.clone(),
        recovered: loaded.recovered,
    });
    LoadedMenu {
        config,
        notices: loaded.notices,
        recovered: loaded.recovered,
    }
}

/// Remembers the tree the editor just saved, so the next summon does no reading.
pub(crate) fn remember_menu(
    cx: &mut App,
    path: &Path,
    config: &QuickMainConfig,
    notices: Vec<String>,
) {
    cx.set_global(MenuCache {
        path: Some(path.to_path_buf()),
        stamp: file_stamp(path),
        config: Some(Arc::new(config.clone())),
        notices,
        recovered: false,
    });
}

/// The environment the menu expands paths against, resolved once per run.
///
/// [`VariableContext::current`] probes portable mode, which reads `config.toml`
/// twice; none of that can change while the program runs, so resolving it on
/// every summon would pay for the same answer again.
#[derive(Clone)]
struct CachedVariables(VariableContext);

impl Global for CachedVariables {}

/// The variable context the menu resolves against.
///
/// The start-up tasks' declarations are layered on top (shared with the quick
/// launch), so a menu entry can use `%PYTHON%` — or a bare `python` — even when
/// those tasks are switched off, have not run yet, or were written for exactly
/// this purpose.
pub(crate) fn variables(cx: &App) -> VariableContext {
    base_variables(cx).with_environment(nohrs_core::config::environment::startup().as_ref().clone())
}

/// The paths half of the variable context, from the cache when it has one.
fn base_variables(cx: &App) -> VariableContext {
    cx.try_global::<CachedVariables>()
        .map(|cached| cached.0.clone())
        .unwrap_or_else(VariableContext::current)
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
// Tests write fixture files; a panic is the failure a test wants, and the
// scratch directories are fixtures rather than UI-thread I/O.
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use std::path::PathBuf;

    use gpui::TestAppContext;

    use super::*;

    /// A directory under the workspace's own `target` folder.
    fn scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/quickmain-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the scratch directory should be made");
        directory
    }

    /// A menu read twice with nothing changed in between must not be parsed
    /// twice: the second call returns the very same tree.
    #[gpui::test]
    fn a_menu_is_parsed_once_until_the_file_changes(cx: &mut TestAppContext) {
        let directory = scratch("menu-cache");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, "version = 1\n").expect("the fixture should be written");

        let first = cx.update(|cx| load_menu(cx, &path));
        let second = cx.update(|cx| load_menu(cx, &path));
        assert!(
            Arc::ptr_eq(&first.config, &second.config),
            "the second summon should reuse the parsed tree"
        );

        // A different length changes the stamp, so the next read parses again.
        std::fs::write(
            &path,
            "version = 1\n\n[[category]]\ntype = \"category\"\nname = \"x\"\n",
        )
        .expect("the edited fixture should be written");
        let third = cx.update(|cx| load_menu(cx, &path));
        assert!(
            !Arc::ptr_eq(&first.config, &third.config),
            "an edited file is read again"
        );
        assert_eq!(third.config.menu.len(), 1);
    }

    /// The paths in the variable context cannot change while the program runs,
    /// so they are resolved once and reused.
    #[gpui::test]
    fn the_variable_paths_are_resolved_once(cx: &mut TestAppContext) {
        let resolved = VariableContext {
            program_dir: PathBuf::from("C:\\cached"),
            config_dir: PathBuf::from("C:\\config"),
            portable_root: None,
            environment: crate::variables::EnvironmentOverlay::default(),
        };
        cx.update(|cx| {
            cx.set_global(CachedVariables(resolved.clone()));
            assert_eq!(base_variables(cx), resolved);
        });
    }

    /// A switched-off feature holds no chords, and asks the OS for none.
    #[gpui::test]
    fn a_switched_off_menu_holds_no_chords(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Installed {
                registrations: Vec::new(),
                enabled: false,
            });
            let problems = sync_hotkeys(cx, &QuickMainConfig::default());
            assert!(problems.is_empty(), "{problems:?}");
            assert!(
                cx.global::<Installed>().registrations.is_empty(),
                "no chord should be registered while the switch is off"
            );
        });
    }

    /// An editor opened on its own — as the tests do — must not grab a
    /// system-wide key, so syncing is a no-op until `start` has run.
    #[gpui::test]
    fn syncing_hotkeys_before_start_touches_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(sync_hotkeys(cx, &QuickMainConfig::default()).is_empty());
            assert!(
                cx.try_global::<Installed>().is_none(),
                "starting the menu is what installs the registry entry"
            );
        });
    }

    #[test]
    fn the_desired_chords_are_the_root_first_then_each_category() {
        let config = config::parse(
            r#"
global_hotkey = "Alt+G"
[[category]]
type = "category"
name = "格式转换"
hotkey = "Alt+H"
[[category]]
type = "category"
name = "无热键"
[[category]]
type = "category"
name = "图片处理"
hotkey = "Alt+I"
"#,
        )
        .expect("the menu parses");
        let (desired, problems) = desired_hotkeys(&config);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            desired,
            vec![
                ("Alt+G".to_string(), Vec::new()),
                ("Alt+H".to_string(), vec![0]),
                ("Alt+I".to_string(), vec![2]),
            ]
        );
    }

    #[test]
    fn a_repeated_chord_is_reported_and_kept_once() {
        let config = config::parse(
            r#"
global_hotkey = "Alt+G"
[[category]]
type = "category"
name = "a"
hotkey = "alt+g"
"#,
        )
        .expect("the menu parses");
        let (desired, problems) = desired_hotkeys(&config);
        assert_eq!(desired.len(), 1, "the root chord wins");
        assert_eq!(desired[0].1, Vec::<usize>::new());
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    /// A started menu, as [`start`] installs it, without reading a file.
    fn started(cx: &mut gpui::App, enabled: bool) {
        cx.set_global(Installed {
            registrations: Vec::new(),
            enabled,
        });
        cx.set_global(InAppHotkeys(None));
    }

    /// A chord no other test or application is likely to hold.
    fn spare_chord() -> String {
        "Ctrl+Alt+Shift+F24".to_string()
    }

    #[gpui::test]
    fn the_app_scope_intercepts_keys_and_takes_no_os_chord(cx: &mut TestAppContext) {
        cx.update(|cx| {
            started(cx, true);
            let config = QuickMainConfig {
                hotkey_scope: HotkeyScope::App,
                ..QuickMainConfig::default()
            };
            let problems = sync_hotkeys(cx, &config);
            assert!(problems.is_empty(), "{problems:?}");
            assert!(
                cx.global::<Installed>().registrations.is_empty(),
                "the app scope must not ask the OS for the chord"
            );
            assert!(
                cx.try_global::<InAppHotkeys>()
                    .is_some_and(|hotkeys| hotkeys.0.is_some()),
                "the interceptor is what summons the menu instead"
            );
        });
    }

    #[gpui::test]
    fn the_global_scope_registers_and_a_scope_switch_releases(cx: &mut TestAppContext) {
        cx.update(|cx| {
            started(cx, true);
            let global = QuickMainConfig {
                global_hotkey: spare_chord(),
                hotkey_scope: HotkeyScope::Global,
                ..QuickMainConfig::default()
            };
            let problems = sync_hotkeys(cx, &global);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                cx.global::<Installed>().registrations.len(),
                1,
                "the global scope registers the chord with the OS"
            );
            assert!(
                cx.try_global::<InAppHotkeys>()
                    .is_none_or(|hotkeys| hotkeys.0.is_none()),
                "no interceptor is installed for the global scope"
            );

            // Syncing the same menu again must not churn the registration.
            let id = cx.global::<Installed>().registrations[0].id;
            assert!(sync_hotkeys(cx, &global).is_empty());
            assert_eq!(cx.global::<Installed>().registrations[0].id, id);

            // Switching to the app scope gives the chord back to the OS and
            // installs the interceptor instead.
            let app = QuickMainConfig {
                hotkey_scope: HotkeyScope::App,
                ..global.clone()
            };
            assert!(sync_hotkeys(cx, &app).is_empty());
            assert!(
                cx.global::<Installed>().registrations.is_empty(),
                "the OS chord is released when the scope becomes app-only"
            );
            assert!(
                cx.try_global::<InAppHotkeys>()
                    .is_some_and(|hotkeys| hotkeys.0.is_some()),
                "the interceptor replaces the OS registration"
            );

            // And switching back registers again.
            assert!(sync_hotkeys(cx, &global).is_empty());
            assert_eq!(
                cx.global::<Installed>().registrations.len(),
                1,
                "the global scope comes back"
            );
            assert!(
                cx.try_global::<InAppHotkeys>()
                    .is_none_or(|hotkeys| hotkeys.0.is_none()),
                "the interceptor is dropped again"
            );
        });
    }
}
