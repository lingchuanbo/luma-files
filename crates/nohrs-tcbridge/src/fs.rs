//! The file system plugin (WFX) side of the bridge: one Total Commander file
//! system plugin loaded in this process, listing directories over its
//! `FsFindFirstW` / `FsFindNextW` / `FsFindClose` functions (design §8,
//! P3-a).
//!
//! Only the read side is here: loading a plugin, initialising it with the
//! bridge's callbacks (`FsInitW`, `FsSetDefaultParams`), asking for its root
//! name (`FsGetDefRootName`) and listing one directory at a time. File
//! transfers, deleting, `FsExecuteFile` and credentials arrive in later P3
//! steps; for now the plugin is loaded in the bridge's call thread, the same
//! thread that runs every other plugin call, as the SDK asks.
//!
//! Paths passed to [`FsPlugin::list`] are the plugin's own: `\` is its root and
//! `\Sub` a subdirectory. The plugin's root name (what the user sees in the
//! list of plugins) is not part of a path — that is the SDK's rule, and the
//! host strips it before calling here.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use nohrs_tcbridge_proto::{
    BridgeError, Event, Frame, FrameKind, FsContentValue, FsEntry, FsExecuteResult, FsField,
    FsFieldKind, pipe::PipeWriter, write_frame,
};
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, FreeLibrary, GetLastError, HMODULE};
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HGDIOBJ};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LoadLibraryExW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::{PCSTR, PCWSTR};

use crate::fs_sdk::{
    FS_BITMAP_CACHE, FS_BITMAP_EXTRACTED, FS_EXEC_OK, FS_EXEC_SYMLINK, FS_EXEC_YOURSELF,
    FS_ICON_DELAYED, FS_ICON_EXTRACTED, FS_ICON_EXTRACTED_DESTROY, FS_ICONFLAG_BACKGROUND,
    FS_ICONFLAG_SMALL, FT_BOOLEAN, FT_DATE, FT_DATETIME, FT_DELAYED, FT_FIELDEMPTY, FT_FILEERROR,
    FT_FULLTEXT, FT_MULTIPLECHOICE, FT_NOMOREFIELDS, FT_NOSUCHFIELD, FT_NUMERIC_32, FT_NUMERIC_64,
    FT_NUMERIC_FLOATING, FT_ONDEMAND, FT_STRING, FT_STRINGW, FT_TIME, FindFileDataW,
    FsDefaultParamStruct, INTERFACE_VERSION, MAX_PATH,
};

/// The most entries one listing may return. A plugin that never stops handing
/// out `FsFindNextW` entries is cut off here instead of filling memory.
const MAX_ENTRIES: usize = 100_000;

/// `int __stdcall FsInitW(int PluginNr, tProgressProcW, tLogProcW, tRequestProcW)`
type FsInitW = unsafe extern "system" fn(c_int, ProgressProcW, LogProcW, RequestProcW) -> c_int;
/// `int __stdcall tProgressProcW(int PluginNr, WCHAR* SourceName, WCHAR* TargetName, int PercentDone)`
type ProgressProcW = unsafe extern "system" fn(c_int, *mut u16, *mut u16, c_int) -> c_int;
/// `void __stdcall tLogProcW(int PluginNr, int MsgType, WCHAR* LogString)`
type LogProcW = unsafe extern "system" fn(c_int, c_int, *mut u16);
/// `BOOL __stdcall tRequestProcW(int PluginNr, int RequestType, WCHAR* CustomTitle, WCHAR* CustomText, WCHAR* ReturnedText, int maxlen)`
type RequestProcW =
    unsafe extern "system" fn(c_int, c_int, *mut u16, *mut u16, *mut u16, c_int) -> i32;
/// `void __stdcall FsSetDefaultParams(FsDefaultParamStruct* dps)`
type FsSetDefaultParams = unsafe extern "system" fn(*mut FsDefaultParamStruct);
/// `void __stdcall FsGetDefRootName(char* DefRootName, int maxlen)`
type FsGetDefRootName = unsafe extern "system" fn(*mut c_char, c_int);
/// `HANDLE __stdcall FsFindFirstW(WCHAR* Path, WIN32_FIND_DATAW* FindData)`
type FsFindFirstW = unsafe extern "system" fn(*mut u16, *mut FindFileDataW) -> *mut c_void;
/// `BOOL __stdcall FsFindNextW(HANDLE Hdl, WIN32_FIND_DATAW* FindData)`
type FsFindNextW = unsafe extern "system" fn(*mut c_void, *mut FindFileDataW) -> i32;
/// `int __stdcall FsFindClose(HANDLE Hdl)`
type FsFindClose = unsafe extern "system" fn(*mut c_void) -> c_int;
/// `BOOL __stdcall FsMkDirW(WCHAR* Path)`
type FsMkDirW = unsafe extern "system" fn(*mut u16) -> i32;
/// `int __stdcall FsExecuteFileW(HWND MainWin, WCHAR* RemoteName, WCHAR* Verb)`
type FsExecuteFileW = unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> c_int;
/// `int __stdcall FsRenMovFileW(WCHAR* OldName, WCHAR* NewName, BOOL Move, BOOL OverWrite, RemoteInfoStruct* ri)`
type FsRenMovFileW = unsafe extern "system" fn(*mut u16, *mut u16, i32, i32, *mut c_void) -> c_int;
/// `int __stdcall FsGetFileW(WCHAR* RemoteName, WCHAR* LocalName, int CopyFlags, RemoteInfoStruct* ri)`
type FsGetFileW = unsafe extern "system" fn(*mut u16, *mut u16, c_int, *mut c_void) -> c_int;
/// `int __stdcall FsPutFileW(WCHAR* LocalName, WCHAR* RemoteName, int CopyFlags)`
type FsPutFileW = unsafe extern "system" fn(*mut u16, *mut u16, c_int) -> c_int;
/// `BOOL __stdcall FsDeleteFileW(WCHAR* RemoteName)`
type FsDeleteFileW = unsafe extern "system" fn(*mut u16) -> i32;
/// `BOOL __stdcall FsRemoveDirW(WCHAR* RemoteName)`
type FsRemoveDirW = unsafe extern "system" fn(*mut u16) -> i32;
/// `BOOL __stdcall FsDisconnectW(WCHAR* DisconnectRoot)`
type FsDisconnectW = unsafe extern "system" fn(*mut u16) -> i32;
/// `BOOL __stdcall FsSetAttrW(WCHAR* RemoteName, int NewAttr)`
type FsSetAttrW = unsafe extern "system" fn(*mut u16, c_int) -> i32;
/// `BOOL __stdcall FsSetTimeW(WCHAR* RemoteName, FILETIME* CreationTime, FILETIME* LastAccessTime, FILETIME* LastWriteTime)`
type FsSetTimeW = unsafe extern "system" fn(*mut u16, *mut u64, *mut u64, *mut u64) -> i32;
/// `void __stdcall FsStatusInfoW(WCHAR* RemoteDir, int InfoStartEnd, int InfoOperation)`
type FsStatusInfoW = unsafe extern "system" fn(*mut u16, c_int, c_int);
/// `int __stdcall FsGetPreviewBitmapW(WCHAR* RemoteName, int width, int height, HBITMAP* ReturnedBitmap)`
type FsGetPreviewBitmapW =
    unsafe extern "system" fn(*mut u16, c_int, c_int, *mut *mut c_void) -> c_int;
/// `int __stdcall FsExtractCustomIconW(WCHAR* RemoteName, int ExtractFlags, HICON* TheIcon)`
type FsExtractCustomIconW = unsafe extern "system" fn(*mut u16, c_int, *mut *mut c_void) -> c_int;
/// `int __stdcall FsContentGetSupportedField(int FieldIndex, char* FieldName, char* Units, int maxlen)`
type FsContentGetSupportedField =
    unsafe extern "system" fn(c_int, *mut c_char, *mut c_char, c_int) -> c_int;
/// `int __stdcall FsContentGetValueW(WCHAR* FileName, int FieldIndex, int UnitIndex, void* FieldValue, int maxlen, int flags)`
type FsContentGetValueW =
    unsafe extern "system" fn(*mut u16, c_int, c_int, *mut c_void, c_int, c_int) -> c_int;
/// `int __stdcall FsGetBackgroundFlags(void)`
type FsGetBackgroundFlags = unsafe extern "system" fn() -> c_int;
/// `void __stdcall FsContentPluginUnloading(void)`
type FsContentPluginUnloading = unsafe extern "system" fn();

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

/// The callbacks the SDK passes to `FsInitW`. The bridge has no UI to offer:
/// log lines are ignored for now and a request for input is answered "no", so
/// a plugin that insists on asking the user something fails its call with an
/// error instead of hanging. Progress is forwarded to the host as
/// [`Event::FsProgress`] (the callback always says "carry on": cancelling a
/// transfer ends its bridge instead).
static PROGRESS_SINK: OnceLock<Mutex<Option<Arc<Mutex<PipeWriter>>>>> = OnceLock::new();

/// Where the progress callback writes its [`Event::FsProgress`] frames; set
/// when `LoadFs` has a bridge connection to send them over.
pub(crate) fn set_progress_sink(writer: Option<Arc<Mutex<PipeWriter>>>) {
    let sink = PROGRESS_SINK.get_or_init(|| Mutex::new(None));
    if let Ok(mut sink) = sink.lock() {
        *sink = writer;
    }
}
///
/// # Safety
///
/// Called by the plugin with the arguments the SDK gives; the pointers are
/// only read by the plugin, never used here.
unsafe extern "system" fn progress(
    _plugin_nr: c_int,
    source: *mut u16,
    target: *mut u16,
    percent_done: c_int,
) -> c_int {
    let text = |pointer: *mut u16| -> String {
        if pointer.is_null() {
            return String::new();
        }
        let mut length = 0_usize;
        // SAFETY: the SDK says the argument is a zero-ended string that lives
        // for the call; stop at the terminator, at most 32k units.
        while length < 32_768 && unsafe { *pointer.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the units up to the terminator (or the cap) were read above.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) })
    };
    let source = text(source);
    let target = text(target);
    if let Some(sink) = PROGRESS_SINK.get()
        && let Ok(sink) = sink.lock()
        && let Some(writer) = sink.as_ref()
        && let Ok(frame) = Frame::from_json(
            FrameKind::Event,
            0,
            &Event::FsProgress {
                source,
                target,
                percent: percent_done,
            },
        )
        && let Ok(mut out) = writer.lock()
    {
        let _ = write_frame(&mut *out, &frame);
    }
    0
}

/// # Safety
///
/// Called by the plugin with the arguments the SDK gives; the text is not read.
unsafe extern "system" fn log(_plugin_nr: c_int, _msg_type: c_int, _text: *mut u16) {}

/// # Safety
///
/// Called by the plugin with the arguments the SDK gives; the buffers are not
/// touched (the answer is always "no").
unsafe extern "system" fn request(
    _plugin_nr: c_int,
    _request_type: c_int,
    _title: *mut u16,
    _text: *mut u16,
    _returned: *mut u16,
    _maxlen: c_int,
) -> i32 {
    0
}

fn invalid_handle() -> *mut c_void {
    (-1_isize) as *mut c_void
}

/// One Total Commander file system plugin (WFX), loaded in the bridge.
pub(crate) struct FsPlugin {
    _module: Module,
    fs_find_first_w: FsFindFirstW,
    fs_find_next_w: FsFindNextW,
    fs_find_close: FsFindClose,
    fs_mkdir_w: Option<FsMkDirW>,
    fs_execute_w: Option<FsExecuteFileW>,
    fs_renmov_w: Option<FsRenMovFileW>,
    fs_getfile_w: Option<FsGetFileW>,
    fs_putfile_w: Option<FsPutFileW>,
    fs_deletefile_w: Option<FsDeleteFileW>,
    fs_removedir_w: Option<FsRemoveDirW>,
    fs_disconnect_w: Option<FsDisconnectW>,
    fs_setattr_w: Option<FsSetAttrW>,
    fs_settime_w: Option<FsSetTimeW>,
    fs_statusinfo_w: Option<FsStatusInfoW>,
    fs_getpreviewbitmap_w: Option<FsGetPreviewBitmapW>,
    fs_extract_custom_icon_w: Option<FsExtractCustomIconW>,
    fs_content_get_supported_field: Option<FsContentGetSupportedField>,
    fs_content_get_value_w: Option<FsContentGetValueW>,
    fs_content_unloading: Option<FsContentPluginUnloading>,
    background_flags: u32,
    root_name: String,
}

impl Drop for FsPlugin {
    fn drop(&mut self) {
        // The SDK asks for this before the module is let go when a plugin
        // with content columns is unloaded.
        if let Some(unloading) = self.fs_content_unloading {
            // SAFETY: `unloading` is this plugin's exported `void __stdcall
            // FsContentPluginUnloading(void)`; the module is still loaded.
            unsafe { unloading() };
        }
    }
}

impl FsPlugin {
    /// Loads the file system plugin at `dll`, runs `FsInitW` with the bridge's
    /// callbacks, passes the settings folder through `FsSetDefaultParams` and
    /// reads the plugin's suggested root name (`FsGetDefRootName`).
    pub(crate) fn load(dll: &str, ini_name: &str) -> Result<Self, BridgeError> {
        if !Path::new(dll).is_absolute() {
            return Err(BridgeError::BadRequest(format!(
                "{dll} is not a full path, and a plugin has to be loaded by its full path"
            )));
        }
        let path = wide_string(dll);
        // SAFETY: `path` is zero-ended and absolute, as checked above. The two
        // flags keep the working directory and `PATH` out of the search.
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
        #[allow(clippy::type_complexity)]
        let exports = unsafe {
            (
                export::<FsInitW>(module.0, b"FsInitW\0"),
                export::<unsafe extern "system" fn() -> c_int>(module.0, b"FsInit\0"),
                export::<FsSetDefaultParams>(module.0, b"FsSetDefaultParams\0"),
                export::<FsGetDefRootName>(module.0, b"FsGetDefRootName\0"),
                export::<FsFindFirstW>(module.0, b"FsFindFirstW\0"),
                export::<unsafe extern "system" fn() -> c_int>(module.0, b"FsFindFirst\0"),
                export::<FsFindNextW>(module.0, b"FsFindNextW\0"),
                export::<FsFindClose>(module.0, b"FsFindClose\0"),
                export::<FsMkDirW>(module.0, b"FsMkDirW\0"),
                export::<FsExecuteFileW>(module.0, b"FsExecuteFileW\0"),
                export::<FsRenMovFileW>(module.0, b"FsRenMovFileW\0"),
                export::<FsGetFileW>(module.0, b"FsGetFileW\0"),
                export::<FsPutFileW>(module.0, b"FsPutFileW\0"),
                export::<FsDeleteFileW>(module.0, b"FsDeleteFileW\0"),
                export::<FsRemoveDirW>(module.0, b"FsRemoveDirW\0"),
                export::<FsDisconnectW>(module.0, b"FsDisconnectW\0"),
                export::<FsSetAttrW>(module.0, b"FsSetAttrW\0"),
                export::<FsSetTimeW>(module.0, b"FsSetTimeW\0"),
                export::<FsStatusInfoW>(module.0, b"FsStatusInfoW\0"),
                export::<FsGetPreviewBitmapW>(module.0, b"FsGetPreviewBitmapW\0"),
                export::<FsExtractCustomIconW>(module.0, b"FsExtractCustomIconW\0"),
                export::<FsContentGetSupportedField>(module.0, b"FsContentGetSupportedField\0"),
                export::<FsContentGetValueW>(module.0, b"FsContentGetValueW\0"),
                export::<FsContentPluginUnloading>(module.0, b"FsContentPluginUnloading\0"),
                export::<FsGetBackgroundFlags>(module.0, b"FsGetBackgroundFlags\0"),
            )
        };
        let (
            init_w,
            init_ansi,
            set_defaults,
            get_root,
            find_first_w,
            find_first_ansi,
            find_next_w,
            find_close,
            fs_mkdir_w,
            fs_execute_w,
            fs_renmov_w,
            fs_getfile_w,
            fs_putfile_w,
            fs_deletefile_w,
            fs_removedir_w,
            fs_disconnect_w,
            fs_setattr_w,
            fs_settime_w,
            fs_statusinfo_w,
            fs_getpreviewbitmap_w,
            fs_extract_custom_icon_w,
            fs_content_get_supported_field,
            fs_content_get_value_w,
            fs_content_unloading,
            fs_get_background_flags,
        ) = exports;
        let Some(init_w) = init_w else {
            return Err(if init_ansi.is_some() {
                BridgeError::FileSystemAnsiOnly
            } else {
                BridgeError::NotAFileSystemPlugin
            });
        };
        let (Some(find_first_w), Some(find_next_w), Some(find_close)) =
            (find_first_w, find_next_w, find_close)
        else {
            return Err(if find_first_ansi.is_some() && find_first_w.is_none() {
                BridgeError::FileSystemAnsiOnly
            } else {
                BridgeError::NotAFileSystemPlugin
            });
        };

        // `PluginNr` is what the plugin echoes to our callbacks; the bridge
        // hosts one plugin per process, so zero is as good as any number.
        // SAFETY: the three callbacks are this module's functions with the
        // SDK's signatures, and they outlive the plugin.
        let initialised = unsafe { init_w(0, progress, log, request) };
        if initialised != 0 {
            return Err(BridgeError::Failed(format!(
                "the file system plugin's FsInitW failed ({initialised})"
            )));
        }
        if let Some(set) = set_defaults {
            let (high, low) = INTERFACE_VERSION;
            let mut parameters = FsDefaultParamStruct::for_version(high, low, Path::new(ini_name));
            // SAFETY: `parameters` is a live struct of the layout the SDK
            // declares and stays in place for the whole call; the SDK says
            // `FsSetDefaultParams` comes immediately after `FsInit`.
            unsafe { set(&mut parameters) };
        }
        let root_name = match get_root {
            Some(get) => {
                let mut buffer = [0_i8; MAX_PATH];
                // SAFETY: `buffer` is writable for the length the call is
                // told about; the plugin writes a zero-ended ANSI string.
                unsafe { get(buffer.as_mut_ptr(), MAX_PATH as c_int) };
                // SAFETY: the plugin was given the buffer's length; take the
                // string up to its closing zero, at most the whole buffer.
                let bytes = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_bytes();
                String::from_utf8_lossy(bytes).trim().to_string()
            }
            None => String::new(),
        };
        let root_name = if root_name.is_empty() {
            // The SDK: a plugin without `FsGetDefRootName` gets the DLL's name
            // without its extension as its root.
            Path::new(dll)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("plugin")
                .to_owned()
        } else {
            root_name
        };
        // SAFETY: `FsGetBackgroundFlags` takes nothing and only reads the
        // plugin's own state, which `FsInitW` has just set up.
        let background_flags = fs_get_background_flags
            .map(|get| {
                // SAFETY: `FsGetBackgroundFlags` takes nothing and only reads
                // the plugin's own state, which `FsInitW` has just set up.
                unsafe { get() as u32 }
            })
            .unwrap_or(0);

        Ok(Self {
            _module: module,
            fs_find_first_w: find_first_w,
            fs_find_next_w: find_next_w,
            fs_find_close: find_close,
            fs_mkdir_w,
            fs_execute_w,
            fs_renmov_w,
            fs_getfile_w,
            fs_putfile_w,
            fs_deletefile_w,
            fs_removedir_w,
            fs_disconnect_w,
            fs_setattr_w,
            fs_settime_w,
            fs_statusinfo_w,
            fs_getpreviewbitmap_w,
            fs_extract_custom_icon_w,
            fs_content_get_supported_field,
            fs_content_get_value_w,
            fs_content_unloading,
            background_flags,
            root_name,
        })
    }

    /// The root name the plugin suggests (`FsGetDefRootName`), or its DLL's
    /// stem when it exports none or writes an empty name.
    pub(crate) fn root_name(&self) -> &str {
        &self.root_name
    }

    /// `FsGetBackgroundFlags`: the SDK's `BG_*` bits (0 when absent).
    pub(crate) fn background_flags(&self) -> u32 {
        self.background_flags
    }

    /// Lists one directory of the plugin: `\` for its root, `\Sub` for a
    /// subdirectory (the root name is not part of the path, as the SDK says).
    ///
    /// An empty directory comes back as an empty list: the SDK has
    /// `FsFindFirstW` return `INVALID_HANDLE_VALUE` with
    /// `ERROR_NO_MORE_FILES` for that case, which is not an error.
    pub(crate) fn list(&self, path: &str) -> Result<Vec<FsEntry>, BridgeError> {
        if !path.starts_with('\\') {
            return Err(BridgeError::BadRequest(format!(
                "a file system plugin path has to start with a backslash, not {path:?}"
            )));
        }
        let wide = wide_string(path);
        let mut data = FindFileDataW::default();
        // SAFETY: `wide` is zero-ended and lives through the call; `data` is a
        // live WIN32_FIND_DATAW of the layout the SDK expects. Runs on the
        // call thread, the same thread that ran FsInitW.
        let handle = unsafe { (self.fs_find_first_w)(wide.as_ptr() as *mut u16, &mut data) };
        if handle == invalid_handle() {
            // SAFETY: reads the error set by the call immediately above.
            let error = unsafe { GetLastError() };
            if error.0 == ERROR_NO_MORE_FILES.0 {
                return Ok(Vec::new());
            }
            return Err(BridgeError::Failed(format!(
                "the file system plugin could not list {path:?}: {error:?}"
            )));
        }
        let mut entries = Vec::new();
        loop {
            if let Some(entry) = entry_from_find_data(&data) {
                entries.push(entry);
            }
            if entries.len() >= MAX_ENTRIES {
                // SAFETY: `handle` came from `FsFindFirstW` above and is
                // closed once, as the SDK requires.
                let _ = unsafe { (self.fs_find_close)(handle) };
                return Err(BridgeError::Failed(format!(
                    "the file system plugin listed more than {MAX_ENTRIES} entries in {path:?}"
                )));
            }
            data = FindFileDataW::default();
            // SAFETY: `handle` is a live search handle from `FsFindFirstW`;
            // `data` is a live WIN32_FIND_DATAW the call fills.
            let more = unsafe { (self.fs_find_next_w)(handle, &mut data) };
            if more == 0 {
                break;
            }
        }
        // SAFETY: `handle` came from `FsFindFirstW` above and is closed once;
        // closing it is required even after the last entry was returned.
        let _ = unsafe { (self.fs_find_close)(handle) };
        Ok(entries)
    }

    /// Tells the plugin a batch starts or ends (`FsStatusInfoW`); a plugin
    /// without the export simply hears nothing.
    pub(crate) fn status(&self, path: &str, start: bool, operation: i32) {
        if let Some(status) = self.fs_statusinfo_w {
            let wide = wide_string(path);
            // SAFETY: `wide` is a zero-ended UTF-16 path alive through the
            // call; `FsStatusInfoW` only reads it.
            unsafe {
                status(
                    wide.as_ptr() as *mut u16,
                    if start {
                        crate::fs_sdk::FS_STATUS_START
                    } else {
                        crate::fs_sdk::FS_STATUS_END
                    },
                    operation,
                )
            };
        }
    }

    /// `FsGetFileW`: copies a plugin file to a local path. Returns the
    /// plugin's `FS_FILE_*` code.
    pub(crate) fn get_file(
        &self,
        remote: &str,
        local: &str,
        flags: i32,
    ) -> Result<i32, BridgeError> {
        let get = required(self.fs_getfile_w, "FsGetFileW")?;
        check_plugin_path(remote)?;
        if !Path::new(local).is_absolute() {
            return Err(BridgeError::BadRequest(format!(
                "the local path {local:?} has to be absolute"
            )));
        }
        self.status(remote, true, crate::fs_sdk::FS_STATUS_OP_GET_SINGLE);
        let mut remote_wide = wide_string(remote);
        let local_wide = wide_string(local);
        // SAFETY: both buffers are zero-ended UTF-16 strings alive for the
        // call; `ri` is optional in the SDK and null is allowed. The plugin
        // may rewrite the local name inside `local_wide`'s buffer.
        let code = unsafe {
            get(
                remote_wide.as_mut_ptr(),
                local_wide.as_ptr() as *mut u16,
                flags,
                std::ptr::null_mut(),
            )
        };
        self.status(remote, false, crate::fs_sdk::FS_STATUS_OP_GET_SINGLE);
        Ok(code)
    }

    /// `FsPutFileW`: copies a local file into the plugin. Returns the
    /// plugin's `FS_FILE_*` code.
    pub(crate) fn put_file(
        &self,
        local: &str,
        remote: &str,
        flags: i32,
    ) -> Result<i32, BridgeError> {
        let put = required(self.fs_putfile_w, "FsPutFileW")?;
        check_plugin_path(remote)?;
        if !Path::new(local).is_absolute() {
            return Err(BridgeError::BadRequest(format!(
                "the local path {local:?} has to be absolute"
            )));
        }
        self.status(remote, true, crate::fs_sdk::FS_STATUS_OP_PUT_SINGLE);
        let local_wide = wide_string(local);
        let mut remote_wide = wide_string(remote);
        // SAFETY: both arguments are zero-ended UTF-16 strings alive through
        // the call; `CopyFlags` is passed through as the SDK defines it.
        let code = unsafe {
            put(
                local_wide.as_ptr() as *mut u16,
                remote_wide.as_mut_ptr(),
                flags,
            )
        };
        self.status(remote, false, crate::fs_sdk::FS_STATUS_OP_PUT_SINGLE);
        Ok(code)
    }

    /// `FsRenMovFileW`: copies or moves a file or folder inside the plugin.
    /// Returns the plugin's `FS_FILE_*` code.
    pub(crate) fn ren_mov(
        &self,
        old: &str,
        new: &str,
        move_it: bool,
        overwrite: bool,
    ) -> Result<i32, BridgeError> {
        let rename = required(self.fs_renmov_w, "FsRenMovFileW")?;
        check_plugin_path(old)?;
        check_plugin_path(new)?;
        self.status(old, true, crate::fs_sdk::FS_STATUS_OP_RENMOV_SINGLE);
        let mut old_wide = wide_string(old);
        let mut new_wide = wide_string(new);
        // SAFETY: both names are zero-ended UTF-16 strings alive for the
        // call; `ri` is optional and null is allowed.
        let code = unsafe {
            rename(
                old_wide.as_mut_ptr(),
                new_wide.as_mut_ptr(),
                i32::from(move_it),
                i32::from(overwrite),
                std::ptr::null_mut(),
            )
        };
        self.status(old, false, crate::fs_sdk::FS_STATUS_OP_RENMOV_SINGLE);
        Ok(code)
    }

    /// `FsMkDirW`: creates one directory.
    pub(crate) fn mkdir(&self, path: &str) -> Result<bool, BridgeError> {
        let make = required(self.fs_mkdir_w, "FsMkDirW")?;
        check_plugin_path(path)?;
        self.status(path, true, crate::fs_sdk::FS_STATUS_OP_MKDIR);
        let mut wide = wide_string(path);
        // SAFETY: `wide` is a zero-ended UTF-16 path alive for the call.
        let ok = unsafe { make(wide.as_mut_ptr()) } != 0;
        self.status(path, false, crate::fs_sdk::FS_STATUS_OP_MKDIR);
        Ok(ok)
    }

    /// `FsDeleteFileW`: deletes one file.
    pub(crate) fn delete_file(&self, path: &str) -> Result<bool, BridgeError> {
        let delete = required(self.fs_deletefile_w, "FsDeleteFileW")?;
        check_plugin_path(path)?;
        self.status(path, true, crate::fs_sdk::FS_STATUS_OP_DELETE);
        let mut wide = wide_string(path);
        // SAFETY: `wide` is a zero-ended UTF-16 path alive for the call.
        let ok = unsafe { delete(wide.as_mut_ptr()) } != 0;
        self.status(path, false, crate::fs_sdk::FS_STATUS_OP_DELETE);
        Ok(ok)
    }

    /// `FsRemoveDirW`: removes one empty directory.
    pub(crate) fn remove_dir(&self, path: &str) -> Result<bool, BridgeError> {
        let remove = required(self.fs_removedir_w, "FsRemoveDirW")?;
        check_plugin_path(path)?;
        self.status(path, true, crate::fs_sdk::FS_STATUS_OP_DELETE);
        let mut wide = wide_string(path);
        // SAFETY: `wide` is a zero-ended UTF-16 path alive for the call.
        let ok = unsafe { remove(wide.as_mut_ptr()) } != 0;
        self.status(path, false, crate::fs_sdk::FS_STATUS_OP_DELETE);
        Ok(ok)
    }

    /// `FsExecuteFileW`: hands a file (or a verb on the root) to the plugin.
    /// Returns what the host is to do next: nothing, download-and-open
    /// locally, or go to the path the plugin wrote back.
    pub(crate) fn execute(&self, path: &str, verb: &str) -> Result<FsExecuteResult, BridgeError> {
        let execute = required(self.fs_execute_w, "FsExecuteFileW")?;
        if !path.starts_with('\\') {
            return Err(BridgeError::BadRequest(format!(
                "a file system plugin path has to start with a backslash, not {path:?}"
            )));
        }
        self.status(path, true, crate::fs_sdk::FS_STATUS_OP_EXEC);
        // The SDK lets the plugin write a link target (up to MAX_PATH-1
        // characters) back into RemoteName, so the buffer is roomy and
        // zero-ended.
        let mut remote = vec![0_u16; 1024];
        let units: Vec<u16> = path.encode_utf16().take(1023).collect();
        remote[..units.len()].copy_from_slice(&units);
        let verb_wide = wide_string(verb);
        // SAFETY: `remote` is writable for 1024 UTF-16 units and zero-ended;
        // `verb_wide` is zero-ended; `MainWin` is unused by the callers this
        // bridge supports and null is allowed.
        let code = unsafe {
            execute(
                std::ptr::null_mut(),
                remote.as_mut_ptr(),
                verb_wide.as_ptr() as *mut u16,
            )
        };
        self.status(path, false, crate::fs_sdk::FS_STATUS_OP_EXEC);
        match code {
            FS_EXEC_OK => Ok(FsExecuteResult::Done),
            FS_EXEC_YOURSELF => Ok(FsExecuteResult::OpenLocally),
            FS_EXEC_SYMLINK => {
                let length = remote
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(remote.len());
                let target = String::from_utf16_lossy(&remote[..length]);
                if target.is_empty() {
                    return Err(BridgeError::Failed(
                        "FsExecuteFileW answered FS_EXEC_SYMLINK without a target".into(),
                    ));
                }
                Ok(FsExecuteResult::Navigate(target))
            }
            other => Err(BridgeError::Failed(format!(
                "FsExecuteFileW could not execute {path:?}: code {other}"
            ))),
        }
    }

    /// `FsGetPreviewBitmapW`: asks the plugin for a preview bitmap of a file
    /// or directory. `Ok(None)` when the plugin has no bitmap for it.
    #[allow(clippy::type_complexity)]
    pub(crate) fn preview_bitmap(
        &self,
        path: &str,
        width: i32,
        height: i32,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, BridgeError> {
        let get = required(self.fs_getpreviewbitmap_w, "FsGetPreviewBitmapW")?;
        if !path.starts_with('\\') {
            return Err(BridgeError::BadRequest(format!(
                "a file system plugin path has to start with a backslash, not {path:?}"
            )));
        }
        let width = width.clamp(16, 1024);
        let height = height.clamp(16, 1024);
        let mut wide = wide_string(path);
        let mut returned: *mut c_void = std::ptr::null_mut();
        // SAFETY: `wide` is zero-ended; `returned` is a live out pointer the
        // call writes the HBITMAP into.
        let code = unsafe { get(wide.as_mut_ptr(), width, height, &mut returned) };
        let kind = code & !FS_BITMAP_CACHE;
        if returned.is_null() {
            return Ok(None);
        }
        let bitmap = HBITMAP(returned);
        let pixels = crate::viewer::bitmap_pixels(bitmap);
        // SAFETY: the bitmap came from the plugin for this call; the SDK says
        // the caller destroys an `FS_BITMAP_EXTRACTED` bitmap.
        let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
        if kind == FS_BITMAP_EXTRACTED {
            match pixels {
                Some(pixels) => Ok(Some(pixels)),
                None => Err(BridgeError::Failed(
                    "FsGetPreviewBitmapW returned a bitmap that could not be read".into(),
                )),
            }
        } else {
            // EXTRACT_YOURSELF and its variants would have the plugin hand
            // over a local file path; not used by the plugins here.
            Ok(None)
        }
    }

    /// `FsExtractCustomIconW`: the plugin's own icon for a file or folder,
    /// already decoded to top-down BGRA. `Ok(None)` when the plugin has none
    /// for it (`FS_ICON_USEDEFAULT`), wants it asked again later
    /// (`FS_ICON_DELAYED`) or returns something that is not an icon.
    ///
    /// Ownership follows the SDK: an `FS_ICON_EXTRACTED` handle stays the
    /// plugin's and is never destroyed here; an `FS_ICON_EXTRACTED_DESTROY`
    /// handle is destroyed after its pixels have been read.
    #[allow(clippy::type_complexity)]
    pub(crate) fn extract_icon(
        &self,
        path: &str,
        small: bool,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, BridgeError> {
        let extract = required(self.fs_extract_custom_icon_w, "FsExtractCustomIconW")?;
        if !path.starts_with('\\') {
            return Err(BridgeError::BadRequest(format!(
                "a file system plugin path has to start with a backslash, not {path:?}"
            )));
        }
        let mut wide = wide_string(path);
        let mut returned: *mut c_void = std::ptr::null_mut();
        let flags = if small { FS_ICONFLAG_SMALL } else { 0 };
        // SAFETY: `wide` is zero-ended; `returned` is a live out slot for the
        // HICON the call writes into.
        let mut code = unsafe { extract(wide.as_mut_ptr(), flags, &mut returned) };
        if code == FS_ICON_DELAYED && flags & FS_ICONFLAG_BACKGROUND == 0 {
            // The SDK: a `DELAYED` answer is followed by one more call with
            // `FS_ICONFLAG_BACKGROUND` set, from a background thread (this
            // whole bridge call already is one).
            returned = std::ptr::null_mut();
            // SAFETY: same live zero-ended path and out slot as above.
            code = unsafe {
                extract(
                    wide.as_mut_ptr(),
                    flags | FS_ICONFLAG_BACKGROUND,
                    &mut returned,
                )
            };
        }
        if returned.is_null() || (code != FS_ICON_EXTRACTED && code != FS_ICON_EXTRACTED_DESTROY) {
            return Ok(None);
        }
        let icon = HICON(returned);
        let pixels = icon_pixels(icon);
        if code == FS_ICON_EXTRACTED_DESTROY {
            // SAFETY: the plugin returned an icon this caller owns; the SDK
            // says to destroy it once done, and it is not used again.
            let _ = unsafe { DestroyIcon(icon) };
        }
        match pixels {
            Some(pixels) => Ok(Some(pixels)),
            None => Err(BridgeError::Failed(
                "FsExtractCustomIconW returned an icon that could not be read".into(),
            )),
        }
    }

    /// `FsContentGetSupportedField`: the content columns the plugin offers.
    pub(crate) fn content_fields(&self) -> Result<Vec<FsField>, BridgeError> {
        let get = required(
            self.fs_content_get_supported_field,
            "FsContentGetSupportedField",
        )?;
        let mut fields = Vec::new();
        for index in 0..256_i32 {
            let mut name = [0_i8; 256];
            let mut units = [0_i8; 256];
            // SAFETY: both buffers are writable for the 256 bytes the call is
            // told about; the SDK writes zero-ended ANSI strings into them.
            let code = unsafe { get(index, name.as_mut_ptr(), units.as_mut_ptr(), 256) };
            if code == FT_NOMOREFIELDS {
                break;
            }
            let Some(kind) = field_kind(code) else {
                break;
            };
            // SAFETY: both buffers were zero-filled before the call and the
            // SDK wrote zero-ended strings (at most 256 bytes).
            let name_text = unsafe { CStr::from_ptr(name.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_string();
            // SAFETY: as above.
            let units_text = unsafe { CStr::from_ptr(units.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_string();
            let parts: Vec<String> = if units_text.is_empty() {
                Vec::new()
            } else {
                units_text
                    .split('|')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect()
            };
            let (units, choices) = if kind == FsFieldKind::MultipleChoice {
                (Vec::new(), parts)
            } else {
                (parts, Vec::new())
            };
            fields.push(FsField {
                index,
                name: name_text,
                kind,
                units,
                choices,
            });
        }
        Ok(fields)
    }

    /// `FsContentGetValueW`: one content column's value for one file. `None`
    /// when the plugin has no value (empty field, unknown field, file error,
    /// or on demand only).
    pub(crate) fn content_value(
        &self,
        path: &str,
        field_index: i32,
        unit: i32,
    ) -> Result<Option<FsContentValue>, BridgeError> {
        let get = required(self.fs_content_get_value_w, "FsContentGetValueW")?;
        check_plugin_path(path)?;
        let fields = self.content_fields()?;
        let Some(field) = fields.iter().find(|field| field.index == field_index) else {
            return Ok(None);
        };
        let mut wide = wide_string(path);
        // 2048 bytes, 8-byte aligned for the numeric and FILETIME kinds.
        let mut raw = [0_u64; 256];
        // SAFETY: `wide` is zero-ended; `raw` is writable for the 2048 bytes
        // the call is told about and aligned for every value kind. No
        // `CONTENT_DELAYIFSLOW` flag is set, so the plugin answers at once.
        let code = unsafe {
            get(
                wide.as_mut_ptr(),
                field_index,
                unit,
                raw.as_mut_ptr().cast::<c_void>(),
                2048,
                0,
            )
        };
        let bytes = || -> &[u8] {
            // SAFETY: `raw` is a live local of 2048 readable bytes.
            unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), 2048) }
        };
        let text_of_bytes = |bytes: &[u8]| -> String {
            let length = bytes
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(bytes.len());
            String::from_utf8_lossy(&bytes[..length]).into_owned()
        };
        match code {
            FT_NUMERIC_32 if field.kind == FsFieldKind::Numeric32 => {
                // SAFETY: the plugin wrote a 32-bit integer at the aligned buffer.
                let value = unsafe { *(raw.as_ptr().cast::<i32>()) };
                Ok(Some(FsContentValue {
                    text: value.to_string(),
                    numeric: Some(f64::from(value)),
                }))
            }
            FT_NUMERIC_64 if field.kind == FsFieldKind::Numeric64 => {
                // SAFETY: the plugin wrote a 64-bit integer at the aligned buffer.
                let value = unsafe { *(raw.as_ptr().cast::<i64>()) };
                Ok(Some(FsContentValue {
                    text: value.to_string(),
                    numeric: Some(value as f64),
                }))
            }
            FT_NUMERIC_FLOATING if field.kind == FsFieldKind::Floating => {
                // SAFETY: the plugin wrote a double at the aligned buffer.
                let value = unsafe { *(raw.as_ptr().cast::<f64>()) };
                Ok(Some(FsContentValue {
                    text: format_float(value),
                    numeric: Some(value),
                }))
            }
            FT_BOOLEAN if field.kind == FsFieldKind::Boolean => {
                // SAFETY: the plugin wrote a 32-bit number at the aligned buffer.
                let value = unsafe { *(raw.as_ptr().cast::<i32>()) } != 0;
                Ok(Some(FsContentValue {
                    text: if value { "1" } else { "0" }.into(),
                    numeric: Some(f64::from(u8::from(value))),
                }))
            }
            FT_DATE if field.kind == FsFieldKind::Date => {
                // SAFETY: the plugin wrote year, month, day as three u16.
                let parts = unsafe { *(raw.as_ptr().cast::<[u16; 3]>()) };
                Ok(Some(FsContentValue {
                    text: format!("{:04}-{:02}-{:02}", parts[0], parts[1], parts[2]),
                    numeric: None,
                }))
            }
            FT_TIME if field.kind == FsFieldKind::Time => {
                // SAFETY: the plugin wrote hour, minute, second as three u16.
                let parts = unsafe { *(raw.as_ptr().cast::<[u16; 3]>()) };
                Ok(Some(FsContentValue {
                    text: format!("{:02}:{:02}:{:02}", parts[0], parts[1], parts[2]),
                    numeric: None,
                }))
            }
            FT_DATETIME if field.kind == FsFieldKind::DateTime => {
                let ticks = raw[0];
                let text = filetime_text(ticks);
                if text.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(FsContentValue {
                        text,
                        numeric: None,
                    }))
                }
            }
            FT_STRING | FT_FULLTEXT
                if matches!(field.kind, FsFieldKind::Text | FsFieldKind::FullText) =>
            {
                Ok(Some(FsContentValue {
                    text: text_of_bytes(bytes()),
                    numeric: None,
                }))
            }
            FT_STRINGW if field.kind == FsFieldKind::StringW => {
                // SAFETY: `raw` is 2048 bytes = 1024 UTF-16 units and aligned.
                let units = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u16>(), 1024) };
                let length = units
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(units.len());
                Ok(Some(FsContentValue {
                    text: String::from_utf16_lossy(&units[..length]),
                    numeric: None,
                }))
            }
            FT_MULTIPLECHOICE if field.kind == FsFieldKind::MultipleChoice => {
                let data = bytes();
                let index = data[0] as usize;
                let text = if data.get(1).copied().unwrap_or(0) == 0 && index < field.choices.len()
                {
                    field.choices[index].clone()
                } else {
                    text_of_bytes(data)
                };
                Ok(Some(FsContentValue {
                    text,
                    numeric: None,
                }))
            }
            FT_NOSUCHFIELD | FT_FILEERROR | FT_FIELDEMPTY | FT_ONDEMAND | FT_DELAYED => Ok(None),
            _ => Ok(None),
        }
    }

    /// `FsSetAttrW`: sets a file's attributes word.
    pub(crate) fn set_attr(&self, path: &str, attributes: i32) -> Result<bool, BridgeError> {
        let set = required(self.fs_setattr_w, "FsSetAttrW")?;
        check_plugin_path(path)?;
        self.status(path, true, crate::fs_sdk::FS_STATUS_OP_ATTRIB);
        let mut wide = wide_string(path);
        // SAFETY: `wide` is a zero-ended UTF-16 path alive for the call.
        let ok = unsafe { set(wide.as_mut_ptr(), attributes) } != 0;
        self.status(path, false, crate::fs_sdk::FS_STATUS_OP_ATTRIB);
        Ok(ok)
    }

    /// `FsSetTimeW`: sets creation, access and/or write times from Windows
    /// file-time ticks; `None` leaves that time alone.
    pub(crate) fn set_time(
        &self,
        path: &str,
        creation: Option<u64>,
        access: Option<u64>,
        write: Option<u64>,
    ) -> Result<bool, BridgeError> {
        let set = required(self.fs_settime_w, "FsSetTimeW")?;
        check_plugin_path(path)?;
        let mut wide = wide_string(path);
        let mut creation_value = creation.unwrap_or(0);
        let mut access_value = access.unwrap_or(0);
        let mut write_value = write.unwrap_or(0);
        let creation_pointer = if creation.is_some() {
            &mut creation_value as *mut u64
        } else {
            std::ptr::null_mut()
        };
        let access_pointer = if access.is_some() {
            &mut access_value as *mut u64
        } else {
            std::ptr::null_mut()
        };
        let write_pointer = if write.is_some() {
            &mut write_value as *mut u64
        } else {
            std::ptr::null_mut()
        };
        // SAFETY: `wide` is zero-ended; each non-null pointer refers to a live
        // FILETIME-shaped 64-bit value for the call (null means "leave it").
        let ok = unsafe {
            set(
                wide.as_mut_ptr(),
                creation_pointer,
                access_pointer,
                write_pointer,
            )
        } != 0;
        Ok(ok)
    }

    /// `FsDisconnectW`: closes the plugin's connection to `root`.
    pub(crate) fn disconnect(&self, root: &str) -> Result<bool, BridgeError> {
        let disconnect = required(self.fs_disconnect_w, "FsDisconnectW")?;
        if !root.starts_with('\\') {
            return Err(BridgeError::BadRequest(format!(
                "a disconnect root has to start with a backslash, not {root:?}"
            )));
        }
        let mut wide = wide_string(root);
        // SAFETY: `wide` is a zero-ended UTF-16 root alive for the call.
        Ok(unsafe { disconnect(wide.as_mut_ptr()) } != 0)
    }
}

/// A function the call needs, or the "missing export" error naming it.
fn required<T: Copy>(function: Option<T>, name: &str) -> Result<T, BridgeError> {
    function.ok_or_else(|| BridgeError::FileSystemFunctionMissing(name.to_owned()))
}

/// Every plugin path starts with a backslash (`\` is the root, `\Sub` below).
fn check_plugin_path(path: &str) -> Result<(), BridgeError> {
    if path.starts_with('\\') {
        Ok(())
    } else {
        Err(BridgeError::BadRequest(format!(
            "a file system plugin path has to start with a backslash, not {path:?}"
        )))
    }
}

/// The wire kind for an SDK `ft_*` constant.
fn field_kind(code: i32) -> Option<FsFieldKind> {
    Some(match code {
        FT_NUMERIC_32 => FsFieldKind::Numeric32,
        FT_NUMERIC_64 => FsFieldKind::Numeric64,
        FT_NUMERIC_FLOATING => FsFieldKind::Floating,
        FT_DATE => FsFieldKind::Date,
        FT_TIME => FsFieldKind::Time,
        FT_BOOLEAN => FsFieldKind::Boolean,
        FT_MULTIPLECHOICE => FsFieldKind::MultipleChoice,
        FT_STRING => FsFieldKind::Text,
        FT_FULLTEXT => FsFieldKind::FullText,
        FT_DATETIME => FsFieldKind::DateTime,
        FT_STRINGW => FsFieldKind::StringW,
        _ => return None,
    })
}

/// A double without the noise of a fixed number of decimals.
fn format_float(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// A Windows file time as `YYYY-MM-DD HH:MM:SS` in UTC, empty for none.
fn filetime_text(ticks: u64) -> String {
    const OFFSET: i64 = 11_644_473_600;
    let seconds = (ticks / 10_000_000) as i64 - OFFSET;
    if ticks == 0 || seconds < 0 {
        return String::new();
    }
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days, for the proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_pointer = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_pointer + 2) / 5 + 1;
    let month = if month_pointer < 10 {
        month_pointer + 3
    } else {
        month_pointer - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year,
        month,
        day,
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Turns one `FsFindFirstW` / `FsFindNextW` answer into a wire entry. The
/// dot entries a few plugins still report are dropped, as Windows listings do.
fn entry_from_find_data(data: &FindFileDataW) -> Option<FsEntry> {
    let name = data.file_name();
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(FsEntry {
        name,
        attributes: data.dw_file_attributes,
        size: data.size(),
        last_write: data.last_write(),
    })
}

/// The pixels of an `HICON`, through its colour bitmap (or its mask for a
/// monochrome icon). The two bitmaps `GetIconInfo` hands back are deleted
/// here; the icon handle itself is left to the caller, which knows from the
/// SDK's return code whether it may destroy it.
fn icon_pixels(icon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = ICONINFO::default();
    // SAFETY: `icon` is a live HICON the plugin just returned and `info` is a
    // live out struct of the size the call fills.
    if unsafe { GetIconInfo(icon, &mut info) }.is_err() {
        return None;
    }
    let pixels = if !info.hbmColor.0.is_null() {
        crate::viewer::bitmap_pixels(info.hbmColor)
    } else if !info.hbmMask.0.is_null() {
        crate::viewer::bitmap_pixels(info.hbmMask)
    } else {
        None
    };
    // SAFETY: `GetIconInfo` created these two bitmaps for the caller; each
    // non-null one is deleted once here and not used again.
    unsafe {
        if !info.hbmColor.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
        if !info.hbmMask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_sdk::FILE_ATTRIBUTE_DIRECTORY;

    fn find_data(name: &str, attributes: u32, size: u64) -> FindFileDataW {
        let mut data = FindFileDataW::default();
        let wide: Vec<u16> = name.encode_utf16().collect();
        data.c_file_name[..wide.len()].copy_from_slice(&wide);
        data.dw_file_attributes = attributes;
        data.n_file_size_high = (size >> 32) as u32;
        data.n_file_size_low = size as u32;
        data
    }

    #[test]
    fn a_find_data_becomes_a_wire_entry() {
        let entry = entry_from_find_data(&find_data("报告.docx", 0x20, 42)).unwrap();
        assert_eq!(entry.name, "报告.docx");
        assert_eq!(entry.attributes, 0x20);
        assert_eq!(entry.size, 42);
        assert_eq!(entry.last_write, None);
        let folder =
            entry_from_find_data(&find_data("子目录", FILE_ATTRIBUTE_DIRECTORY, 0)).unwrap();
        assert_eq!(
            folder.attributes & FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_DIRECTORY
        );
        assert_eq!(folder.size, 0);
    }

    #[test]
    fn dot_entries_and_empty_names_are_dropped() {
        assert!(entry_from_find_data(&find_data("", 0, 0)).is_none());
        assert!(entry_from_find_data(&find_data(".", 0, 0)).is_none());
        assert!(entry_from_find_data(&find_data("..", 0, 0)).is_none());
        assert!(entry_from_find_data(&find_data("...", 0, 0)).is_some());
    }
}
