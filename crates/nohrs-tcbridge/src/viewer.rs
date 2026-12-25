//! The viewer-plugin (WLX) side of the bridge: one Lister plugin loaded in
//! this process, drawing in a top-level window the bridge owns (design §9.1).
//!
//! The window, the menu bar and every plugin call about it live on one
//! dedicated thread: Total Commander plugins expect `ListLoadW`,
//! `ListCloseWindow`, `ListSendCommand`, `ListSearchTextW` and the window
//! messages all on the thread that made the window. The bridge's call thread
//! forwards commands to that thread and waits for their answers, so a viewer
//! that is busy never stops the bridge from answering `Ping`, and ending the
//! bridge ends the window with it.
//!
//! The Lister shell follows Total Commander's (2026-12-20, P2-b): a framework
//! window titled `Lister - [path]` with the owner it was given, a native menu
//! bar (文件 / 编辑 / 选项 / 插件 / 编码 / 帮助 — labels handed in by the host in
//! the user's language, English defaults otherwise), the SDK's `lcp_darkmode`
//! reflected in a dark title bar, and a keyboard map of TC's: `N` / `Space`
//! next file, `P` / `Backspace` previous file, `F2` reload, `F3` / `Ctrl+F`
//! find, `Ctrl+C` copy, `Ctrl+A` select all, `W` word wrap, `F` fit to window,
//! `4` next viewer plugin, `1` built-in viewer, `Esc` close, `F1` help. Keys
//! are taken before the focused plugin window sees them (unless a text field
//! has the focus); whatever the host has to carry out — next/previous file,
//! reload, another plugin, the built-in preview — goes back to the host as an
//! `Event::ViewerCommand`, and the window's last frame goes as
//! `Event::ViewerBounds` so the next F3 can put its successor back where this
//! one was.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use nohrs_tcbridge_proto::pipe::PipeWriter;
use nohrs_tcbridge_proto::{
    BridgeError, Event, Frame, FrameKind, ViewerCommand, ViewerFrame, ViewerLabels,
    ViewerMenuEntry, write_frame,
};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, FreeLibrary, GetLastError, HINSTANCE, HMODULE, HWND, LPARAM,
    LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_F1, VK_F2, VK_F3, VK_MENU,
    VK_RETURN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CheckMenuItem, CreateMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, DrawMenuBar, GUITHREADINFO, GetClassNameW,
    GetClientRect, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HC_ACTION, HHOOK, HICON, HMENU,
    IDI_APPLICATION, IsWindow, KBDLLHOOKSTRUCT, LoadIconW, MF_BYCOMMAND, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MessageBoxW, PM_REMOVE, PeekMessageW,
    RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetMenu, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND,
    WM_EXITSIZEMOVE, WM_KEYDOWN, WM_SETICON, WM_SIZE, WM_SYSKEYDOWN, WNDCLASS_STYLES, WNDCLASSW,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_VISIBLE,
};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

use crate::wlx_sdk::{
    self, LC_COPY, LC_NEWPARAMS, LC_SELECTALL, LCP_DARK_MODE, LCP_FIT_TO_WINDOW, LCP_WRAP_TEXT,
    LCS_FINDFIRST, ListDefaultParamStruct,
};

/// Room for the detect string: the SDK says the maximum is "currently 2k".
const DETECT_BUFFER: usize = 2048;
/// How long the caller waits for the viewer thread to answer one command.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// How long closing a window may take before the caller gives up on it.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the viewer thread waits for a command before pumping messages
/// again. Messages are pumped every pass, so this bounds command latency.
const IDLE_SLEEP: Duration = Duration::from_millis(5);

/// Whether the viewer window on this thread is the borderless preview popup:
/// its keyboard belongs to the plugin and the preview, so the Lister's
/// shortcuts (N / P / Space / ...) must not swallow keys meant for it. Only
/// Esc stays the bridge's, to close the preview popup.
static PREVIEW_POPUP_OPEN: AtomicBool = AtomicBool::new(false);

/// Default outer size of the Lister window (in this process's DPI-virtual
/// coordinates), centred over its owner; a smaller owner shrinks it.
const DEFAULT_WIDTH: i32 = 900;
const DEFAULT_HEIGHT: i32 = 620;
/// The smallest frame a remembered placement is believed for.
const MIN_WIDTH: i32 = 420;
const MIN_HEIGHT: i32 = 240;

// Command ids shared by the menu bar and the keyboard. The plugin menu uses
// `PLUGIN_BASE + index`, so it sits clear of every fixed id.
const CMD_NEXT_FILE: u32 = 101;
const CMD_PREV_FILE: u32 = 102;
const CMD_RELOAD: u32 = 103;
const CMD_CLOSE: u32 = 104;
const CMD_COPY: u32 = 201;
const CMD_SELECT_ALL: u32 = 202;
const CMD_SEARCH: u32 = 203;
const CMD_WRAP: u32 = 301;
const CMD_FIT: u32 = 302;
const CMD_CYCLE_PLUGIN: u32 = 401;
const CMD_BUILTIN: u32 = 402;
const CMD_PLUGIN_BASE: u32 = 1000;
const CMD_ENC_ANSI: u32 = 601;
const CMD_ENC_ASCII: u32 = 602;
const CMD_ENC_UNICODE: u32 = 603;
const CMD_ENC_UTF8: u32 = 604;
const CMD_ABOUT: u32 = 701;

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
/// `int __stdcall ListSendCommand(HWND ListWin, int Command, int Parameter)`
type ListSendCommand = unsafe extern "system" fn(HWND, c_int, c_int) -> c_int;
/// `int __stdcall ListSearchTextW(HWND ListWin, WCHAR* SearchString, int SearchParameter)`
type ListSearchTextW = unsafe extern "system" fn(HWND, *mut u16, c_int) -> c_int;
/// `HBITMAP __stdcall ListGetPreviewBitmapW(WCHAR* FileToLoad, int width, int height, char* contentbuf, int contentbuflen)`
type GetPreviewBitmapW =
    unsafe extern "system" fn(*mut u16, c_int, c_int, *mut c_char, c_int) -> HBITMAP;

/// How many leading bytes of the file the SDK hands `ListGetPreviewBitmapW`.
const THUMBNAIL_HEAD: usize = 8192;
/// The largest edge of a thumbnail the bridge will ask a plugin for; anything
/// larger is refused rather than carried over the pipe.
const MAX_THUMBNAIL_EDGE: i32 = 2048;

/// The plugin window of the open viewer, as an integer (`0` while none is
/// open). The window procedure is a plain function without a `self`, so the
/// one window the bridge hosts is reached through here: it is how `WM_SIZE`
/// keeps the plugin's window filling the viewer.
static PLUGIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// What a window procedure hands to the viewer thread (the one that owns the
/// window and runs the plugin calls).
enum UiEvent {
    /// The window's close button, Alt+F4 or system-menu Close was used.
    Close,
    /// A menu item (or a translated key) asked for command `id`.
    Command(u32),
    /// The user finished moving or resizing the viewer window.
    Geometry,
}

/// Signalled by the viewer window's procedure; the viewer thread drains it
/// every pass. `Mutex` because a static needs interior mutability and the
/// sender is not `Sync`.
static UI_QUEUE: Mutex<Option<Sender<UiEvent>>> = Mutex::new(None);

/// Whether the find popup is open: its text field owns the keys then (the
/// keyboard hook stands aside and lets the field and the popup's Enter/Esc
/// reach the viewer thread's message queue).
static SEARCH_OPEN: AtomicBool = AtomicBool::new(false);

/// Whether the modal 关于 box is up: like the find popup, it owns its keys
/// (Enter/Esc/letters belong to the message box, not to the Lister).
static ABOUT_OPEN: AtomicBool = AtomicBool::new(false);

fn queue_ui(event: UiEvent) -> bool {
    let Some(sender) = lock(&UI_QUEUE).clone() else {
        return false;
    };
    sender.send(event).is_ok()
}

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

/// `text` as a zero-ended UTF-16 string, for the W functions of the SDK and
/// the Win32 window API.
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
    list_send_command: Option<ListSendCommand>,
    list_search_text_w: Option<ListSearchTextW>,
    list_get_preview_bitmap_w: Option<GetPreviewBitmapW>,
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
            send_command,
            search_text,
            preview_bitmap,
        ) = unsafe {
            (
                export::<ListLoadW>(module.0, b"ListLoadW\0"),
                export::<ListLoadW>(module.0, b"ListLoad\0"),
                export::<ListLoadNextW>(module.0, b"ListLoadNextW\0"),
                export::<ListCloseWindow>(module.0, b"ListCloseWindow\0"),
                export::<GetDetectString>(module.0, b"ListGetDetectString\0"),
                export::<SetDefaultParams>(module.0, b"ListSetDefaultParams\0"),
                export::<ListSendCommand>(module.0, b"ListSendCommand\0"),
                export::<ListSearchTextW>(module.0, b"ListSearchTextW\0"),
                export::<GetPreviewBitmapW>(module.0, b"ListGetPreviewBitmapW\0"),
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
            list_send_command: send_command,
            list_search_text_w: search_text,
            list_get_preview_bitmap_w: preview_bitmap,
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

/// The bridge's English labels, for callers that do not translate (the CLI);
/// the app hands in its own from its translations.
fn english_labels() -> ViewerLabels {
    ViewerLabels {
        file: "File".into(),
        edit: "Edit".into(),
        options: "Options".into(),
        plugins: "Plugins".into(),
        encoding: "Encoding".into(),
        help: "Help".into(),
        next_file: "Next file".into(),
        prev_file: "Previous file".into(),
        reload: "Reload file".into(),
        close: "Close".into(),
        copy: "Copy".into(),
        select_all: "Select all".into(),
        find: "Find".into(),
        wrap: "Word wrap".into(),
        fit: "Fit to window".into(),
        builtin: "Built-in viewer (no plugin)".into(),
        encoding_ansi: "ANSI (Windows)".into(),
        encoding_ascii: "ASCII (DOS)".into(),
        encoding_unicode: "Unicode".into(),
        encoding_utf8: "UTF-8".into(),
        about: "About Lister".into(),
    }
}

/// What one [`ViewerSession::open`] asks for.
pub(crate) struct OpenRequest {
    pub(crate) file: String,
    pub(crate) owner: Option<u64>,
    pub(crate) show_flags: i32,
    pub(crate) frame: Option<ViewerFrame>,
    pub(crate) icon: Option<String>,
    pub(crate) plugins: Vec<ViewerMenuEntry>,
    pub(crate) labels: Option<Box<ViewerLabels>>,
    pub(crate) placement: Placement,
}

/// How the viewer window is put on screen.
pub(crate) enum Placement {
    /// A regular Lister window: titled, with the menu bar, remembered frame.
    Lister,
    /// A borderless, menu-less popup at an exact screen rectangle, for the
    /// host's preview panel; it stays owned by `owner`.
    Popup {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
}

/// The open viewer window and what its menu bar needs.
struct WindowState {
    framework: HWND,
    plugin_window: HWND,
    /// The menu bar a Lister window carries; `None` for a popup.
    menu: Option<HMENU>,
    title: String,
}

/// The small "find" window an `F3` / `Ctrl+F` opens over the viewer: one text
/// field; Enter searches from the top of the plugin's text, Esc cancels.
struct SearchPopup {
    window: HWND,
    edit: HWND,
}

/// What one click of the viewer window's close button came to.
pub(crate) struct OpenedWindow {
    pub(crate) window: u64,
    pub(crate) title: String,
}

/// What the viewer thread tells the call thread once a viewer plugin loaded:
/// its detect string and whether it exports the thumbnail function.
pub(crate) struct ViewerReady {
    pub(crate) detect: Option<String>,
    pub(crate) preview_bitmap: bool,
}

/// The pixels of one thumbnail the plugin made (`ListGetPreviewBitmapW`):
/// top-down 32-bit BGRA, `width * height * 4` bytes.
pub(crate) struct ThumbnailData {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bgra: Vec<u8>,
}

/// How long the call thread waits for the viewer thread to answer a
/// thumbnail request (the host gives up sooner and ends the bridge).
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(30);

enum Command {
    Open {
        request: OpenRequest,
        reply: Sender<Result<OpenedWindow, BridgeError>>,
    },
    Close {
        reply: Sender<Result<(), BridgeError>>,
    },
    /// `ListGetPreviewBitmapW` for a file, made on the viewer thread.
    Thumbnail {
        file: String,
        width: i32,
        height: i32,
        reply: Sender<Result<Option<ThumbnailData>, BridgeError>>,
    },
    Quit {
        reply: Sender<()>,
    },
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
    pub(crate) fn start(
        dll: &str,
        ini_name: &str,
        writer: Arc<Mutex<PipeWriter>>,
    ) -> Result<(Self, ViewerReady), BridgeError> {
        let (commands, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let dll = dll.to_string();
        let ini_name = ini_name.to_string();
        let handle = thread::Builder::new()
            .name("wlx-viewer".into())
            .stack_size(8 << 20)
            .spawn(move || viewer_thread(dll, ini_name, writer, ready_tx, command_rx))
            .map_err(|error| {
                BridgeError::Failed(format!("the viewer thread could not be started: {error}"))
            })?;
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(ready)) => Ok((
                Self {
                    commands,
                    thread: Some(handle),
                },
                ready,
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

    /// Asks the viewer thread to open a window for the request's file and have
    /// the plugin draw in it (`ListLoadW`).
    pub(crate) fn open(&mut self, request: OpenRequest) -> Result<OpenedWindow, BridgeError> {
        let (reply, answer) = mpsc::channel();
        self.commands
            .send(Command::Open { request, reply })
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

    /// Asks the viewer thread for a thumbnail of `file` (`ListGetPreviewBitmapW`).
    /// `Ok(None)` when the plugin exports the function but returned no bitmap
    /// for this file. Does not need a window to be open.
    pub(crate) fn thumbnail(
        &mut self,
        file: String,
        width: i32,
        height: i32,
    ) -> Result<Option<ThumbnailData>, BridgeError> {
        let (reply, answer) = mpsc::channel();
        self.commands
            .send(Command::Thumbnail {
                file,
                width,
                height,
                reply,
            })
            .map_err(|_| BridgeError::Failed("the viewer thread is gone".into()))?;
        match answer.recv_timeout(THUMBNAIL_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(BridgeError::Failed(
                "the plugin did not make a thumbnail in time".into(),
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

/// Sends one one-way notice to the host over the pipe.
fn send_event(writer: &Mutex<PipeWriter>, event: &Event) {
    let Ok(frame) = Frame::from_json(FrameKind::Event, 0, event) else {
        return;
    };
    if let Ok(mut out) = writer.lock()
        && let Err(error) = write_frame(&mut *out, &frame)
    {
        eprintln!("luma-tcbridge: could not send a viewer notice: {error}");
    }
}

/// Makes a thumbnail with the plugin's `ListGetPreviewBitmapW`: the first
/// [`THUMBNAIL_HEAD`] bytes of the file go in as the SDK's `contentbuf`, the
/// returned `HBITMAP` comes back as top-down 32-bit BGRA pixels, and the
/// bitmap is deleted again (the SDK hands its ownership to the caller).
///
/// `Ok(None)` when the plugin returned no bitmap (it does not preview this
/// file); `Err(NoPreviewBitmap)` when it does not export the function at all.
fn make_thumbnail(
    plugin: &WlxPlugin,
    file: &str,
    width: i32,
    height: i32,
) -> Result<Option<ThumbnailData>, BridgeError> {
    let Some(get) = plugin.list_get_preview_bitmap_w else {
        return Err(BridgeError::NoPreviewBitmap);
    };
    if !(1..=MAX_THUMBNAIL_EDGE).contains(&width) || !(1..=MAX_THUMBNAIL_EDGE).contains(&height) {
        return Err(BridgeError::BadRequest(format!(
            "a thumbnail of {width}x{height} is outside 1..={MAX_THUMBNAIL_EDGE}"
        )));
    }
    if !Path::new(file).is_absolute() {
        return Err(BridgeError::BadRequest(format!(
            "{file} is not a full path"
        )));
    }
    let file_wide = wide_string(file);
    let mut content = Vec::with_capacity(THUMBNAIL_HEAD);
    if let Ok(opened) = std::fs::File::open(file) {
        // Reading only the leading bytes, as the SDK asks; something that
        // cannot be read (a folder, a missing file) goes in as an empty buffer.
        let _ = opened.take(THUMBNAIL_HEAD as u64).read_to_end(&mut content);
    }
    content.truncate(THUMBNAIL_HEAD);
    // SAFETY: the SDK's call, with a zero-ended absolute path, a live
    // content buffer of the length passed, and a size the SDK allows; the
    // plugin returns an owned HBITMAP or null. Called on the viewer thread
    // that loaded the plugin, as the other List* functions are.
    let bitmap = unsafe {
        get(
            file_wide.as_ptr() as *mut u16,
            width,
            height,
            content.as_mut_ptr() as *mut c_char,
            content.len() as c_int,
        )
    };
    if bitmap.0.is_null() {
        return Ok(None);
    }
    let pixels = bitmap_pixels(bitmap);
    // SAFETY: the SDK hands the bitmap to the caller, which deletes it once;
    // it was just made by the plugin for this call and is not used again.
    let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
    let Some((width, height, bgra)) = pixels else {
        return Err(BridgeError::Failed(
            "the plugin's preview bitmap could not be read".into(),
        ));
    };
    Ok(Some(ThumbnailData {
        width,
        height,
        bgra,
    }))
}

/// The pixels of a device-dependent bitmap as top-down 32-bit BGRA (the form
/// the thumbnail pipeline reads; a completely transparent alpha is filled in
/// as opaque, because GDI does not write the alpha byte).
pub(crate) fn bitmap_pixels(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = BITMAP::default();
    // SAFETY: `bitmap` is the live bitmap from `ListGetPreviewBitmapW` and
    // `info` is a live out struct of the size passed; the call fills it.
    let filled = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut info as *mut BITMAP).cast()),
        )
    };
    if filled == 0 || info.bmWidth <= 0 || info.bmHeight <= 0 {
        return None;
    }
    let (width, height) = (info.bmWidth, info.bmHeight);
    if width > MAX_THUMBNAIL_EDGE || height > MAX_THUMBNAIL_EDGE {
        return None;
    }
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height asks for rows top-down, the order the pixels
            // are carried in.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buffer = vec![0_u8; width as usize * height as usize * 4];
    // SAFETY: a memory DC needs no window and is released below.
    let device = unsafe { CreateCompatibleDC(None) };
    // SAFETY: `device` is a live DC, `bitmap` a live bitmap, `buffer` is
    // writable for `width * height * 4` bytes, and `header` is a live
    // BITMAPINFO describing it; the call writes the pixels into `buffer`.
    let lines = unsafe {
        GetDIBits(
            device,
            bitmap,
            0,
            height as u32,
            Some(buffer.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        )
    };
    // SAFETY: the DC was made just above on this thread and is not used again.
    let _ = unsafe { DeleteDC(device) };
    if lines != height {
        return None;
    }
    let mut bgra = buffer;
    // A DDB has no alpha: when every alpha byte is zero the bitmap is opaque.
    if bgra.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel[3] = 0xFF;
        }
    }
    Some((width as u32, height as u32, bgra))
}

/// Everything the viewer thread owns while it runs.
struct Viewer {
    plugin: WlxPlugin,
    writer: Arc<Mutex<PipeWriter>>,
    ui_rx: Receiver<UiEvent>,
    /// The low-level keyboard hook that takes the Lister's shortcuts while
    /// this process's window is in front, wherever the plugin put the focus.
    hook: Option<HHOOK>,
    entries: Vec<ViewerMenuEntry>,
    labels: ViewerLabels,
    show_flags: i32,
    window: Option<WindowState>,
    search: Option<SearchPopup>,
}

impl Viewer {
    /// Opens (or re-opens) the Lister window for `request.file`, building the
    /// menu bar and setting the title bar, owner, frame and icon.
    fn open(&mut self, request: OpenRequest) -> Result<OpenedWindow, BridgeError> {
        if self.window.is_some() {
            self.close();
        }
        let OpenRequest {
            file,
            owner,
            show_flags,
            frame,
            icon,
            plugins,
            labels,
            placement,
        } = request;
        self.entries = plugins;
        self.labels = labels.map(|labels| *labels).unwrap_or_else(english_labels);
        self.show_flags = show_flags;

        // SAFETY: a plain module handle query for this process.
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|error| {
            BridgeError::Failed(format!("the viewer window could not be made: {error}"))
        })?;
        ensure_class(
            w!("LumaTcbridgeViewer"),
            viewer_wndproc,
            HINSTANCE(instance.0),
        )?;

        let owner_hwnd = owner
            .filter(|handle| *handle != 0)
            .map(|handle| HWND(handle as *mut c_void));
        let popup = matches!(placement, Placement::Popup { .. });
        let (x, y, width, height) = match placement {
            Placement::Lister => self.placement(owner_hwnd, frame)?,
            Placement::Popup {
                x,
                y,
                width,
                height,
            } => (x, y, width.max(1), height.max(1)),
        };
        let title = format!("Lister - [{file}]");
        let title_wide = HSTRING::from(title.as_str());
        // A popup has no title bar and no menu: it is the preview panel's
        // guest, drawn at the exact rectangle the host chose, and kept out of
        // the taskbar because its owner already is there.
        let (ex_style, style) = if popup {
            (
                WS_EX_TOOLWINDOW,
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            )
        } else {
            (WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW)
        };
        // SAFETY: the class is registered in this process, the strings are
        // zero-ended and outlive the call, and `owner` is a valid window or
        // none. Created hidden: nothing may flash before the plugin draws.
        let framework = unsafe {
            CreateWindowExW(
                ex_style,
                w!("LumaTcbridgeViewer"),
                PCWSTR(title_wide.as_ptr()),
                style,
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

        let menu = if popup {
            None
        } else {
            // The title bar follows the theme the host reported (lcp_darkmode).
            let dark: i32 = i32::from(show_flags & LCP_DARK_MODE != 0);
            // SAFETY: `framework` is a live window of this process and `dark` is
            // a BOOL of the size passed; a failure leaves the default title bar.
            let _ = unsafe {
                DwmSetWindowAttribute(
                    framework,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    &dark as *const i32 as *const c_void,
                    std::mem::size_of::<i32>() as u32,
                )
            };
            self.apply_icon(framework, icon.as_deref());

            let search_available = self.plugin.list_search_text_w.is_some();
            let menu = match build_menu(&self.labels, &self.entries, show_flags, search_available) {
                Ok(menu) => menu,
                Err(error) => {
                    // SAFETY: only the window just made on this thread is destroyed.
                    let _ = unsafe { DestroyWindow(framework) };
                    return Err(error);
                }
            };
            // SAFETY: both handles are live and owned here; the window now holds
            // the menu until it is destroyed (or `SetMenu` replaces it).
            if let Err(error) = unsafe { SetMenu(framework, Some(menu)) } {
                // SAFETY: the window was made on this thread just above and is
                // being torn down before it was ever shown.
                let _ = unsafe { DestroyWindow(framework) };
                // SAFETY: this menu was never set (the call failed) and belongs
                // to this thread; it is destroyed here rather than leaked.
                let _ = unsafe { DestroyMenu(menu) };
                return Err(BridgeError::Failed(format!(
                    "the viewer menu could not be set: {error}"
                )));
            }
            // SAFETY: draws the menu bar of the newly created window.
            let _ = unsafe { DrawMenuBar(framework) };
            Some(menu)
        };

        let file_wide = wide_string(&file);
        // SAFETY: `framework` is the lister window the SDK asks for;
        // `file_wide` is zero-ended and lives through the call. `ListLoadW`
        // runs on the thread that made `framework`, as the SDK requires.
        let plugin_window = unsafe {
            (self.plugin.list_load_w)(framework, file_wide.as_ptr() as *mut u16, show_flags)
        };
        if plugin_window.0.is_null() {
            // SAFETY: only the window just made on this thread is destroyed.
            let _ = unsafe { DestroyWindow(framework) };
            if let Some(menu) = menu {
                // SAFETY: the menu belongs to this window and was not used by a
                // child; destroy it now that the window is gone.
                let _ = unsafe { DestroyMenu(menu) };
            }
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
        if popup {
            // SAFETY: `framework` is the window this thread just created; it is
            // shown without taking the keyboard away from the listing the
            // preview follows.
            let _ = unsafe { ShowWindow(framework, SW_SHOWNOACTIVATE) };
        } else {
            // SAFETY: `framework` is the window this thread just created; it is
            // shown now that the plugin has drawn into its child.
            let _ = unsafe { ShowWindow(framework, SW_SHOW) };
            // SAFETY: asking the system to bring the viewer forward; when the
            // foreground lock refuses, the owner relation still keeps it above.
            let _ = unsafe { SetForegroundWindow(framework) };
        }

        self.window = Some(WindowState {
            framework,
            plugin_window,
            menu,
            title: title.clone(),
        });
        PREVIEW_POPUP_OPEN.store(popup, Ordering::SeqCst);
        if !popup {
            // A popup is placed by the host from its own layout; recording its
            // rectangle would move the next Lister window over the panel.
            self.emit_bounds();
        }
        Ok(OpenedWindow {
            window: framework.0 as u64,
            title,
        })
    }

    /// Where the window goes: a remembered frame when it is sane and still on
    /// the virtual desktop, otherwise centred over the owner at the default
    /// size (or over the primary screen when there is no owner).
    fn placement(
        &self,
        owner: Option<HWND>,
        remembered: Option<ViewerFrame>,
    ) -> Result<(i32, i32, i32, i32), BridgeError> {
        // SAFETY: plain screen metric queries.
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if let Some(frame) = remembered {
            let sane = frame.width >= MIN_WIDTH
                && frame.height >= MIN_HEIGHT
                && frame.width <= 8000
                && frame.height <= 8000;
            let on_screen = frame.x + frame.width > vx + 60
                && frame.y + frame.height > vy + 60
                && frame.x < vx + vw - 60
                && frame.y < vy + vh - 60;
            if sane && on_screen {
                return Ok((frame.x, frame.y, frame.width, frame.height));
            }
        }
        let width;
        let height;
        let mut x;
        let mut y;
        let mut owner_rect = RECT::default();
        // SAFETY: `owner_rect` is a live out pointer; a stale or foreign
        // handle simply fails the query and the screen is used instead.
        let owner_ok =
            owner.is_some_and(|owner| unsafe { GetWindowRect(owner, &mut owner_rect) }.is_ok());
        if owner_ok {
            let owner_width = (owner_rect.right - owner_rect.left).max(1);
            let owner_height = (owner_rect.bottom - owner_rect.top).max(1);
            width = DEFAULT_WIDTH.min((owner_width - 40).max(MIN_WIDTH * 2));
            height = DEFAULT_HEIGHT.min((owner_height - 40).max(MIN_HEIGHT * 2));
            x = owner_rect.left + (owner_width - width) / 2;
            y = owner_rect.top + (owner_height - height) / 2;
        } else {
            // SAFETY: plain screen metric queries.
            let screen_width =
                unsafe { GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) };
            // SAFETY: plain screen metric queries.
            let screen_height =
                unsafe { GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN) };
            width = DEFAULT_WIDTH.min(screen_width.max(MIN_WIDTH * 2));
            height = DEFAULT_HEIGHT.min(screen_height.max(MIN_HEIGHT * 2));
            x = (screen_width - width) / 2;
            y = (screen_height - height) / 2;
        }
        // Never open a remembered/default frame fully off the desktop.
        x = x.clamp(vx + 20, (vx + vw - width - 20).max(vx + 20));
        y = y.clamp(vy + 20, (vy + vh - height - 20).max(vy + 20));
        Ok((x, y, width, height))
    }

    /// Gives the window the program's icon (extracted from `icon_path`, the
    /// running LumaFiles), or the stock application icon when it has none.
    fn apply_icon(&self, framework: HWND, icon_path: Option<&str>) {
        let mut large = HICON(std::ptr::null_mut());
        let mut small = HICON(std::ptr::null_mut());
        let mut extracted = false;
        if let Some(path) = icon_path {
            let wide = wide_string(path);
            // SAFETY: `wide` is zero-ended and lives through the call; the two
            // out pointers are live HICON slots. A path without icons returns 0.
            let count = unsafe {
                ExtractIconExW(
                    PCWSTR(wide.as_ptr()),
                    0,
                    Some(&mut large),
                    Some(&mut small),
                    1,
                )
            };
            extracted = count > 0 && !large.0.is_null();
        }
        if !extracted {
            // SAFETY: the stock application icon has no ownership to track.
            if let Ok(icon) = unsafe { LoadIconW(None, IDI_APPLICATION) } {
                large = icon;
                small = icon;
            }
        }
        for (slot, icon) in [(1_usize, large), (0_usize, small)] {
            if icon.0.is_null() {
                continue;
            }
            // SAFETY: `framework` is a live window of this thread; the icon
            // handle is a valid HICON for the rest of the process.
            unsafe {
                SendMessageW(
                    framework,
                    WM_SETICON,
                    Some(WPARAM(slot)),
                    Some(LPARAM(icon.0 as isize)),
                )
            };
        }
    }

    /// Tells the host where the window is now (in this process's coordinates,
    /// which the host treats as opaque).
    fn emit_bounds(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let mut rect = RECT::default();
        // SAFETY: `rect` is a live out pointer and `window.framework` is live.
        if unsafe { GetWindowRect(window.framework, &mut rect) }.is_ok() {
            send_event(
                &self.writer,
                &Event::ViewerBounds {
                    frame: ViewerFrame {
                        x: rect.left,
                        y: rect.top,
                        width: rect.right - rect.left,
                        height: rect.bottom - rect.top,
                    },
                },
            );
        }
    }

    /// Closes the viewer window the way the SDK asks: `ListCloseWindow` on
    /// the plugin's window (when it exports one), then the bridge's own window,
    /// then whatever is left of the plugin's window.
    fn close(&mut self) {
        if let Some(search) = self.search.take() {
            SEARCH_OPEN.store(false, Ordering::SeqCst);
            // SAFETY: the search window was made on this thread and is live
            // until destroyed; destroying an already-destroyed one fails only.
            if unsafe { IsWindow(Some(search.window)) }.as_bool() {
                // SAFETY: the search window was made on this thread and is
                // checked to still exist before it is destroyed.
                let _ = unsafe { DestroyWindow(search.window) };
            }
        }
        let Some(window) = self.window.take() else {
            return;
        };
        PREVIEW_POPUP_OPEN.store(false, Ordering::SeqCst);
        self.emit_bounds_of(&window);
        PLUGIN_WINDOW.store(0, Ordering::SeqCst);
        // SAFETY: reads only whether the plugin's window still exists.
        let plugin_alive = unsafe { IsWindow(Some(window.plugin_window)) }.as_bool();
        if plugin_alive && let Some(close) = self.plugin.list_close_window {
            // SAFETY: the SDK's call, on the window its `ListLoadW` returned,
            // on the thread that made it.
            unsafe { close(window.plugin_window) };
        }
        // SAFETY: only destroys the bridge's window if it is still there.
        if unsafe { IsWindow(Some(window.framework)) }.as_bool() {
            // SAFETY: the framework window was made on this thread and is
            // checked to still exist; destroying it is what closes the viewer.
            let _ = unsafe { DestroyWindow(window.framework) };
        }
        // SAFETY: reads only whether the plugin's window survived its parent.
        if unsafe { IsWindow(Some(window.plugin_window)) }.as_bool() {
            // SAFETY: a plugin without `ListCloseWindow` may have left its
            // child of the destroyed framework window in place; destroy it so
            // no window outlives the session that opened it.
            let _ = unsafe { DestroyWindow(window.plugin_window) };
        }
        if let Some(menu) = window.menu {
            // SAFETY: the menu was set on that window and is not reused.
            let _ = unsafe { DestroyMenu(menu) };
        }
    }

    /// `emit_bounds` for a window already taken out of `self`.
    fn emit_bounds_of(&self, window: &WindowState) {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a live out pointer and `window.framework` was live
        // when this was called (before it is destroyed).
        if unsafe { GetWindowRect(window.framework, &mut rect) }.is_ok() {
            send_event(
                &self.writer,
                &Event::ViewerBounds {
                    frame: ViewerFrame {
                        x: rect.left,
                        y: rect.top,
                        width: rect.right - rect.left,
                        height: rect.bottom - rect.top,
                    },
                },
            );
        }
    }

    /// Runs one command from the menu bar or a keyboard shortcut.
    fn run_command(&mut self, id: u32) {
        match id {
            CMD_NEXT_FILE => self.emit_command(ViewerCommand::NextFile),
            CMD_PREV_FILE => self.emit_command(ViewerCommand::PrevFile),
            CMD_RELOAD => self.emit_command(ViewerCommand::Reload),
            CMD_CLOSE => self.close(),
            CMD_COPY => self.send_command(LC_COPY, 0),
            CMD_SELECT_ALL => self.send_command(LC_SELECTALL, 0),
            CMD_SEARCH => self.open_search(),
            CMD_WRAP => self.toggle_flag(LCP_WRAP_TEXT, CMD_WRAP),
            CMD_FIT => self.toggle_flag(LCP_FIT_TO_WINDOW, CMD_FIT),
            CMD_CYCLE_PLUGIN => self.emit_command(ViewerCommand::CyclePlugin),
            CMD_BUILTIN | CMD_ENC_ANSI | CMD_ENC_ASCII | CMD_ENC_UNICODE | CMD_ENC_UTF8 => {
                self.emit_command(ViewerCommand::UseBuiltin)
            }
            CMD_ABOUT => self.show_about(),
            id if (CMD_PLUGIN_BASE..CMD_PLUGIN_BASE + 100).contains(&id) => {
                let index = (id - CMD_PLUGIN_BASE) as usize;
                if let Some(entry) = self.entries.get(index) {
                    if entry.current {
                        // Clicking the plugin that is open already: nothing to do.
                        return;
                    }
                    self.emit_command(ViewerCommand::SwitchPlugin {
                        id: entry.id.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    fn emit_command(&self, command: ViewerCommand) {
        if self.window.is_some() {
            send_event(&self.writer, &Event::ViewerCommand { command });
        }
    }

    /// `ListSendCommand` for the plugin's own commands (`lc_copy`,
    /// `lc_selectall`, `lc_newparams`).
    fn send_command(&self, command: i32, parameter: i32) {
        let Some(window) = &self.window else {
            return;
        };
        if let Some(send) = self.plugin.list_send_command {
            // SAFETY: the SDK's call, on the plugin's window returned by
            // `ListLoadW`, on the thread that made it.
            unsafe { send(window.plugin_window, command, parameter) };
        }
    }

    /// `W` / `F`: flips one show flag, calls the plugin's `ListSendCommand
    /// (lc_newparams, ...)` with the whole combination, and moves the check
    /// mark in the 选项 menu.
    fn toggle_flag(&mut self, flag: i32, command: u32) {
        let Some(window) = &self.window else {
            return;
        };
        self.show_flags ^= flag;
        let flags = self.show_flags;
        if let Some(send) = self.plugin.list_send_command {
            // SAFETY: the SDK's call, on the plugin's window returned by
            // `ListLoadW`, on the thread that made it.
            unsafe { send(window.plugin_window, LC_NEWPARAMS, flags) };
        }
        if let Some(menu) = window.menu {
            // SAFETY: `menu` is the menu currently set on the window; the
            // command id is one of its items.
            let _ = unsafe {
                CheckMenuItem(
                    menu,
                    command,
                    MF_BYCOMMAND.0
                        | if flags & flag != 0 {
                            MF_CHECKED.0
                        } else {
                            MF_UNCHECKED.0
                        },
                )
            };
        }
    }

    /// `F3` / `Ctrl+F` / 编辑 › 查找: a small window with one text field over
    /// the viewer. Enter sends `ListSearchTextW` and closes it; Esc closes it.
    fn open_search(&mut self) {
        if self.plugin.list_search_text_w.is_none() {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        if let Some(search) = &self.search {
            // SAFETY: keeping the focus in the already open field.
            let _ = unsafe { SetFocus(Some(search.edit)) };
            return;
        }
        // SAFETY: a plain module handle query for this process.
        let Ok(instance) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        if ensure_class(
            w!("LumaListerSearch"),
            search_wndproc,
            HINSTANCE(instance.0),
        )
        .is_err()
        {
            return;
        }
        let mut frame = RECT::default();
        // SAFETY: `frame` is a live out pointer and the framework window is live.
        if unsafe { GetWindowRect(window.framework, &mut frame) }.is_err() {
            return;
        }
        let width = 380;
        let height = 96;
        let x = frame.left + ((frame.right - frame.left) - width) / 2;
        let y = frame.top + 72;
        let caption = HSTRING::from(self.labels.find.as_str());
        // SAFETY: the class is registered, the title lives through the call,
        // the owner is a live window of this thread, and the popup is shown
        // only after its field exists.
        let Ok(popup) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LumaListerSearch"),
                PCWSTR(caption.as_ptr()),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                width,
                height,
                Some(window.framework),
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
        }) else {
            return;
        };
        let label = wide_string(&format!("{}:", self.labels.find));
        // SAFETY: a child STATIC of the popup, class and text zero-ended and
        // outliving the call, with the popup's instance.
        let _ = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(label.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                12,
                26,
                356,
                18,
                Some(popup),
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
        };
        let empty = wide_string("");
        // SAFETY: a child EDIT of the popup; same reasoning as the label.
        let Ok(edit) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR(empty.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_BORDER,
                12,
                48,
                356,
                24,
                Some(popup),
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
        }) else {
            // SAFETY: the popup was made on this thread and has no field now.
            let _ = unsafe { DestroyWindow(popup) };
            return;
        };
        // SAFETY: both windows are live on this thread; showing the popup and
        // giving its field the keyboard focus.
        let _ = unsafe { ShowWindow(popup, SW_SHOW) };
        // SAFETY: `edit` is the field of the popup on this thread, made just
        // above and live here; the focus goes to it so typing reaches it.
        let _ = unsafe { SetFocus(Some(edit)) };
        self.search = Some(SearchPopup {
            window: popup,
            edit,
        });
        SEARCH_OPEN.store(true, Ordering::SeqCst);
    }

    /// Enter in the find field: reads the text, closes the popup, and asks
    /// the plugin to search from the top (`lcs_findfirst`).
    fn submit_search(&mut self) {
        let Some(search) = self.search.take() else {
            return;
        };
        SEARCH_OPEN.store(false, Ordering::SeqCst);
        // SAFETY: `search.edit` is the field of the popup on this thread.
        let length = unsafe { GetWindowTextLengthW(search.edit) };
        let text = if length > 0 {
            let mut buffer = vec![0_u16; length as usize + 1];
            // SAFETY: `buffer` is writable for its length; the call stops at
            // the field's text length or the buffer's end.
            let copied = unsafe { GetWindowTextW(search.edit, &mut buffer) };
            String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
        } else {
            String::new()
        };
        // SAFETY: the popup and its field were made on this thread and are
        // being closed together.
        let _ = unsafe { DestroyWindow(search.window) };
        self.restore_plugin_focus();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        if let Some(search_fn) = self.plugin.list_search_text_w {
            let needle = wide_string(trimmed);
            // SAFETY: the SDK's call on the plugin's window, on the thread
            // that made it; `needle` is zero-ended and lives through the call.
            let _ = unsafe {
                search_fn(
                    window.plugin_window,
                    needle.as_ptr() as *mut u16,
                    LCS_FINDFIRST,
                )
            };
        }
    }

    /// Closes the find popup without searching.
    fn close_search(&mut self) {
        if let Some(search) = self.search.take() {
            SEARCH_OPEN.store(false, Ordering::SeqCst);
            // SAFETY: the popup was made on this thread and is live here.
            let _ = unsafe { DestroyWindow(search.window) };
        }
        self.restore_plugin_focus();
    }

    fn restore_plugin_focus(&self) {
        if let Some(window) = &self.window {
            // SAFETY: the plugin's window was made on this thread and is
            // checked to still exist before focus is handed back to it.
            if unsafe { IsWindow(Some(window.plugin_window)) }.as_bool() {
                // SAFETY: the plugin's window was made on this thread and is
                // checked to still exist; focus returns to it after the popup.
                let _ = unsafe { SetFocus(Some(window.plugin_window)) };
            }
        }
    }

    /// 帮助 › 关于: a short message box naming the shortcuts and the plugin.
    fn show_about(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let labels = &self.labels;
        let text = format!(
            "Lister\n\nN / Space\t{}\nP / Backspace\t{}\nF2\t{}\nF3 / Ctrl+F\t{}\nCtrl+C\t{}\nCtrl+A\t{}\nW\t{}\nF\t{}\n4\t{}\n1\t{}\nEsc\t{}\n\n{}",
            labels.next_file,
            labels.prev_file,
            labels.reload,
            labels.find,
            labels.copy,
            labels.select_all,
            labels.wrap,
            labels.fit,
            labels.plugins,
            labels.builtin,
            labels.close,
            window.title,
        );
        let caption = HSTRING::from(labels.about.as_str());
        let body = HSTRING::from(text.as_str());
        ABOUT_OPEN.store(true, Ordering::SeqCst);
        // SAFETY: both strings are live zero-ended HSTRINGs for the call; a
        // modal message box on the viewer thread pumps its own messages.
        unsafe {
            MessageBoxW(
                Some(window.framework),
                PCWSTR(body.as_ptr()),
                PCWSTR(caption.as_ptr()),
                windows::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
            )
        };
        ABOUT_OPEN.store(false, Ordering::SeqCst);
    }
}

/// The low-level keyboard hook: takes the Lister's shortcuts while this
/// process's viewer window is in front, wherever the plugin's own child
/// windows put the focus (a plugin may host its UI on a thread of its own,
/// whose key messages never pass through this thread's queue).
///
/// A key for another program is never touched: the foreground window has to
/// belong to this process, and the find popup (which owns its field's keys)
/// suspends the hook's claims. A claimed key is swallowed so the plugin does
/// not also act on it; the command is queued for the viewer thread.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: for `HC_ACTION`, `lparam` is the KBDLLHOOKSTRUCT of this input
    // event, live for the call, as the SetWindowsHookExW documentation says.
    let key = if code == HC_ACTION as i32 {
        // SAFETY: the same contract as above, in the branch that checked it.
        unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode as u16 }
    } else {
        0
    };
    if code == HC_ACTION as i32
        && !SEARCH_OPEN.load(Ordering::SeqCst)
        && !ABOUT_OPEN.load(Ordering::SeqCst)
        && (wparam.0 == WM_KEYDOWN as usize || wparam.0 == WM_SYSKEYDOWN as usize)
        && foreground_is_ours()
        && (!PREVIEW_POPUP_OPEN.load(Ordering::SeqCst) || key == VK_ESCAPE.0)
        && let Some(id) = command_for_key(key)
    {
        queue_ui(UiEvent::Command(id));
        return LRESULT(1);
    }
    // SAFETY: every hook that does not swallow the event passes it on.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Whether the foreground window belongs to this bridge process (the viewer
/// window or one of its child windows).
fn foreground_is_ours() -> bool {
    // SAFETY: plain window queries.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return false;
    }
    let mut process = 0_u32;
    // SAFETY: `process` is a live out pointer; the call writes to it.
    let thread = unsafe { GetWindowThreadProcessId(foreground, Some(&mut process)) };
    thread != 0 && process == std::process::id()
}

/// The window that has the keyboard focus in the foreground thread's queue
/// (the plugin's child window may belong to another thread than ours, so
/// `GetFocus` is not enough).
fn foreground_focus() -> HWND {
    // SAFETY: plain window queries.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return HWND(std::ptr::null_mut());
    }
    // SAFETY: a read-only thread id query for a live window handle.
    let thread = unsafe { GetWindowThreadProcessId(foreground, None) };
    if thread == 0 {
        return HWND(std::ptr::null_mut());
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a live struct with its size set, as the API requires.
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() {
        info.hwndFocus
    } else {
        HWND(std::ptr::null_mut())
    }
}

/// The viewer thread's message pump. The find popup's Enter (search) and Esc
/// (cancel) are taken before its field or anything else sees them; if the
/// keyboard hook could not be installed, the same command map is applied to
/// key messages that arrive in this thread's queue instead.
fn pump_messages(viewer: &mut Viewer) {
    // SAFETY: `message` is a live MSG and the window filter is "this thread".
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_KEYDOWN {
                let key = message.wParam.0 as u16;
                if viewer.search.is_some() {
                    if key == VK_RETURN.0 {
                        viewer.submit_search();
                        continue;
                    }
                    if key == VK_ESCAPE.0 {
                        viewer.close_search();
                        continue;
                    }
                } else if viewer.hook.is_none()
                    && !ABOUT_OPEN.load(Ordering::SeqCst)
                    && (!PREVIEW_POPUP_OPEN.load(Ordering::SeqCst) || key == VK_ESCAPE.0)
                    && let Some(id) = command_for_key(key)
                {
                    viewer.run_command(id);
                    continue;
                }
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Whether `hwnd` is a text-entry field of some kind (a plugin's search box,
/// our find popup): bare letters and Space/Backspace must leave its keys
/// alone.
fn is_text_entry(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut name = [0_u16; 64];
    // SAFETY: `name` is writable for its length; the call copies the class
    // name (or as much as fits) and writes no more than that.
    let length = unsafe { GetClassNameW(hwnd, &mut name) };
    let class = String::from_utf16_lossy(&name[..length.max(0) as usize]).to_ascii_lowercase();
    ["edit", "combobox", "richedit", "scintilla"]
        .iter()
        .any(|text| class.contains(text))
}

/// The command a key press stands for, when the Lister claims it. Modifier
/// and Alt combinations are left to the system and the plugin; bare letters,
/// Space and Backspace are only claimed while no text field has the focus.
/// Esc and the F keys stay the Lister's even then.
fn command_for_key(key: u16) -> Option<u32> {
    let down = |key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| {
        // SAFETY: a plain asynchronous key-state query.
        (unsafe { GetAsyncKeyState(key.0 as i32) } as u16 & 0x8000) != 0
    };
    let (ctrl, alt, shift) = (down(VK_CONTROL), down(VK_MENU), down(VK_SHIFT));
    if alt {
        return None;
    }
    if ctrl {
        return match key {
            k if k == b'C' as u16 => Some(CMD_COPY),
            k if k == b'A' as u16 => Some(CMD_SELECT_ALL),
            k if k == b'F' as u16 => Some(CMD_SEARCH),
            _ => None,
        };
    }
    match key {
        k if k == VK_ESCAPE.0 => return Some(CMD_CLOSE),
        k if k == VK_F1.0 => return Some(CMD_ABOUT),
        k if k == VK_F2.0 => return Some(CMD_RELOAD),
        k if k == VK_F3.0 && !shift => return Some(CMD_SEARCH),
        _ => {}
    }
    // Bare keys typed into a text field belong to that field.
    if is_text_entry(foreground_focus()) {
        return None;
    }
    match key {
        k if k == VK_SPACE.0 && !shift => Some(CMD_NEXT_FILE),
        k if k == VK_BACK.0 => Some(CMD_PREV_FILE),
        k if k == b'N' as u16 && !shift => Some(CMD_NEXT_FILE),
        k if k == b'P' as u16 && !shift => Some(CMD_PREV_FILE),
        k if k == b'W' as u16 && !shift => Some(CMD_WRAP),
        k if k == b'F' as u16 && !shift => Some(CMD_FIT),
        k if k == b'4' as u16 && !shift => Some(CMD_CYCLE_PLUGIN),
        // TC's mode digits: 1 text and 2..7 binary/hex/html/unicode/utf-8 all
        // live in the built-in viewer, which is what the host opens instead.
        k if k == b'1' as u16 && !shift => Some(CMD_BUILTIN),
        k if (b'2' as u16..=b'7' as u16).contains(&k) && !shift => Some(CMD_BUILTIN),
        _ => None,
    }
}

/// Builds the Lister menu bar: 文件 / 编辑 / 选项 / 插件 / 编码 / 帮助 and their
/// items, with the shortcuts TC shows after each label.
fn build_menu(
    labels: &ViewerLabels,
    entries: &[ViewerMenuEntry],
    show_flags: i32,
    search_available: bool,
) -> Result<HMENU, BridgeError> {
    // SAFETY: creates an empty menu bar owned by this thread's process.
    let bar = unsafe { CreateMenu() }.map_err(menu_error)?;
    let file = submenu()?;
    add_item(
        file,
        MF_STRING,
        CMD_NEXT_FILE,
        &format!("{}\tN", labels.next_file),
    )?;
    add_item(
        file,
        MF_STRING,
        CMD_PREV_FILE,
        &format!("{}\tP", labels.prev_file),
    )?;
    add_separator(file)?;
    add_item(
        file,
        MF_STRING,
        CMD_RELOAD,
        &format!("{}\tF2", labels.reload),
    )?;
    add_separator(file)?;
    add_item(
        file,
        MF_STRING,
        CMD_CLOSE,
        &format!("{}\tEsc", labels.close),
    )?;

    let edit = submenu()?;
    add_item(
        edit,
        MF_STRING,
        CMD_COPY,
        &format!("{}\tCtrl+C", labels.copy),
    )?;
    add_item(
        edit,
        MF_STRING,
        CMD_SELECT_ALL,
        &format!("{}\tCtrl+A", labels.select_all),
    )?;
    add_separator(edit)?;
    let find_flags = MF_STRING
        | if search_available {
            MF_STRING
        } else {
            MF_GRAYED
        };
    add_item(
        edit,
        find_flags,
        CMD_SEARCH,
        &format!("{}\tF3", labels.find),
    )?;

    let options = submenu()?;
    let wrap_flags = MF_STRING
        | if show_flags & LCP_WRAP_TEXT != 0 {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
    add_item(
        options,
        wrap_flags,
        CMD_WRAP,
        &format!("{}\tW", labels.wrap),
    )?;
    let fit_flags = MF_STRING
        | if show_flags & LCP_FIT_TO_WINDOW != 0 {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
    add_item(options, fit_flags, CMD_FIT, &format!("{}\tF", labels.fit))?;

    let plugins = submenu()?;
    add_item(plugins, MF_STRING, CMD_BUILTIN, &labels.builtin)?;
    if !entries.is_empty() {
        add_separator(plugins)?;
    }
    for (index, entry) in entries.iter().take(100).enumerate() {
        let flags = MF_STRING
            | if entry.current {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        add_item(plugins, flags, CMD_PLUGIN_BASE + index as u32, &entry.label)?;
    }

    let encoding = submenu()?;
    add_item(encoding, MF_STRING, CMD_ENC_ANSI, &labels.encoding_ansi)?;
    add_item(encoding, MF_STRING, CMD_ENC_ASCII, &labels.encoding_ascii)?;
    add_item(
        encoding,
        MF_STRING,
        CMD_ENC_UNICODE,
        &labels.encoding_unicode,
    )?;
    add_item(encoding, MF_STRING, CMD_ENC_UTF8, &labels.encoding_utf8)?;

    let help = submenu()?;
    add_item(help, MF_STRING, CMD_ABOUT, &labels.about)?;

    add_submenu(bar, &labels.file, file)?;
    add_submenu(bar, &labels.edit, edit)?;
    add_submenu(bar, &labels.options, options)?;
    add_submenu(bar, &labels.plugins, plugins)?;
    add_submenu(bar, &labels.encoding, encoding)?;
    add_submenu(bar, &labels.help, help)?;
    Ok(bar)
}

fn menu_error(error: windows::core::Error) -> BridgeError {
    BridgeError::Failed(format!("the viewer menu could not be built: {error}"))
}

fn submenu() -> Result<HMENU, BridgeError> {
    // SAFETY: creates an empty popup menu owned by this thread's process.
    unsafe { CreateMenu() }.map_err(menu_error)
}

fn add_item(
    menu: HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: u32,
    text: &str,
) -> Result<(), BridgeError> {
    let wide = wide_string(text);
    // SAFETY: `menu` is a live menu of this thread, `wide` is zero-ended and
    // lives through the call.
    unsafe { AppendMenuW(menu, flags, id as usize, PCWSTR(wide.as_ptr())) }.map_err(menu_error)
}

fn add_separator(menu: HMENU) -> Result<(), BridgeError> {
    // SAFETY: `menu` is live; a separator ignores its text and id.
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null())) }.map_err(menu_error)
}

fn add_submenu(bar: HMENU, title: &str, menu: HMENU) -> Result<(), BridgeError> {
    let wide = wide_string(title);
    // SAFETY: `bar` and `menu` are live menus of this thread; the popup handle
    // is passed as the item's id, as `MF_POPUP` documents; `wide` outlives it.
    unsafe { AppendMenuW(bar, MF_POPUP, menu.0 as usize, PCWSTR(wide.as_ptr())) }
        .map_err(menu_error)
}

/// Registers one window class of this process, tolerating it already being
/// registered (the second time a class is used, for instance).
fn ensure_class(
    name: PCWSTR,
    procedure: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    instance: HINSTANCE,
) -> Result<(), BridgeError> {
    let class = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(procedure),
        hInstance: instance,
        lpszClassName: name,
        ..Default::default()
    };
    // SAFETY: `class` is a live description whose strings outlive the call.
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        // SAFETY: reads this thread's last error directly after `RegisterClassW`.
        let error = unsafe { GetLastError() };
        if error.0 != ERROR_CLASS_ALREADY_EXISTS.0 {
            return Err(BridgeError::Failed(format!(
                "a viewer window class could not be registered: {error:?}"
            )));
        }
    }
    Ok(())
}

/// The bridge-owned viewer window's procedure. It keeps the plugin's window
/// filling the client area, queues menu commands and close requests for the
/// viewer thread, and reports that the user finished moving the window.
unsafe extern "system" fn viewer_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            if !queue_ui(UiEvent::Close) {
                // No viewer thread is listening: nothing to close cleanly.
                // SAFETY: only this window, on the thread that made it, is
                // destroyed.
                let _ = unsafe { DestroyWindow(hwnd) };
            }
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
        WM_COMMAND => {
            let id = (wparam.0 as u32) & 0xFFFF;
            queue_ui(UiEvent::Command(id));
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            queue_ui(UiEvent::Geometry);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        // SAFETY: ordinary default handling for every message we do not handle.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// The find popup's procedure: closing it is all it has to do; its Enter and
/// Esc are taken in `pump_messages` before the field sees them.
unsafe extern "system" fn search_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            // SAFETY: only the popup on this thread is destroyed.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        // SAFETY: ordinary default handling for the rest.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// The viewer thread: loads the plugin, then opens windows on request and
/// drains the message queue of the windows it made.
fn viewer_thread(
    dll: String,
    ini_name: String,
    writer: Arc<Mutex<PipeWriter>>,
    ready: Sender<Result<ViewerReady, BridgeError>>,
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
    let preview_bitmap = plugin.list_get_preview_bitmap_w.is_some();
    if ready
        .send(Ok(ViewerReady {
            detect,
            preview_bitmap,
        }))
        .is_err()
    {
        return;
    }
    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();
    *lock(&UI_QUEUE) = Some(ui_tx);
    // The low-level keyboard hook is installed on this thread (the one that
    // owns the viewer windows) and removed before the thread ends. A global
    // hook is only consulted while our own window is in front, see
    // `keyboard_hook`; when it cannot be installed the message pump falls
    // back to taking the same keys from this thread's queue.
    let hook = {
        // SAFETY: a plain module-handle query for this process.
        match unsafe { GetModuleHandleW(None) } {
            // SAFETY: the procedure is this module's `keyboard_hook`, the
            // module handle outlives the hook, and thread id 0 makes it a
            // global low-level hook called back on this thread.
            Ok(instance) => unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(keyboard_hook),
                    Some(HINSTANCE(instance.0)),
                    0,
                )
            }
            .ok(),
            Err(_) => None,
        }
    };
    if hook.is_none() {
        eprintln!("luma-tcbridge: the viewer keyboard hook could not be installed");
    }
    let mut viewer = Viewer {
        plugin,
        writer,
        ui_rx,
        hook,
        entries: Vec::new(),
        labels: english_labels(),
        show_flags: 0,
        window: None,
        search: None,
    };
    loop {
        pump_messages(&mut viewer);
        loop {
            match viewer.ui_rx.try_recv() {
                Ok(UiEvent::Close) => viewer.close(),
                Ok(UiEvent::Command(id)) => viewer.run_command(id),
                Ok(UiEvent::Geometry) => viewer.emit_bounds(),
                Err(_) => break,
            }
        }
        match commands.try_recv() {
            Ok(Command::Open { request, reply }) => {
                let outcome = viewer.open(request);
                let _ = reply.send(outcome);
            }
            Ok(Command::Close { reply }) => {
                viewer.close();
                let _ = reply.send(Ok(()));
            }
            Ok(Command::Thumbnail {
                file,
                width,
                height,
                reply,
            }) => {
                // Runs on the viewer thread beside the window's message pump:
                // a plugin's thumbnail may take a moment, and it must not
                // hold up the call thread (or the window) while it does.
                let outcome = make_thumbnail(&viewer.plugin, &file, width, height);
                let _ = reply.send(outcome);
            }
            Ok(Command::Quit { reply }) => {
                viewer.close();
                let _ = reply.send(());
                break;
            }
            Err(TryRecvError::Empty) => thread::sleep(IDLE_SLEEP),
            Err(TryRecvError::Disconnected) => {
                viewer.close();
                break;
            }
        }
    }
    SEARCH_OPEN.store(false, Ordering::SeqCst);
    ABOUT_OPEN.store(false, Ordering::SeqCst);
    *lock(&UI_QUEUE) = None;
    if let Some(hook) = viewer.hook.take() {
        // SAFETY: the hook handle came from `SetWindowsHookExW` above on
        // this thread and is released once, before the thread returns.
        if let Err(error) = unsafe { UnhookWindowsHookEx(hook) } {
            eprintln!("luma-tcbridge: the viewer keyboard hook could not be removed: {error}");
        }
    }
}
