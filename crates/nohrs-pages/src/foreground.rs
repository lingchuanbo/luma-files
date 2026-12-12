//! Bringing the window to the front when another program has the foreground.
//!
//! Windows only lets the foreground process hand the foreground over: a
//! background process' `SetForegroundWindow` just flashes its taskbar button.
//! Answering another program's dialog or revealing a file puts us in exactly
//! that position — the caller owns the foreground. A quick Alt keypress through
//! the input queue is what Windows counts as user input, which is the state
//! that lets the call below move the foreground; Explorer and the shell helpers
//! use the same trick. Without it the window comes up behind the dialog it was
//! asked about and the person sees nothing happen.

use gpui::Window;

/// Brings `window` to the front (and gives it focus), even when another
/// program's window currently has the foreground.
pub fn bring_to_front(window: &Window) {
    #[cfg(windows)]
    if let Some(hwnd) = crate::ipc::window_hwnd(window) {
        // Off this thread: a program whose dialog is still being created can
        // take the foreground back for a moment, and the retries that outlast
        // it must not hold up the frame being drawn.
        let spawned = std::thread::Builder::new()
            .name("luma-foreground".into())
            .spawn(move || platform::bring_to_front(hwnd));
        if let Err(error) = spawned {
            tracing::debug!("could not take the foreground: {error}");
        }
    }
}

/// Whether `window` is the window the system has in the foreground.
///
/// Asked of the OS rather than read back from the toolkit: a pop-up that the
/// toolkit still calls "active" can be behind, and a window that never received
/// the activation message can be in front — the menu's "press again: close or
/// bring forward" decision has to be right, or the chord stops dismissing it.
#[must_use]
pub fn is_foreground(window: &Window) -> bool {
    #[cfg(windows)]
    if let Some(hwnd) = crate::ipc::window_hwnd(window) {
        return platform::is_foreground(hwnd);
    }
    #[cfg(not(windows))]
    let _ = window;
    false
}

/// The executable name of the process whose window is in front, lowercase and
/// without its directory (`photoshop.exe`).
///
/// The QuickMain chords use it to stay quiet over the programs the user listed:
/// a global chord is delivered no matter who is in front, so the answer has to
/// come from the OS rather than from this program's own windows.
#[must_use]
pub fn foreground_program() -> Option<String> {
    #[cfg(windows)]
    {
        platform::foreground_program()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Dresses a window the compositor would otherwise frame for the system theme.
///
/// A pop-up that paints its own panel is, to the compositor, just a rectangle:
/// with the system in its light appearance, DWM gives that rectangle its light
/// frame — a 1px light line along the top edge of the window, which over a dark
/// menu reads as a white stripe. The frame is painted in `background` (the
/// panel's own colour, `0xRRGGBB`) so it disappears into the menu, and the
/// window is asked for the dark frame. Windows versions that do not know an
/// attribute ignore that call.
pub fn dress_window_frame(window: &Window, background: u32) {
    #[cfg(windows)]
    if let Some(hwnd) = crate::ipc::window_hwnd(window) {
        platform::dress_frame(hwnd, background);
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MENU, keybd_event,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, SetForegroundWindow, SwitchToThisWindow,
    };

    /// Whether `hwnd` is the foreground window right now.
    pub fn is_foreground(hwnd: i64) -> bool {
        let window = HWND(hwnd as *mut core::ffi::c_void);
        unsafe { GetForegroundWindow() == window }
    }

    /// Removes the compositor's light frame from `hwnd` and asks it for the dark
    /// one, so no light pixels are left for it to paint around the window.
    pub fn dress_frame(hwnd: i64, background: u32) {
        use windows::Win32::Graphics::Dwm::{
            DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
        };

        let window = HWND(hwnd as *mut core::ffi::c_void);
        // The compositor's border is painted in this colour; matching the panel
        // makes it disappear into the menu even where DWMWA_COLOR_NONE is
        // refused. COLORREF is 0x00BBGGRR.
        let red = background & 0xFF;
        let green = (background >> 8) & 0xFF;
        let blue = (background >> 16) & 0xFF;
        let border: u32 = red | (green << 8) | (blue << 16);
        let dark: u32 = 1;
        let round = DWMWCP_ROUND;
        // Each attribute is logged when it fails: whether the compositor accepts
        // them decides what a pop-up can look like, and a silent refusal is
        // invisible from the outside.
        let set = |attribute, value: *const core::ffi::c_void, size: u32| unsafe {
            if let Err(error) = DwmSetWindowAttribute(window, attribute, value, size) {
                tracing::warn!("the compositor refused a window attribute: {error}");
            }
        };
        set(
            DWMWA_BORDER_COLOR,
            std::ptr::from_ref(&border).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        set(
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        // The corners are the compositor's to round when it will: the window
        // itself is a rectangle, and a rectangle it would otherwise stay.
        set(
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&round).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }

    pub fn bring_to_front(hwnd: i64) {
        let window = HWND(hwnd as *mut core::ffi::c_void);
        unsafe {
            for _ in 0..8 {
                if GetForegroundWindow() == window {
                    // A dialog that was still opening may take it back once
                    // more; only a short hold counts as done.
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    if GetForegroundWindow() == window {
                        tracing::debug!("the window took the foreground");
                        return;
                    }
                }
                // Counts as user input, which is what lets the next call move
                // the foreground; a quick Alt has no effect of its own.
                keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
                keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
                let moved = SetForegroundWindow(window).as_bool();
                if !moved {
                    // The older switch request still works where the rules
                    // refuse the plain call.
                    SwitchToThisWindow(window, true);
                }
                if let Err(error) = BringWindowToTop(window) {
                    tracing::debug!("the window would not come to the top: {error}");
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            tracing::debug!("the foreground would not stay with the window");
        }
    }

    /// The executable name of the process in front, lowercase and without its
    /// directory: what the blocked-programs list compares against.
    pub fn foreground_program() -> Option<String> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

        let window = unsafe { GetForegroundWindow() };
        if window.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        if pid == 0 {
            return None;
        }
        // The foreground program is not ours to inspect any further than its
        // path; a process that cannot be opened (a protected one) simply has no
        // name to compare.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let queried = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        };
        unsafe { CloseHandle(process) }.ok();
        queried.ok()?;
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        std::path::Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    }
}
