//! Window stacking for the windows that can stay above other programs: the
//! quick-launch panel and the standalone search window.

use gpui::Window;

/// Puts `window` above (or back among) ordinary windows.
///
/// Test windows are not backed by a native handle, so the call does nothing
/// there: nothing in a test can observe the stacking order anyway.
#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
pub(crate) fn set_topmost(window: &Window, topmost: bool) {
    use nohrs_core::telemetry::LogErr as _;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    let Some(hwnd) = crate::ipc::window_hwnd(window) else {
        return;
    };
    let after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // SAFETY: the handle comes from the live window and no buffer is involved.
    unsafe {
        SetWindowPos(
            HWND(hwnd as *mut core::ffi::c_void),
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    }
    .log_err();
}

#[cfg(any(not(windows), test))]
pub(crate) fn set_topmost(_window: &Window, _topmost: bool) {}
