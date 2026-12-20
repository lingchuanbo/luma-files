//! The viewer side of the plugin system (design §3.3, §9).
//!
//! A viewer plugin is asked to show a file. A Total Commander WLX draws into a
//! window of its own; the host does not hand it a parent handle (design §9.1):
//! the bridge process owns a top-level viewer window and the plugin's window is
//! a child of that. So what the host passes is [`ViewOptions`] — the SDK's
//! `lcp_*` show flags — and the bridge answers where its window is.

/// `#define lcp_wraptext 1` — text: word wrap is on.
pub const LCP_WRAP_TEXT: i32 = 1;
/// `#define lcp_fittowindow 2` — images: fit image to window.
pub const LCP_FIT_TO_WINDOW: i32 = 2;
/// `#define lcp_ansi 4` — ANSI charset.
pub const LCP_ANSI: i32 = 4;
/// `#define lcp_ascii 8` — ASCII (DOS) charset.
pub const LCP_ASCII: i32 = 8;
/// `#define lcp_variable 12` — variable-width charset.
pub const LCP_VARIABLE: i32 = 12;
/// `#define lcp_forceshow 16` — the user chose "Image/Multimedia" explicitly.
pub const LCP_FORCE_SHOW: i32 = 16;
/// `#define lcp_fitlargeronly 32` — fit only images larger than the window.
pub const LCP_FIT_LARGER_ONLY: i32 = 32;
/// `#define lcp_center 64` — centre the image in the window.
pub const LCP_CENTER: i32 = 64;
/// `#define lcp_darkmode 128` — the host uses its dark theme.
pub const LCP_DARK_MODE: i32 = 128;
/// `#define lcp_darkmodenative 256` — Windows 10/11 native dark mode.
pub const LCP_DARK_MODE_NATIVE: i32 = 256;

/// How a viewer is asked to show the file: the SDK's `lcp_*` flags as named
/// switches (design §3.3 `ViewOptions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewOptions {
    /// Text: wrap long lines (`lcp_wraptext`).
    pub wrap: bool,
    /// Images: fit the image to the window (`lcp_fittowindow`).
    pub fit: bool,
    /// Images: fit only when larger than the window (`lcp_fitlargeronly`).
    pub fit_larger_only: bool,
    /// Images: centre the image (`lcp_center`).
    pub center: bool,
    /// The host is in its dark theme (`lcp_darkmode`).
    pub dark: bool,
    /// The system supports native dark mode (`lcp_darkmodenative`).
    pub dark_mode_native: bool,
    /// The user explicitly asked for a plugin or multimedia view
    /// (`lcp_forceshow`).
    pub force_show: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            wrap: true,
            fit: true,
            fit_larger_only: true,
            center: true,
            dark: false,
            dark_mode_native: false,
            force_show: false,
        }
    }
}

impl ViewOptions {
    /// The `ShowFlags` number the SDK's viewer calls take.
    pub fn show_flags(&self) -> i32 {
        let mut flags = 0;
        if self.wrap {
            flags |= LCP_WRAP_TEXT;
        }
        if self.fit {
            flags |= LCP_FIT_TO_WINDOW;
        }
        if self.fit_larger_only {
            flags |= LCP_FIT_LARGER_ONLY;
        }
        if self.center {
            flags |= LCP_CENTER;
        }
        if self.dark {
            flags |= LCP_DARK_MODE;
        }
        if self.dark_mode_native {
            flags |= LCP_DARK_MODE_NATIVE;
        }
        if self.force_show {
            flags |= LCP_FORCE_SHOW;
        }
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_flags_spell_the_chosen_switches() {
        // wrap | fittowindow | fitlargeronly | center
        assert_eq!(ViewOptions::default().show_flags(), 1 | 2 | 32 | 64);
        let dark = ViewOptions {
            dark: true,
            dark_mode_native: true,
            ..ViewOptions::default()
        };
        assert_eq!(dark.show_flags(), 1 | 2 | 32 | 64 | 128 | 256);
        let bare = ViewOptions {
            wrap: false,
            fit: false,
            fit_larger_only: false,
            center: false,
            dark: false,
            dark_mode_native: false,
            force_show: true,
        };
        assert_eq!(bare.show_flags(), LCP_FORCE_SHOW);
    }
}
