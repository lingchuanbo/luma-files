//! The settings page's way into QuickMain, whose editor lives in its own crate.
//!
//! `nohrs-pages` cannot depend on `nohrs-quickmain` — the binary wires the
//! pillars together, and QuickMain is one of them. So the one action the
//! settings page needs from it (opening the menu editor) is a function pointer
//! installed at startup, the same shape `nohrs-launcher` uses for its
//! quick-launch hooks.

use gpui::{App, Global};
use nohrs_core::t;

/// What the settings page asks QuickMain to do.
#[derive(Clone, Copy)]
pub struct QuickMainHooks {
    /// Opens the menu editor in its own window; the reason when it cannot.
    pub open_editor: fn(&mut App) -> Result<(), String>,
    /// Turns the feature on or off at runtime, from the Advanced switch.
    pub set_enabled: fn(&mut App, bool),
}

/// The hooks, once the binary has installed them.
struct Installed(Option<QuickMainHooks>);

impl Global for Installed {}

/// Installs the hooks. Called by the binary at startup.
pub fn set_hooks(cx: &mut App, hooks: QuickMainHooks) {
    cx.set_global(Installed(Some(hooks)));
}

/// The hooks, when the binary has installed them.
#[must_use]
pub fn hooks(cx: &App) -> Option<QuickMainHooks> {
    cx.try_global::<Installed>()
        .and_then(|installed| installed.0)
}

/// Opens the menu editor through the installed hook.
///
/// The error is what to show the user, so "this window has no hooks" is one of
/// its cases rather than a panic.
pub fn open_editor(cx: &mut App) -> Result<(), String> {
    match hooks(cx) {
        Some(hooks) => (hooks.open_editor)(cx),
        None => Err(t!("O editor do QuickMain não está disponível nesta janela").to_string()),
    }
}

/// Applies the Advanced switch's value, when the binary has installed the hooks.
///
/// Called on every configuration reload, so turning the switch in the settings
/// page releases (or re-takes) the menu's global chords immediately.
pub fn apply_enabled(cx: &mut App, enabled: bool) {
    if let Some(hooks) = hooks(cx) {
        (hooks.set_enabled)(cx, enabled);
    }
}
