//! The taskbar button's progress bar while a copy, move or delete runs.
//!
//! Windows draws it behind the taskbar through `ITaskbarList3`; a run with no
//! known total (a folder being counted) shows the indeterminate state. The
//! object is created on the window's thread the first time it is needed and
//! kept for the process, as the shell expects it to be used from that one
//! apartment.

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL,
    };
    use windows::core::GUID;

    // CLSID_TaskbarList, which the windows crate does not ship as a constant.
    const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56FDF344_FD6D_11D0_958A_006097C9A090);

    thread_local! {
        static LIST: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
        static SHOWING: RefCell<bool> = const { RefCell::new(false) };
    }

    #[allow(unsafe_code)]
    fn list() -> Option<ITaskbarList3> {
        LIST.with(|slot| {
            if slot.borrow().is_none() {
                // COM is started by the window; a failure here only means the
                // taskbar shows no progress bar, never that a copy stops.
                let created: windows::core::Result<ITaskbarList3> =
                    unsafe { CoCreateInstance(&CLSID_TASKBAR_LIST, None, CLSCTX_INPROC_SERVER) };
                if let Ok(list) = created {
                    unsafe {
                        let _ = list.HrInit();
                    }
                    *slot.borrow_mut() = Some(list);
                }
            }
            slot.borrow().clone()
        })
    }

    #[allow(unsafe_code)]
    pub(crate) fn show(hwnd: i64, done: u64, total: u64) {
        let Some(list) = list() else { return };
        let window = HWND(hwnd as *mut core::ffi::c_void);
        unsafe {
            if total == 0 {
                let _ = list.SetProgressState(window, TBPF_INDETERMINATE);
            } else {
                let _ = list.SetProgressState(window, TBPF_NORMAL);
                let _ = list.SetProgressValue(window, done.min(total), total);
            }
        }
        SHOWING.with(|showing| *showing.borrow_mut() = true);
    }

    #[allow(unsafe_code)]
    pub(crate) fn hide(hwnd: i64) {
        let Some(list) = list() else { return };
        if !SHOWING.with(|showing| std::mem::replace(&mut *showing.borrow_mut(), false)) {
            return;
        }
        unsafe {
            let _ = list.SetProgressState(HWND(hwnd as *mut core::ffi::c_void), TBPF_NOPROGRESS);
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::{hide, show};

/// Not a Windows window: nothing to draw.
#[cfg(not(windows))]
pub(crate) fn show(_hwnd: i64, _done: u64, _total: u64) {}

/// Not a Windows window: nothing to take down.
#[cfg(not(windows))]
pub(crate) fn hide(_hwnd: i64) {}

/// Follows the pane: shows the run in progress, takes the bar down when it ends.
pub(crate) fn follow(window: &gpui::Window, transfer: Option<(u64, u64)>) {
    let Some(hwnd) = crate::ipc::window_hwnd(window) else {
        return;
    };
    match transfer {
        Some((done, total)) => show(hwnd, done, total),
        None => hide(hwnd),
    }
}
