//! Where a viewer plugin shown in the preview panel is placed.
//!
//! GPUI draws the app in a DirectComposition surface of its own, so a window
//! another process made cannot be a child of it and show through (Spike S1,
//! `docs/plugin-compat.md`). It can still be a borderless top-level popup
//! owned by the main window: Windows draws an owned window above its owner,
//! and the popup receives its own input. This module keeps that popup on the
//! rectangle the preview panel reports for its content area.
//!
//! Everything Win32 lives in `platform`, which is the one module in this crate
//! allowed `unsafe` for this feature; it is plain `SetWindowPos` on a window
//! handle the plugin's bridge created and reported.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The preview panel's content area, in window coordinates: the same units
/// GPUI's `canvas` reports for its bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SlotBounds {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl SlotBounds {
    pub(crate) fn from_gpui(bounds: gpui::Bounds<gpui::Pixels>) -> Self {
        Self {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        }
    }
}

/// The bounds the preview panel last painted, shared between the UI (which
/// writes them on every paint) and the slot thread (which reads them to place
/// the popup).
#[derive(Clone, Default)]
pub(crate) struct BoundsSink(Arc<Mutex<Option<SlotBounds>>>);

impl BoundsSink {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set(&self, bounds: SlotBounds) {
        *lock(&self.0) = Some(bounds);
    }

    pub(crate) fn get(&self) -> Option<SlotBounds> {
        *lock(&self.0)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The screen rectangle for a preview content area, in the popup's pixels:
/// `owner` is the main window's handle and `scale` the window's scale factor.
pub(crate) fn screen_rect(
    owner: isize,
    bounds: SlotBounds,
    scale: f32,
) -> Option<(i32, i32, i32, i32)> {
    platform::screen_rect(owner, bounds, scale)
}

/// Puts `popup` at `(x, y, width, height)` in screen pixels, without
/// activating it or waiting on the bridge's thread when it is busy.
pub(crate) fn place(popup: isize, rect: (i32, i32, i32, i32)) {
    platform::place(popup, rect);
}

/// Whether `popup` is still a window (the plugin may have closed it, or its
/// bridge may have ended).
pub(crate) fn exists(popup: isize) -> bool {
    platform::exists(popup)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use super::SlotBounds;
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };

    fn hwnd(value: isize) -> HWND {
        HWND(value as *mut core::ffi::c_void)
    }

    pub(super) fn screen_rect(
        owner: isize,
        bounds: SlotBounds,
        scale: f32,
    ) -> Option<(i32, i32, i32, i32)> {
        if owner == 0 || bounds.width < 1.0 || bounds.height < 1.0 {
            return None;
        }
        let mut origin = POINT::default();
        // SAFETY: `origin` is a live out pointer and `owner` is the app's own
        // window handle, read-only here.
        if !unsafe { ClientToScreen(hwnd(owner), &mut origin) }.as_bool() {
            return None;
        }
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let x = origin.x + (bounds.x * scale).round() as i32;
        let y = origin.y + (bounds.y * scale).round() as i32;
        let width = (bounds.width * scale).round().max(1.0) as i32;
        let height = (bounds.height * scale).round().max(1.0) as i32;
        Some((x, y, width, height))
    }

    pub(super) fn place(popup: isize, (x, y, width, height): (i32, i32, i32, i32)) {
        if popup == 0 {
            return;
        }
        // SAFETY: the popup handle came from the bridge's `ListLoadW` window;
        // `SWP_ASYNCWINDOWPOS` posts the move when the window belongs to
        // another thread, so a busy plugin thread cannot stall the caller.
        let _ = unsafe {
            SetWindowPos(
                hwnd(popup),
                None,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )
        };
    }

    pub(super) fn exists(popup: isize) -> bool {
        if popup == 0 {
            return false;
        }
        // SAFETY: a read-only query on the handle the bridge reported.
        unsafe { IsWindow(Some(hwnd(popup))) }.as_bool()
    }
}

#[cfg(not(windows))]
mod platform {
    use super::SlotBounds;

    pub(super) fn screen_rect(
        _owner: isize,
        _bounds: SlotBounds,
        _scale: f32,
    ) -> Option<(i32, i32, i32, i32)> {
        None
    }

    pub(super) fn place(_popup: isize, _rect: (i32, i32, i32, i32)) {}

    pub(super) fn exists(_popup: isize) -> bool {
        false
    }
}
