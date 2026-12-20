//! The viewer-plugin (WLX) side of the bridge: one Lister plugin loaded in
//! this process, drawing in a top-level window the bridge owns (design §9.1).
//!
//! The window and every plugin call about it live on one dedicated thread:
//! Total Commander plugins expect `ListLoadW`, `ListCloseWindow`, the search
//! and command calls, and their window messages all on the thread that made
//! the window. The bridge's call thread forwards commands to that thread and
//! waits for their answers, so a viewer that is busy never stops the bridge
//! from answering `Ping`, and ending the bridge ends the window with it.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use nohrs_tcbridge_proto::BridgeError;
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, FreeLibrary, GetLastError, HINSTANCE, HMODULE, HWND, LPARAM,
    LRESULT, RECT, WPARAM,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetWindowRect, IsWindow, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_SIZE, WNDCLASS_STYLES, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

use crate::wlx_sdk::{self, ListDefaultParamStruct};

/// Room for the detect string: the SDK says the maximum is "currently 2k".
const DETECT_BUFFER: usize = 2048;

/// How long the caller waits for the viewer thread to answer one command.
/// Loading a big file can take a while; the host allows more on its side.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// How long closing a window may take before the caller gives up on it.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the viewer thread waits for a command before pumping messages
/// again. Messages are pumped every pass, so this bounds command latency.
const IDLE_SLEEP: Duration = Duration::from_millis(5);

/// `HWND __stdcall ListLoadW(HWND ParentWin, WCHAR* FileToLoad, int ShowFlags)`
type ListLoadW = unsafe extern "system" fn(HWND, *mut u16, c_int) -> HWND;
/// `int __stdcall ListLoadNextW(HWND ParentWin, HWND ListWin, WCHAR* FileToLoad, int ShowFlags)`
type ListLoadNextW = unsafe extern "system" fn(HWND, HWND, *mut u16, c_int) -> c_int;
/// `void __stdcall ListCloseWindow(HWND ListWin)`
type ListCloseWindow = unsafe extern "system" fn(HWND);
/// `void __stdcall ListGetDetectString(char* DetectString, int maxlen)`
type GetDetectString = unsafe extern "system" fn(*mut c_char, c_int);
/// `void __stdcall ListSetDefaultParams(ListDefaultParamStruct* dps)`
type SetDefaultParams = unsafe extern "system" fn(*mut ListDefaultParamStruct);

/// The plugin window of the open viewer, as an integer (`0` while none is
/// open). The window procedure is a plain function without a `self`, so the
/// one window the bridge hosts is reached through here: it is how `WM_SIZE`
/// keeps the plugin's window filling the viewer and how the thread clears it
/// when the window goes.
static PLUGIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Signalled by the window procedure on `WM_CLOSE`: the viewer thread closes
/// the plugin's window the proper way (`ListCloseWindow`) and then its own.
static CLOSE_SIGNAL: Mutex<Option<Sender<()>>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A loaded module that lets go of itself.
struct Module(HMODULE);

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: the handle came from `LoadLibraryExW` and is released here, once.
        if let Err(error) = unsafe { FreeLibrary(self.0) } {
            eprintln!("luma-tcbridge: FreeLibrary failed: {error}");
        }
    }
}

/// The module's function `name`, or `None` when it does not have one.
///
/// # Safety
///
/// `T` has to be the signature the SDK gives that `name`.
unsafe fn export<T: Copy>(module: HMODULE, name: &[u8]) -> Option<T> {
    // SAFETY: the caller vouches for `T`; `name` is zero-ended.
    let pointer = unsafe { GetProcAddress(module, PCSTR(name.as_ptr())) }?;
    // SAFETY: still on the caller's word: a function pointer is a pointer on
    // the wire, and so is `T`.
    Some(unsafe { std::mem::transmute_copy(&pointer) })
}

/// `text` as a zero-ended UTF-16 string, for the W functions of the SDK.
fn wide_string(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A viewer plugin (WLX) loaded in this process: the functions this bridge
/// calls, found once when it is loaded. Used on the viewer thread only.
struct WlxPlugin {
    _module: Module,
    list_load_w: ListLoadW,
    #[allow(dead_code)]
    list_load_next_w: Option<ListLoadNextW>,
    list_close_window: Option<ListCloseWindow>,
    list_get_detect_string: Option<GetDetectString>,
    list_set_default_params: Option<SetDefaultParams>,
}

impl WlxPlugin {
    /// Loads the viewer plugin at `dll`. `ListLoadW` is what makes a file a
    /// viewer plugin; a file with only the ANSI `ListLoad` is named as such
    /// instead of being tried (only the Unicode functions are called, §5.7).
    fn load(dll: &str) -> Result<Self, BridgeError> {
        if !Path::new(dll).is_absolute() {
            return Err(BridgeError::BadRequest(format!(
                "{dll} is not a full path, and a plugin has to be loaded by its full path"
            )));
        }
        let path = wide_string(dll);
        // SAFETY: `path` is zero-ended and absolute, as checked above. The two
        // flags keep the working directory and `PATH` out of the search: a
        // plugin may bring helper DLLs beside it, and nothing else may slip in.
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR(path.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        }
        .map(Module)
        .map_err(|error| {
            BridgeError::Failed(format!("{dll} could not be loaded as a plugin: {error}"))
        })?;
        // SAFETY: each name is the SDK's own and zero-ended, and each type
        // above is the signature the SDK gives that name.
        let (
            list_load_w,
            list_load_ansi,
            list_load_next_w,
            list_close_window,
            get_detect,
            set_defaults,
        ) = unsafe {
            (
                export::<ListLoadW>(module.0, b"ListLoadW\0"),
                export::<ListLoadW>(module.0, b"ListLoad\0"),
                export::<ListLoadNextW>(module.0, b"ListLoadNextW\0"),
                export::<ListCloseWindow>(module.0, b"ListCloseWindow\0"),
                export::<GetDetectString>(module.0, b"ListGetDetectString\0"),
                export::<SetDefaultParams>(module.0, b"ListSetDefaultParams\0"),
            )
        };
        let Some(list_load_w) = list_load_w else {
            return Err(if list_load_ansi.is_some() {
                BridgeError::ViewerAnsiOnly
            } else {
                BridgeError::NotAViewerPlugin
            });
        };
        Ok(Self {
            _module: module,
            list_load_w,
            list_load_next_w,
            list_close_window,
            list_get_detect_string: get_detect,
            list_set_default_params: set_defaults,
        })
    }

    /// Tells the plugin, through `ListSetDefaultParams`, that its settings
    /// belong beside `ini_name`, and which interface version this is.
    fn set_default_params(&self, ini_name: &str) {
        let Some(set) = self.list_set_default_params else {
            return;
        };
        let (high, low) = wlx_sdk::INTERFACE_VERSION;
        let mut parameters = ListDefaultParamStruct::for_version(high, low, Path::new(ini_name));
        // SAFETY: `parameters` is a live struct of the layout the SDK declares
        // and stays in place for the whole call.
        unsafe { set(&mut parameters) };
    }

    /// The plugin's own detect string, when it exports one. An empty string
    /// means "every file".
    fn detect_string(&self) -> Option<String> {
        let get = self.list_get_detect_string?;
        let mut buffer = [0 as c_char; DETECT_BUFFER];
        // SAFETY: `buffer` is writable for the length the call is told about.
        unsafe { get(buffer.as_mut_ptr(), DETECT_BUFFER as c_int) };
        // SAFETY: the plugin was given the buffer's length; take the string
        // only up to its closing zero, and at most the whole buffer.
        let bytes = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_bytes();
        Some(String::from_utf8_lossy(bytes).trim().to_string())
    }
}

/// What one click of the viewer window's close button came to.
struct WindowState {
    /// The bridge-owned top-level window; the plugin's window is its child.
    framework: HWND,
    /// The window `ListLoadW` returned.
    plugin_window: HWND,
    title: String,
}

/// One command from the bridge's call thread to the viewer thread.
enum Command {
    Open {
        file: String,
        owner: Option<u64>,
        show_flags: i32,
        reply: Sender<Result<Opened, BridgeError>>,
    },
    Close {
        reply: Sender<Result<(), BridgeError>>,
    },
    Quit {
        reply: Sender<()>,
    },
}

/// The window the bridge opened for the plugin: its handle and title.
pub(crate) struct Opened {
    pub(crate) window: u64,
    pub(crate) title: String,
}

/// The viewer side of one bridge: the viewer thread, loaded plugin and window.
pub(crate) struct ViewerSession {
    commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl ViewerSession {
    /// Loads the viewer plugin at `dll` on a thread of its own, tells it where
    /// its settings are and asks for its detect string. The plugin's window is
    /// opened later, by [`Self::open`], on that same thread.
    pub(crate) fn start(dll: &str, ini_name: &str) -> Result<(Self, Option<String>), BridgeError> {
        let (commands, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let dll = dll.to_string();
        let ini_name = ini_name.to_string();
        let handle = thread::Builder::new()
            .name("wlx-viewer".into())
            .stack_size(8 << 20)
            .spawn(move || viewer_thread(dll, ini_name, ready_tx, command_rx))
            .map_err(|error| {
                BridgeError::Failed(format!("the viewer thread could not be started: {error}"))
            })?;
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(detect)) => Ok((
                Self {
                    commands,
                    thread: Some(handle),
                },
                detect,
            )),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            // The thread is still loading; it will end on its own when the
            // plugin returns, and there is nothing sensible to wait on.
            Err(_) => {
                drop(handle);
                Err(BridgeError::Failed(
                    "the viewer plugin did not load in time".into(),
                ))
            }
        }
    }

    /// Asks the viewer thread to open a window for `file` and have the plugin
    /// draw in it (`ListLoadW`).
    pub(crate) fn open(
        &mut self,
        file: &str,
        owner: Option<u64>,
        show_flags: i32,
    ) -> Result<Opened, BridgeError> {
        let (reply, answer) = mpsc::channel();
        self.commands
            .send(Command::Open {
                file: file.to_string(),
                owner,
                show_flags,
                reply,
            })
            .map_err(|_| BridgeError::Failed("the viewer thread is gone".into()))?;
        match answer.recv_timeout(OPEN_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(BridgeError::Failed(
                "the plugin did not open its window in time".into(),
            )),
        }
    }

    /// Closes the open window (`ListCloseWindow`), if there is one. A window
    /// the user already closed is not an error.
    pub(crate) fn close(&mut self) -> Result<(), BridgeError> {
        let (reply, answer) = mpsc::channel();
        self.commands
            .send(Command::Close { reply })
            .map_err(|_| BridgeError::Failed("the viewer thread is gone".into()))?;
        match answer.recv_timeout(CLOSE_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(BridgeError::Failed(
                "the plugin did not close its window in time".into(),
            )),
        }
    }
}

impl Drop for ViewerSession {
    fn drop(&mut self) {
        if let Some(handle) = self.thread.take() {
            let (reply, answer) = mpsc::channel();
            if self.commands.send(Command::Quit { reply }).is_ok() {
                // A plugin that hangs while closing must not hold up the
                // bridge's exit: the process is ending anyway, and its thread
                // goes with it. Only wait a moment for a clean close.
                let _ = answer.recv_timeout(Duration::from_secs(2));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

/// The viewer thread: loads the plugin, then serves commands while pumping
/// the window messages of the window it created.
fn viewer_thread(
    dll: String,
    ini_name: String,
    ready: Sender<Result<Option<String>, BridgeError>>,
    commands: Receiver<Command>,
) {
    let plugin = match WlxPlugin::load(&dll) {
        Ok(plugin) => plugin,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    plugin.set_default_params(&ini_name);
    let detect = plugin.detect_string();
    if ready.send(Ok(detect)).is_err() {
        return;
    }
    let (close_tx, close_rx) = mpsc::channel::<()>();
    *lock(&CLOSE_SIGNAL) = Some(close_tx);
    let mut window: Option<WindowState> = None;
    loop {
        pump_messages();
        // The window's close button was pressed: close the plugin's window
        // the way the SDK asks, then the bridge's window.
        if close_rx.try_recv().is_ok()
            && let Some(state) = window.take()
        {
            close_window(&plugin, &state);
        }
        match commands.try_recv() {
            Ok(Command::Open {
                file,
                owner,
                show_flags,
                reply,
            }) => {
                if let Some(state) = window.take() {
                    close_window(&plugin, &state);
                }
                match open_window(&plugin, &file, owner, show_flags) {
                    Ok(state) => {
                        let opened = Opened {
                            window: state.framework.0 as u64,
                            title: state.title.clone(),
                        };
                        window = Some(state);
                        let _ = reply.send(Ok(opened));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            Ok(Command::Close { reply }) => {
                if let Some(state) = window.take() {
                    close_window(&plugin, &state);
                }
                let _ = reply.send(Ok(()));
            }
            Ok(Command::Quit { reply }) => {
                if let Some(state) = window.take() {
                    close_window(&plugin, &state);
                }
                let _ = reply.send(());
                break;
            }
            Err(TryRecvError::Empty) => thread::sleep(IDLE_SLEEP),
            Err(TryRecvError::Disconnected) => {
                if let Some(state) = window.take() {
                    close_window(&plugin, &state);
                }
                break;
            }
        }
    }
    *lock(&CLOSE_SIGNAL) = None;
}

/// Drains the message queue of this thread: the plugin's window and the
/// bridge's own window both get their messages here.
fn pump_messages() {
    // SAFETY: `message` is a live MSG and the window filter is "this thread".
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// The bridge-owned viewer window's procedure. It keeps the plugin's window
/// filling the client area and turns the close button into a signal the
/// viewer thread handles, so `ListCloseWindow` runs on the right thread.
unsafe extern "system" fn viewer_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            let sender = lock(&CLOSE_SIGNAL).clone();
            if let Some(sender) = sender {
                let _ = sender.send(());
                return LRESULT(0);
            }
            // No viewer thread is listening: nothing to close cleanly.
            // SAFETY: only this window, on the thread that made it, is destroyed.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let child = PLUGIN_WINDOW.load(Ordering::SeqCst);
            if child != 0 {
                let mut rect = RECT::default();
                // SAFETY: `rect` is a live out pointer and `hwnd` is this window.
                let _ = unsafe { GetClientRect(hwnd, &mut rect) };
                // SAFETY: `child` was returned by `ListLoadW` for this window
                // and is resized to its client area on this thread.
                let _ = unsafe {
                    SetWindowPos(
                        HWND(child as *mut c_void),
                        None,
                        0,
                        0,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        // SAFETY: ordinary default handling for every message we do not handle.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Creates the bridge-owned viewer window, has the plugin load `file` into it
/// (`ListLoadW`) and shows it. The window is centred over `owner` when there
/// is one, otherwise Windows places it.
fn open_window(
    plugin: &WlxPlugin,
    file: &str,
    owner: Option<u64>,
    show_flags: i32,
) -> Result<WindowState, BridgeError> {
    if !Path::new(file).is_absolute() {
        return Err(BridgeError::BadRequest(format!(
            "{file} is not a full path, and a file has to be opened by its full path"
        )));
    }
    // SAFETY: a plain module handle query for this process.
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|error| {
        BridgeError::Failed(format!("the viewer window could not be made: {error}"))
    })?;
    let class = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(viewer_wndproc),
        hInstance: HINSTANCE(instance.0),
        lpszClassName: w!("LumaTcbridgeViewer"),
        ..Default::default()
    };
    // SAFETY: `class` is a live, zero-ended description; registering the same
    // class twice is how a second window of this bridge is made, not an error.
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        // SAFETY: reads this thread's last error directly after `RegisterClassW`.
        let error = unsafe { GetLastError() };
        if error.0 != ERROR_CLASS_ALREADY_EXISTS.0 {
            return Err(BridgeError::Failed(format!(
                "the viewer window class could not be registered: {error:?}"
            )));
        }
    }
    let file_name = Path::new(file)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| file.to_string());
    let title = format!("LumaFiles — {file_name}");
    let title_wide = HSTRING::from(title.as_str());
    let owner_hwnd = owner
        .filter(|handle| *handle != 0)
        .map(|handle| HWND(handle as *mut c_void));
    let (mut x, mut y, mut width, mut height) = (CW_USEDEFAULT, CW_USEDEFAULT, 1000, 720);
    if let Some(owner) = owner_hwnd {
        let mut bounds = RECT::default();
        // SAFETY: `bounds` is a live out pointer and `owner` a window of this
        // desktop (it may belong to the main program, which is allowed).
        if unsafe { GetWindowRect(owner, &mut bounds) }.is_ok() {
            let owner_width = bounds.right - bounds.left;
            let owner_height = bounds.bottom - bounds.top;
            width = owner_width.clamp(640, 1200);
            height = owner_height.clamp(480, 820);
            x = bounds.left + (owner_width - width) / 2;
            y = bounds.top + (owner_height - height) / 2;
        }
    }
    // SAFETY: the class is registered in this process, the strings are
    // zero-ended and outlive the call, and `owner` is a valid window or none.
    let framework = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("LumaTcbridgeViewer"),
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            width,
            height,
            owner_hwnd,
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
    }
    .map_err(|error| {
        BridgeError::Failed(format!("the viewer window could not be created: {error}"))
    })?;
    let file_wide = wide_string(file);
    // SAFETY: `framework` is the lister window the SDK asks for; `file_wide`
    // is zero-ended and lives through the call. `ListLoadW` runs on the thread
    // that made `framework`, as the SDK requires.
    let plugin_window =
        unsafe { (plugin.list_load_w)(framework, file_wide.as_ptr() as *mut u16, show_flags) };
    // SAFETY: `framework` is the window this thread just created.
    let _ = unsafe { ShowWindow(framework, SW_SHOW) };
    if plugin_window.0.is_null() {
        // SAFETY: only the bridge's own window is destroyed, on its thread.
        let _ = unsafe { DestroyWindow(framework) };
        return Err(BridgeError::Failed(
            "the plugin could not show the file in a window".into(),
        ));
    }
    PLUGIN_WINDOW.store(plugin_window.0 as isize, Ordering::SeqCst);
    let mut client = RECT::default();
    // SAFETY: `client` is a live out pointer and `framework` is this window.
    let _ = unsafe { GetClientRect(framework, &mut client) };
    // SAFETY: places the plugin's own child window in this window's client
    // area; both handles were made on this thread.
    let _ = unsafe {
        SetWindowPos(
            plugin_window,
            None,
            0,
            0,
            client.right - client.left,
            client.bottom - client.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    Ok(WindowState {
        framework,
        plugin_window,
        title,
    })
}

/// Closes the window the way the SDK asks: `ListCloseWindow` on the plugin's
/// window (when it exports one), then the bridge's own window, then whatever
/// is left of the plugin's window if the plugin did not destroy it.
fn close_window(plugin: &WlxPlugin, state: &WindowState) {
    PLUGIN_WINDOW.store(0, Ordering::SeqCst);
    // SAFETY: both handles were made on this thread; `IsWindow` only reads.
    let plugin_alive = unsafe { IsWindow(Some(state.plugin_window)) }.as_bool();
    if plugin_alive && let Some(close) = plugin.list_close_window {
        // SAFETY: the SDK's call, on the window its `ListLoadW` returned, on
        // the thread that made it.
        unsafe { close(state.plugin_window) };
    }
    // SAFETY: only destroys the bridge's window if it is still there.
    if unsafe { IsWindow(Some(state.framework)) }.as_bool() {
        // SAFETY: `state.framework` was made on this thread and still exists.
        let _ = unsafe { DestroyWindow(state.framework) };
    }
    // SAFETY: a plugin without `ListCloseWindow` may have left its child of
    // the destroyed framework window in place; destroy it if it is still
    // there, so no window outlives the session that opened it.
    if unsafe { IsWindow(Some(state.plugin_window)) }.as_bool() {
        // SAFETY: `state.plugin_window` is the plugin's window; only destroyed
        // here if it still exists after its parent went away.
        let _ = unsafe { DestroyWindow(state.plugin_window) };
    }
}
