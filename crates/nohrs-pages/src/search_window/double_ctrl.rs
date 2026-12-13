//! Opening the search window with two presses of Ctrl, whatever program has
//! the focus.
//!
//! A low-level keyboard hook is the only way to see a key press while another
//! program has the focus. It needs a thread with a message loop of its own,
//! which is started the first time the feature is switched on and kept for the
//! rest of the run: switched off, the hook lets every key pass and watches
//! again when the feature comes back. What the hook sees it hands over a
//! channel; the window itself is opened on the UI thread.

use std::time::Duration;

use gpui::App;

/// The feature is Windows's alone: nowhere else is there a hook to install.
#[cfg(not(windows))]
pub(super) fn configure(_enabled: bool, _interval: Duration, _cx: &mut App) {}

#[cfg(not(windows))]
pub(super) fn install() {}

/// Switches the two presses of Ctrl on and off, and says how long the pause
/// between them may be. On for the first time, it starts the thread the hook
/// needs; that one stays for the rest of the run. Nothing happens until the
/// program has asked for it with [`install`].
#[cfg(windows)]
pub(super) fn configure(enabled: bool, interval: Duration, cx: &mut App) {
    platform::watch(enabled, interval, cx);
}

/// Lets two presses of Ctrl be watched. Only the program asks for it, when it
/// starts: a test must never watch every key of the computer.
#[cfg(windows)]
pub(super) fn install() {
    // Asked for once at most; a second ask changes nothing.
    if platform::INSTALLED.set(()).is_err() {
        tracing::debug!("two presses of Ctrl were already let in");
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    //! The hook's thread and what it reads of each key press. `unsafe` is
    //! confined here: none of this has a safe binding.

    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use gpui::App;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_CAPITAL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_RCONTROL,
        VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowRect, IsZoomed, KBDLLHOOKSTRUCT,
        LLKHF_INJECTED, MSG, SetWindowsHookExW, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    /// Whether the hook is to read the keys it sees. It is installed once and
    /// for all: this is what switches it.
    pub(super) static WATCHING: AtomicBool = AtomicBool::new(false);
    /// The longest pause between the two presses, in milliseconds.
    pub(super) static INTERVAL: AtomicU64 = AtomicU64::new(300);
    /// When Ctrl last went down, which is what a second press is measured
    /// from; `None` when the next press is a first one.
    pub(super) static LAST_PRESS: Mutex<Option<Instant>> = Mutex::new(None);
    /// Whether Ctrl is down, so that its auto-repeats are not taken for presses.
    pub(super) static CTRL_DOWN: AtomicBool = AtomicBool::new(false);
    /// Whether the program asked for the feature at all (see
    /// [`super::install`]).
    pub(super) static INSTALLED: OnceLock<()> = OnceLock::new();
    /// Whether the thread the hook needs was ever asked for.
    static STARTED: OnceLock<()> = OnceLock::new();
    /// Carries each pair of presses from the hook's thread to the UI thread.
    static PRESSED: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
        OnceLock::new();

    pub(super) fn watch(enabled: bool, interval: Duration, cx: &mut App) {
        if INSTALLED.get().is_none() {
            return;
        }
        let interval = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
        INTERVAL.store(interval, Ordering::Relaxed);
        if enabled && STARTED.set(()).is_ok() {
            let (sender, pressed) = async_channel::bounded(1);
            if PRESSED.set((sender, pressed.clone())).is_err() {
                return;
            }
            start_hook_thread();
            cx.spawn(async move |cx| {
                while pressed.recv().await.is_ok() {
                    match cx.update(crate::search_window::toggle) {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "two presses of Ctrl did not open the search window")
                        }
                        // The program is closing: nothing is left to open it for.
                        Err(error) => {
                            tracing::debug!("two presses of Ctrl went unheard: {error}");
                            return;
                        }
                    }
                }
            })
            .detach();
        }
        WATCHING.store(enabled, Ordering::Relaxed);
    }

    /// The thread that holds the hook. A hook of this kind is called through
    /// the message loop of the thread that installed it, so the loop is all
    /// the thread does, for as long as the program runs.
    fn start_hook_thread() {
        let started = std::thread::Builder::new()
            .name("search-window-double-ctrl".into())
            .spawn(|| {
                // SAFETY: the hook procedure is this program's own code, and a
                // hook for every thread is installed with the program's module.
                let hook = unsafe {
                    SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(on_key),
                        GetModuleHandleW(None)
                            .ok()
                            .map(|module| HINSTANCE(module.0)),
                        0,
                    )
                };
                let hook = match hook {
                    Ok(hook) => hook,
                    Err(error) => {
                        tracing::warn!("two presses of Ctrl will not be seen: {error}");
                        return;
                    }
                };
                let mut message = MSG::default();
                loop {
                    // `GetMessageW` answers -1 on an error, which `as_bool`
                    // would read as "a message came".
                    // SAFETY: `message` is a valid, writable `MSG`.
                    let read = unsafe { GetMessageW(&mut message, None, 0, 0) };
                    if read.0 <= 0 {
                        break;
                    }
                }
                // SAFETY: `hook` is the handle installed above and not yet removed.
                if let Err(error) =
                    unsafe { windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook) }
                {
                    tracing::debug!("the keyboard hook was not removed: {error}");
                }
            });
        if let Err(error) = started {
            tracing::warn!("two presses of Ctrl will not be seen: {error}");
        }
    }

    /// The hook: every key press of every program passes through here, on the
    /// hook's thread. It must answer at once, whatever it reads.
    unsafe extern "system" fn on_key(code: i32, message: WPARAM, details: LPARAM) -> LRESULT {
        // SAFETY: with a non-negative `code`, a keyboard hook is handed a
        // `KBDLLHOOKSTRUCT` to read, for as long as this call lasts.
        if code >= 0 && WATCHING.load(Ordering::Relaxed) {
            let pressed = unsafe { &*(details.0 as *const KBDLLHOOKSTRUCT) };
            // A key a program sent rather than a hand: a Ctrl sent to another
            // program is no press of Ctrl.
            let sent = pressed.flags.contains(LLKHF_INJECTED);
            let kind = u32::try_from(message.0).unwrap_or_default();
            let down = kind == WM_KEYDOWN || kind == WM_SYSKEYDOWN;
            let up = kind == WM_KEYUP || kind == WM_SYSKEYUP;
            if !sent && (down || up) {
                read(pressed.vkCode, down);
            }
        }
        // SAFETY: the call only hands what it was handed on to the next hook.
        unsafe { CallNextHookEx(None, code, message, details) }
    }

    /// What one key means for the two presses of Ctrl: a press of Ctrl starts
    /// or finishes a pair, any other key down ends a pair that was started.
    pub(super) fn read(key: u32, down: bool) {
        if key == u32::from(VK_LCONTROL.0) || key == u32::from(VK_RCONTROL.0) {
            if !down {
                CTRL_DOWN.store(false, Ordering::Relaxed);
                return;
            }
            // Ctrl held down repeats its own press: only the first is one.
            if CTRL_DOWN.swap(true, Ordering::Relaxed) {
                return;
            }
            let now = Instant::now();
            let mut last = locked(&LAST_PRESS);
            let within = Duration::from_millis(INTERVAL.load(Ordering::Relaxed));
            let paired = last.is_some_and(|last| now.saturating_duration_since(last) <= within);
            // Whether or not these were a pair, the next press is a first one.
            *last = (!paired).then_some(now);
            if paired {
                pressed_twice();
            }
        } else if down && !is_modifier(key) {
            *locked(&LAST_PRESS) = None;
        }
    }

    /// A key that only modifies others, which does not come between two
    /// presses of Ctrl.
    fn is_modifier(key: u32) -> bool {
        [
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_MENU, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN,
            VK_CAPITAL, VK_NUMLOCK,
        ]
        .iter()
        .any(|modifier| u32::from(modifier.0) == key)
    }

    /// Two presses of Ctrl: said to the UI thread, unless the program in front
    /// is a full-screen one, where a search window would be in the way.
    fn pressed_twice() {
        if full_screen() {
            return;
        }
        if let Some((sender, _)) = PRESSED.get() {
            // A pair already waiting to be answered is the same pair.
            if let Err(error) = sender.try_send(()) {
                tracing::debug!("two presses of Ctrl went unheard: {error}");
            }
        }
    }

    /// Whether the program in front covers a whole screen without being a
    /// maximized window: a game or a slide show. A maximized window is left
    /// out of it, as it also covers the whole screen when the taskbar hides.
    fn full_screen() -> bool {
        // SAFETY: three reads of the window in front and of its monitor, with
        // a `RECT` and a `MONITORINFO` of this call's own to write into.
        unsafe {
            let front = GetForegroundWindow();
            if front.is_invalid() || IsZoomed(front).as_bool() {
                return false;
            }
            let mut window = RECT::default();
            if GetWindowRect(front, &mut window).is_err() {
                return false;
            }
            let monitor = MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST);
            let mut screen = MONITORINFO {
                cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or_default(),
                ..MONITORINFO::default()
            };
            if !GetMonitorInfoW(monitor, &mut screen).as_bool() {
                return false;
            }
            let screen = screen.rcMonitor;
            window.left <= screen.left
                && window.top <= screen.top
                && window.right >= screen.right
                && window.bottom >= screen.bottom
        }
    }

    fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        // The hook's thread is the only one to hold it, and it cannot panic
        // while it does: the lock is never really poisoned.
        mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(all(test, windows))]
// The hook's reader is fed by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::platform::{INTERVAL, LAST_PRESS, read};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_LCONTROL;

    fn ctrl() -> u32 {
        u32::from(VK_LCONTROL.0)
    }

    fn release(key: u32) {
        read(key, false);
    }

    // One test: the reader's state is the hook's own, and tests run side by side.
    #[test]
    fn two_presses_of_ctrl_are_a_pair_unless_another_key_comes_between() {
        // However long the pause: what is read here is the order, not the clock.
        INTERVAL.store(u64::MAX, Ordering::Relaxed);
        let started = || *LAST_PRESS.lock().unwrap();
        *LAST_PRESS.lock().unwrap() = None;

        // A press starts a pair; pressed again once released, it closes it.
        read(ctrl(), true);
        release(ctrl());
        assert!(started().is_some(), "a first press starts a pair");
        read(ctrl(), true);
        release(ctrl());
        assert!(started().is_none(), "the second press closed the pair");

        // Any other key down in between ends the pair that was started.
        read(ctrl(), true);
        release(ctrl());
        read(u32::from(b'C'), true);
        assert!(started().is_none(), "the next press of Ctrl is a first one");

        // Ctrl held down repeats its own press: that is one press, not a pair.
        read(ctrl(), true);
        release(ctrl());
        read(ctrl(), true);
        release(ctrl());
        read(ctrl(), true);
        let first = started();
        read(ctrl(), true);
        read(ctrl(), true);
        assert_eq!(started(), first, "an auto-repeat is no second press");
        release(ctrl());
    }
}
