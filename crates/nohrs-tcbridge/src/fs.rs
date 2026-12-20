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

use nohrs_tcbridge_proto::{BridgeError, FsEntry};
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, FreeLibrary, GetLastError, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LoadLibraryExW,
};
use windows::core::{PCSTR, PCWSTR};

use crate::fs_sdk::{FindFileDataW, FsDefaultParamStruct, INTERFACE_VERSION, MAX_PATH};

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
/// progress always says "carry on", log lines are ignored for now and a
/// request for input is answered "no", so a plugin that insists on asking the
/// user something fails its call with an error instead of hanging.
///
/// # Safety
///
/// Called by the plugin with the arguments the SDK gives; the pointers are
/// only read by the plugin, never used here.
unsafe extern "system" fn progress(
    _plugin_nr: c_int,
    _source: *mut u16,
    _target: *mut u16,
    _percent_done: c_int,
) -> c_int {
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
    root_name: String,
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
        let (
            init_w,
            init_ansi,
            set_defaults,
            get_root,
            find_first_w,
            find_first_ansi,
            find_next_w,
            find_close,
        ) = unsafe {
            (
                export::<FsInitW>(module.0, b"FsInitW\0"),
                export::<unsafe extern "system" fn() -> c_int>(module.0, b"FsInit\0"),
                export::<FsSetDefaultParams>(module.0, b"FsSetDefaultParams\0"),
                export::<FsGetDefRootName>(module.0, b"FsGetDefRootName\0"),
                export::<FsFindFirstW>(module.0, b"FsFindFirstW\0"),
                export::<unsafe extern "system" fn() -> c_int>(module.0, b"FsFindFirst\0"),
                export::<FsFindNextW>(module.0, b"FsFindNextW\0"),
                export::<FsFindClose>(module.0, b"FsFindClose\0"),
            )
        };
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

        Ok(Self {
            _module: module,
            fs_find_first_w: find_first_w,
            fs_find_next_w: find_next_w,
            fs_find_close: find_close,
            root_name,
        })
    }

    /// The root name the plugin suggests (`FsGetDefRootName`), or its DLL's
    /// stem when it exports none or writes an empty name.
    pub(crate) fn root_name(&self) -> &str {
        &self.root_name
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
