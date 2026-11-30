//! The OS-global chord that summons the menu (§3.1).
//!
//! The registration goes through the same process-wide registry the launcher
//! uses (`nohrs_launcher::hotkey`), which is §12's option B: one OS registration
//! per chord for the whole process, so a chord QuickLaunch already holds is
//! reported as a conflict instead of failing at the OS with a message nobody
//! can act on. QuickMain keeps no registry of its own — only the id it was
//! given, so that a configuration change can take the chord back.

use anyhow::Result;
use gpui::App;

pub use nohrs_launcher::hotkey::HotkeyId;

/// Registers `text` as a global chord, running `on_press` whenever it fires.
///
/// A chord another part of the program already registered — or one another
/// application owns — is an error and leaves nothing registered.
pub fn install(
    cx: &mut App,
    text: &str,
    on_press: impl Fn(&mut App) + 'static,
) -> Result<HotkeyId> {
    let chord = nohrs_launcher::hotkey::parse(text)?;
    nohrs_launcher::hotkey::register(cx, chord, on_press)
}

/// Takes back a chord registered with [`install`].
///
/// An id that is no longer registered is not an error: the caller is reacting to
/// a configuration change, and "it is gone" is the state it asked for.
pub fn remove(cx: &mut App, id: HotkeyId) -> Result<()> {
    nohrs_launcher::hotkey::unregister(cx, id)
}

/// Whether the chord is still registered.
#[must_use]
pub fn is_registered(cx: &App, id: HotkeyId) -> bool {
    nohrs_launcher::hotkey::is_registered(cx, id)
}

#[cfg(test)]
mod tests {
    /// The chord `quickmain.toml` ships with has to be one the registry accepts,
    /// or a fresh installation would start with no way to open the menu.
    #[test]
    fn the_default_chord_parses() {
        assert!(
            nohrs_launcher::hotkey::parse("Alt+G").is_ok(),
            "the default global hotkey should be one the registration takes"
        );
    }
}
