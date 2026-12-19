//! One loaded content plugin: finding its functions and calling them.
//!
//! Every plugin here is someone else's code, with bugs of its own, so nothing
//! trusts what it hands back. A string ends no later than the buffer the call
//! offered, a number is read only as far as that buffer reaches, and a value
//! of a type nothing knows comes back as "not supported" instead of as a guess.

use std::ffi::{c_char, c_int, c_void};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nohrs_tcbridge_proto::{
    BridgeError, ContentState, ContentValue, Field, FieldFlags, FieldKind, SortOrder, Substitute,
    ValueData,
};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MOD_NOT_FOUND, ERROR_PATH_NOT_FOUND, FreeLibrary, HMODULE,
};
use windows::Win32::Globalization::{
    CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar, WideCharToMultiByte,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LoadLibraryExW,
};
use windows::core::{PCSTR, PCWSTR};

use crate::sdk;

/// `int __stdcall ContentGetSupportedField(int FieldIndex, char* FieldName, char* Units, int maxlen)`
type GetSupportedField = unsafe extern "system" fn(c_int, *mut c_char, *mut c_char, c_int) -> c_int;
/// `int __stdcall ContentGetValueW(WCHAR* FileName, int FieldIndex, int UnitIndex, void* FieldValue, int maxlen, int flags)`
type GetValue =
    unsafe extern "system" fn(*mut u16, c_int, c_int, *mut c_void, c_int, c_int) -> c_int;
/// `void __stdcall ContentSetDefaultParams(ContentDefaultParamStruct* dps)`
type SetDefaultParams = unsafe extern "system" fn(*mut sdk::ContentDefaultParamStruct);
/// `int __stdcall ContentGetDetectString(char* DetectString, int maxlen)`
type GetDetectString = unsafe extern "system" fn(*mut c_char, c_int) -> c_int;
/// `void __stdcall ContentStopGetValueW(WCHAR* FileName)`
type StopGetValue = unsafe extern "system" fn(*mut u16);
/// `void __stdcall ContentSendStateInformationW(int state, WCHAR* path)`
type SendStateInformation = unsafe extern "system" fn(c_int, *mut u16);
/// `int __stdcall ContentGetDefaultSortOrder(int FieldIndex)`
type GetDefaultSortOrder = unsafe extern "system" fn(c_int) -> c_int;
/// `int __stdcall ContentGetSupportedFieldFlags(int FieldIndex)`
type GetSupportedFieldFlags = unsafe extern "system" fn(c_int) -> c_int;
/// `void __stdcall ContentPluginUnloading(void)`
type PluginUnloading = unsafe extern "system" fn();

/// Room for a field name, and separately for its units or choices. Total
/// Commander does not publish how much it passes; a plugin asked for more than
/// it needs writes less, so this errs on the generous side.
const NAME_BUFFER: usize = 1024;

/// Room for the detect string: the SDK says the maximum is "currently 2k".
const DETECT_BUFFER: usize = 2048;

/// Room for one value, in bytes. The SDK counts `maxlen` in bytes even for
/// UTF-16, and a full-text field hands out `maxlen` bytes at a time.
const VALUE_BUFFER: usize = 64 * 1024;

/// Where enumerating fields gives up. `ft_comparecontent` is only ever
/// reported from index 10'000 up, and comparing files is not something this
/// bridge does.
const MOST_FIELDS: i32 = 10_000;

/// A content plugin that is loaded in this process.
///
/// It stays on the thread that calls it. The SDK's functions are not written
/// to be called from several threads at once; the one exception is
/// `ContentStopGetValueW`, which leaves as a [`Stopper`].
pub(crate) struct Plugin {
    // Only held: the module is released, after `ContentPluginUnloading`, when
    // the plugin is dropped.
    _module: Module,
    get_supported_field: GetSupportedField,
    get_supported_field_flags: Option<GetSupportedFieldFlags>,
    get_default_sort_order: Option<GetDefaultSortOrder>,
    get_value: GetValue,
    stop_get_value: Option<StopGetValue>,
    send_state_information: Option<SendStateInformation>,
    plugin_unloading: Option<PluginUnloading>,
    detect_string: Option<String>,
    // In 64-bit units so that the buffer starts 8-byte aligned: a plugin may
    // store into it with instructions that fault on a misaligned address.
    value_buffer: Vec<u64>,
    /// Set while `ContentGetValueW` is inside the plugin: only then is
    /// `ContentStopGetValueW` meaningful (SDK 2.12).
    value_in_flight: Arc<AtomicBool>,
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

/// The part of a plugin that may be used away from the thread that calls it:
/// `ContentStopGetValueW`, which the SDK says is called while a value call is
/// still running.
#[derive(Clone, Default)]
pub(crate) struct Stopper {
    stop_get_value: Option<StopGetValue>,
    value_in_flight: Arc<AtomicBool>,
}

impl Stopper {
    /// Tells the plugin to give up on the value it is computing for `file`.
    pub(crate) fn stop(&self, file: &str) {
        // The SDK defines the stop call only while a value is being computed;
        // calling it when nothing runs could wedge a plugin that assumes it.
        if !self.value_in_flight.load(Ordering::SeqCst) {
            return;
        }
        let Some(stop) = self.stop_get_value else {
            return;
        };
        if let Ok(mut file) = wide_string(file) {
            // SAFETY: `file` is zero-ended, and the SDK allows this call while
            // `ContentGetValueW` runs on another thread.
            unsafe { stop(file.as_mut_ptr()) };
        }
    }
}

impl Plugin {
    /// Loads the content plugin at `dll` and tells it, through
    /// `ContentSetDefaultParams`, that its settings belong beside `ini_name`.
    pub(crate) fn load(dll: &str, ini_name: &str) -> Result<Self, BridgeError> {
        // The search flags below are refused for anything but a full path, and
        // a relative one would mean something else in this process anyway.
        if !Path::new(dll).is_absolute() {
            return Err(BridgeError::BadRequest(format!(
                "{dll} is not a full path, and a plugin has to be loaded by its full path"
            )));
        }
        if ini_name.contains('\0') {
            return Err(BridgeError::BadRequest(
                "the settings path may not contain a zero byte".into(),
            ));
        }
        let path = wide_string(dll)?;
        // SAFETY: `path` is zero-ended and absolute, as checked above. The two
        // flags keep the working directory and `PATH` out of the search: a
        // plugin may bring helper DLLs beside it, which is what DLL_LOAD_DIR
        // allows, and nothing may slip in from anywhere else.
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR(path.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        }
        .map(Module)
        .map_err(|error| load_error(&error, dll))?;
        // SAFETY: each name is the SDK's own and zero-ended, and each type
        // above is the signature the SDK gives that name.
        let (get_supported_field, get_value, get_value_ansi) = unsafe {
            (
                export::<GetSupportedField>(module.0, b"ContentGetSupportedField\0"),
                export::<GetValue>(module.0, b"ContentGetValueW\0"),
                export::<GetValue>(module.0, b"ContentGetValue\0"),
            )
        };
        let (Some(get_supported_field), Some(get_value)) = (get_supported_field, get_value) else {
            return Err(match (get_supported_field, get_value_ansi) {
                (None, _) => BridgeError::NotAContentPlugin,
                (Some(_), Some(_)) => BridgeError::AnsiOnly,
                (Some(_), None) => BridgeError::NotAContentPlugin,
            });
        };
        // SAFETY: as above.
        let (
            set_default_params,
            get_detect_string,
            get_supported_field_flags,
            get_default_sort_order,
            stop_get_value,
            send_state_information,
            plugin_unloading,
        ) = unsafe {
            (
                export::<SetDefaultParams>(module.0, b"ContentSetDefaultParams\0"),
                export::<GetDetectString>(module.0, b"ContentGetDetectString\0"),
                export::<GetSupportedFieldFlags>(module.0, b"ContentGetSupportedFieldFlags\0"),
                export::<GetDefaultSortOrder>(module.0, b"ContentGetDefaultSortOrder\0"),
                export::<StopGetValue>(module.0, b"ContentStopGetValueW\0"),
                export::<SendStateInformation>(module.0, b"ContentSendStateInformationW\0"),
                export::<PluginUnloading>(module.0, b"ContentPluginUnloading\0"),
            )
        };

        if let Some(set_default_params) = set_default_params {
            let (high, low) = sdk::INTERFACE_VERSION;
            let mut parameters = sdk::ContentDefaultParamStruct::for_version(high, low);
            write_ini_name(&mut parameters.default_ini_name, ini_name)?;
            // SAFETY: the plugin may read and write `parameters`, which is what it is for.
            unsafe { set_default_params(&mut parameters) };
        }
        let detect_string = match get_detect_string {
            Some(get_detect_string) => {
                let mut buffer = [0u8; DETECT_BUFFER];
                // SAFETY: the plugin may write `DETECT_BUFFER` bytes into `buffer`, which has that many.
                unsafe { get_detect_string(buffer.as_mut_ptr().cast(), DETECT_BUFFER as c_int) };
                Some(text_from_ansi(&buffer).map_err(ansi_error)?)
            }
            None => None,
        };
        Ok(Self {
            _module: module,
            get_supported_field,
            get_supported_field_flags,
            get_default_sort_order,
            get_value,
            stop_get_value,
            send_state_information,
            plugin_unloading,
            detect_string,
            value_buffer: vec![0u64; VALUE_BUFFER / 8],
            value_in_flight: Arc::new(AtomicBool::new(false)),
        })
    }

    /// What the plugin answers `ContentGetDetectString`, or `None` when it does
    /// not export it.
    pub(crate) fn detect_string(&self) -> Option<&str> {
        self.detect_string.as_deref()
    }

    /// Its stop function, for the thread that answers stop requests.
    pub(crate) fn stopper(&self) -> Stopper {
        Stopper {
            stop_get_value: self.stop_get_value,
            value_in_flight: Arc::clone(&self.value_in_flight),
        }
    }

    /// The fields the plugin offers, by asking `ContentGetSupportedField` from
    /// index 0 until it says there are no more.
    pub(crate) fn fields(&mut self) -> Result<Vec<Field>, BridgeError> {
        if let Some(flags) = self.get_supported_field_flags {
            // The SDK has it called with -1 first, to ask whether the plugin
            // supports any special flag at all.
            // SAFETY: a plain integer call with no pointers.
            unsafe { flags(-1) };
        }
        let mut fields = Vec::new();
        for index in 0..MOST_FIELDS {
            let mut name = [0u8; NAME_BUFFER];
            let mut units = [0u8; NAME_BUFFER];
            // SAFETY: the plugin may write `NAME_BUFFER` bytes into each of
            // `name` and `units`, which each have that many.
            let declared = unsafe {
                (self.get_supported_field)(
                    index,
                    name.as_mut_ptr().cast(),
                    units.as_mut_ptr().cast(),
                    NAME_BUFFER as c_int,
                )
            };
            // No more fields ends the list, and so does a type nothing here
            // knows: what could be read was read, and the rest cannot be
            // called for.
            if declared == sdk::FT_NO_MORE_FIELDS || field_kind(declared).is_none() {
                return Ok(fields);
            }
            fields.push(Field {
                index,
                name: text_from_ansi(&name).map_err(ansi_error)?,
                kind: field_kind(declared).unwrap_or(FieldKind::Text),
                units: text_from_ansi(&units).map_err(ansi_error)?,
                flags: self.field_flags(index),
                sort_order: self.sort_order(index),
            });
        }
        Err(BridgeError::Failed(
            "the plugin never ends its list of fields".into(),
        ))
    }

    fn field_flags(&self, index: i32) -> Option<FieldFlags> {
        // SAFETY: a plain integer call with no pointers.
        let raw = unsafe { (self.get_supported_field_flags?)(index) };
        Some(decode_field_flags(raw))
    }

    fn sort_order(&self, index: i32) -> Option<SortOrder> {
        // SAFETY: a plain integer call with no pointers.
        let order = unsafe { (self.get_default_sort_order?)(index) };
        Some(if order < 0 {
            SortOrder::Descending
        } else {
            SortOrder::Ascending
        })
    }

    /// One value of one field of `file`.
    pub(crate) fn value(
        &mut self,
        file: &str,
        field: i32,
        unit: i32,
        allow_slow: bool,
    ) -> Result<ContentValue, BridgeError> {
        let mut file = wide_string(file)?;
        self.value_buffer.fill(0);
        // Zeroed each time because the SDK relies on it: the text behind a
        // floating value, and the text shown while a slow one is computed, are
        // whatever follows the terminator, and empty means none.
        let flags = if allow_slow {
            0
        } else {
            sdk::CONTENT_DELAY_IF_SLOW
        };
        // Kept set for exactly as long as the plugin is inside the call, so a
        // stop request that arrives while nothing runs is left alone.
        self.value_in_flight.store(true, Ordering::SeqCst);
        let in_flight = InFlight(&self.value_in_flight);
        // SAFETY: the plugin may write anywhere inside `value_buffer`, which is
        // what `maxlen` tells it, and only read `file`, which is zero-ended.
        let returned = unsafe {
            (self.get_value)(
                file.as_mut_ptr(),
                field,
                unit,
                self.value_buffer.as_mut_ptr().cast(),
                VALUE_BUFFER as c_int,
                flags,
            )
        };
        drop(in_flight);
        // SAFETY: `value_buffer` is `VALUE_BUFFER` bytes long, and only this
        // thread reaches it.
        let buffer: &[u8] = unsafe {
            std::slice::from_raw_parts(self.value_buffer.as_ptr().cast::<u8>(), VALUE_BUFFER)
        };
        read_value(returned, buffer)
    }

    /// Tells the plugin what the user just did, if it wants to know.
    pub(crate) fn send_state(&self, state: ContentState, path: &str) -> Result<(), BridgeError> {
        let Some(send_state_information) = self.send_state_information else {
            return Ok(());
        };
        let state = match state {
            ContentState::ReadNewDir => sdk::CONTST_READ_NEW_DIR,
            ContentState::RefreshPressed => sdk::CONTST_REFRESH_PRESSED,
            ContentState::ShowHint => sdk::CONTST_SHOW_HINT,
        };
        let mut path = wide_string(path)?;
        // SAFETY: `path` is zero-ended.
        unsafe { send_state_information(state, path.as_mut_ptr()) };
        Ok(())
    }

    /// Calls `ContentPluginUnloading`, if the plugin has it. The module itself
    /// is released when the plugin is dropped, right after.
    pub(crate) fn unload(&self) {
        if let Some(plugin_unloading) = self.plugin_unloading {
            // SAFETY: no arguments.
            unsafe { plugin_unloading() };
        }
    }
}

/// Clears the "a value call is running" flag however the call ends.
struct InFlight<'a>(&'a AtomicBool);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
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

/// Why `dll` could not be loaded, naming it: the same message is all the host
/// has to go on, and the system's own text for the failure tells the cases
/// apart.
fn load_error(error: &windows::core::Error, dll: &str) -> BridgeError {
    let code = error.code().0 as u32;
    let failure = match code & 0xFFFF_0000 {
        // A Win32 failure in HRESULT clothing; its own code is the plain one.
        0x8007_0000 => io::Error::from_raw_os_error((code & 0xFFFF) as i32),
        _ => io::Error::other(error.to_string()),
    };
    // A plugin that is not there, or one of whose imports is not there:
    // `LoadLibraryExW` reports a missing module by name (`ERROR_MOD_NOT_FOUND`)
    // in the usual case.
    let missing = [
        ERROR_FILE_NOT_FOUND,
        ERROR_PATH_NOT_FOUND,
        ERROR_MOD_NOT_FOUND,
    ]
    .into_iter()
    .any(|not_found| failure.raw_os_error() == Some(not_found.0 as i32));
    if missing {
        BridgeError::NotFound(format!("{dll}: {failure}"))
    } else {
        // Among the rest: a 32-bit plugin in this 64-bit process
        // (ERROR_BAD_EXE_FORMAT), or a helper DLL of the plugin's that is
        // missing.
        BridgeError::Failed(format!("{dll} cannot be loaded: {failure}"))
    }
}

/// The field type a `ContentGetSupportedField` return value names.
fn field_kind(declared: i32) -> Option<FieldKind> {
    Some(match declared {
        sdk::FT_NUMERIC_32 => FieldKind::Numeric32,
        sdk::FT_NUMERIC_64 => FieldKind::Numeric64,
        sdk::FT_NUMERIC_FLOATING => FieldKind::Floating,
        sdk::FT_DATE => FieldKind::Date,
        sdk::FT_TIME => FieldKind::Time,
        sdk::FT_BOOLEAN => FieldKind::Boolean,
        sdk::FT_MULTIPLE_CHOICE => FieldKind::MultipleChoice,
        sdk::FT_STRING => FieldKind::Text,
        sdk::FT_FULL_TEXT => FieldKind::FullText,
        sdk::FT_DATE_TIME => FieldKind::DateTime,
        sdk::FT_STRINGW => FieldKind::TextWide,
        sdk::FT_FULL_TEXTW => FieldKind::FullTextWide,
        _ => return None,
    })
}

/// What a `ContentGetSupportedFieldFlags` answer allows. The substitution
/// values are whole combinations rather than single bits, so they are compared
/// as the numbers the SDK lists.
fn decode_field_flags(raw: i32) -> FieldFlags {
    let substitute = match raw & sdk::CONTFLAGS_SUBST_MASK {
        sdk::CONTFLAGS_SUBST_SIZE => Some(Substitute::Size),
        sdk::CONTFLAGS_SUBST_DATE_TIME => Some(Substitute::DateTime),
        sdk::CONTFLAGS_SUBST_DATE => Some(Substitute::Date),
        sdk::CONTFLAGS_SUBST_TIME => Some(Substitute::Time),
        sdk::CONTFLAGS_SUBST_ATTRIBUTES => Some(Substitute::Attributes),
        sdk::CONTFLAGS_SUBST_ATTRIBUTES_TEXT => Some(Substitute::AttributesText),
        sdk::CONTFLAGS_PASS_THROUGH_SIZE_FLOAT => Some(Substitute::SizePassThrough),
        _ => None,
    };
    FieldFlags {
        edit: raw & sdk::CONTFLAGS_EDIT != 0,
        field_edit: raw & sdk::CONTFLAGS_FIELD_EDIT != 0,
        field_search: raw & sdk::CONTFLAGS_FIELD_SEARCH != 0,
        search_page_only: raw & sdk::CONTFLAGS_SEARCH_PAGE_ONLY != 0,
        substitute,
    }
}

/// What one `ContentGetValueW` call came to, from its return value and what it
/// left in the buffer.
fn read_value(returned: i32, buffer: &[u8]) -> Result<ContentValue, BridgeError> {
    let value = match returned {
        sdk::FT_DELAYED => ContentValue::Delayed {
            placeholder: text_from_wide(buffer, 0),
        },
        sdk::FT_NO_SUCH_FIELD => ContentValue::NoSuchField,
        sdk::FT_FILE_ERROR => ContentValue::FileError,
        sdk::FT_FIELD_EMPTY => ContentValue::Empty,
        sdk::FT_ON_DEMAND => ContentValue::OnDemand {
            placeholder: text_from_wide(buffer, 0),
        },
        // A plugin may answer with a type other than the one the field was
        // declared with, so the buffer is read by what came back.
        sdk::FT_NUMERIC_32 => ContentValue::Value {
            value: ValueData::Int32(i32::from_le_bytes(number::<4>(buffer, 0).unwrap_or([0; 4]))),
        },
        sdk::FT_NUMERIC_64 => ContentValue::Value {
            value: ValueData::Int64(i64::from_le_bytes(number::<8>(buffer, 0).unwrap_or([0; 8]))),
        },
        sdk::FT_NUMERIC_FLOATING => ContentValue::Value {
            value: ValueData::Float {
                value: f64::from_le_bytes(number::<8>(buffer, 0).unwrap_or([0; 8])),
                text: text_from_wide(buffer, 8),
            },
        },
        sdk::FT_DATE => ContentValue::Value {
            value: ValueData::Date {
                year: unit(buffer, 0),
                month: unit(buffer, 2),
                day: unit(buffer, 4),
            },
        },
        sdk::FT_TIME => ContentValue::Value {
            value: ValueData::Time {
                hour: unit(buffer, 0),
                minute: unit(buffer, 2),
                second: unit(buffer, 4),
            },
        },
        sdk::FT_BOOLEAN => ContentValue::Value {
            value: ValueData::Bool(
                i32::from_le_bytes(number::<4>(buffer, 0).unwrap_or([0; 4])) != 0,
            ),
        },
        sdk::FT_MULTIPLE_CHOICE | sdk::FT_STRING => ContentValue::Value {
            value: ValueData::Text(text_from_ansi(buffer).map_err(ansi_error)?),
        },
        sdk::FT_FULL_TEXT => ContentValue::Value {
            value: ValueData::FullText(text_from_ansi(buffer).map_err(ansi_error)?),
        },
        sdk::FT_DATE_TIME => ContentValue::Value {
            value: ValueData::DateTime(u64::from_le_bytes(
                number::<8>(buffer, 0).unwrap_or([0; 8]),
            )),
        },
        sdk::FT_STRINGW => ContentValue::Value {
            value: ValueData::Text(text_from_wide(buffer, 0).unwrap_or_default()),
        },
        sdk::FT_FULL_TEXTW => ContentValue::Value {
            value: ValueData::FullText(text_from_wide(buffer, 0).unwrap_or_default()),
        },
        sdk::FT_NOT_SUPPORTED => ContentValue::NotSupported,
        // Anything else is not an answer the SDK defines, and guessing what the
        // plugin meant by it would be reading the buffer at random.
        other => {
            return Err(BridgeError::Failed(format!(
                "the plugin answered {other}, which is not a field type"
            )));
        }
    };
    Ok(value)
}

/// `text` as a zero-ended UTF-16 string, fit for a `WCHAR*` parameter.
fn wide_string(text: &str) -> Result<Vec<u16>, BridgeError> {
    if text.contains('\0') {
        return Err(BridgeError::BadRequest(
            "a path may not contain a zero byte".into(),
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

/// `ini_name` into the ANSI field the SDK has for it, cut to what fits.
fn write_ini_name(target: &mut [i8], ini_name: &str) -> Result<(), BridgeError> {
    let wide: Vec<u16> = ini_name.encode_utf16().chain([0]).collect();
    // SAFETY: reads `wide`, and with no buffer asks only how long the answer is.
    let needed = unsafe { WideCharToMultiByte(CP_ACP, 0, &wide, None, PCSTR::null(), None) };
    if needed <= 0 {
        return Err(BridgeError::Io(io::Error::last_os_error().to_string()));
    }
    if needed as usize > target.len() {
        return Err(BridgeError::BadRequest(format!(
            "the settings path is longer than {} bytes in the ANSI code page",
            sdk::MAX_PATH - 1
        )));
    }
    let mut bytes = vec![0u8; needed as usize];
    // SAFETY: writes exactly the `needed` bytes the call above announced, and
    // `bytes` has room for all of them.
    let written =
        unsafe { WideCharToMultiByte(CP_ACP, 0, &wide, Some(&mut bytes), PCSTR::null(), None) };
    if written != needed {
        return Err(BridgeError::Io(io::Error::last_os_error().to_string()));
    }
    for (slot, byte) in target.iter_mut().zip(bytes) {
        *slot = byte as i8;
    }
    Ok(())
}

/// The zero-ended string at `offset` in `buffer`, as UTF-16, or `None` when
/// there is none. Stops at the first zero or the end of the buffer, whichever
/// comes first.
fn text_from_wide(buffer: &[u8], offset: usize) -> Option<String> {
    let rest = buffer.get(offset..)?;
    // A stray byte at the end cannot be a unit and is ignored.
    let (pairs, _) = rest.as_chunks::<2>();
    let units: Vec<u16> = pairs
        .iter()
        .map(|&[low, high]| u16::from_le_bytes([low, high]))
        .take_while(|&unit| unit != 0)
        .collect();
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

/// The zero-ended string at the start of `buffer`, as text: it is in the ANSI
/// code page, as the SDK has all strings be that are not file names or values.
fn text_from_ansi(buffer: &[u8]) -> io::Result<String> {
    let end = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    let bytes = &buffer[..end];
    // A field without units has an empty string here, and the call below
    // takes a zero length for a bad argument.
    if bytes.is_empty() {
        return Ok(String::new());
    }
    // SAFETY: reads `bytes`, and with no buffer asks only how long the answer is.
    let needed =
        unsafe { MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None) };
    if needed <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: writes exactly the `needed` units the call above announced, and
    // `wide` has that many.
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut wide),
        )
    };
    if written != needed {
        return Err(io::Error::last_os_error());
    }
    Ok(String::from_utf16_lossy(&wide))
}

fn ansi_error(error: io::Error) -> BridgeError {
    BridgeError::Io(error.to_string())
}

/// The `N` bytes at `offset`, or `None` when the buffer is shorter than that.
fn number<const N: usize>(buffer: &[u8], offset: usize) -> Option<[u8; N]> {
    buffer
        .get(offset..)?
        .get(..N)
        .and_then(|bytes| bytes.try_into().ok())
}

/// The 2-byte value at `offset`, as the year, month and day of a date and the
/// parts of a time are laid out (`tdateformat`, `ttimeformat`: three `WORD`s).
fn unit(buffer: &[u8], offset: usize) -> u16 {
    number::<2>(buffer, offset).map_or(0, u16::from_le_bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn padded(bytes: &[u8]) -> Vec<u8> {
        let mut buffer = vec![0u8; VALUE_BUFFER];
        buffer[..bytes.len()].copy_from_slice(bytes);
        buffer
    }

    fn text(value: &str) -> ContentValue {
        ContentValue::Value {
            value: ValueData::Text(value.into()),
        }
    }

    #[test]
    fn numbers_are_read_from_the_start_of_the_buffer() {
        let number = |returned, bytes: &[u8]| read_value(returned, &padded(bytes)).unwrap();
        assert_eq!(
            number(sdk::FT_NUMERIC_32, &42i32.to_le_bytes()),
            ContentValue::Value {
                value: ValueData::Int32(42)
            }
        );
        assert_eq!(
            number(sdk::FT_NUMERIC_64, &(-5i64).to_le_bytes()),
            ContentValue::Value {
                value: ValueData::Int64(-5)
            }
        );
        assert_eq!(
            number(sdk::FT_BOOLEAN, &7i32.to_le_bytes()),
            ContentValue::Value {
                value: ValueData::Bool(true)
            }
        );
        assert_eq!(
            number(sdk::FT_BOOLEAN, &0i32.to_le_bytes()),
            ContentValue::Value {
                value: ValueData::Bool(false)
            }
        );
        assert_eq!(
            number(sdk::FT_DATE_TIME, &130_000_000_000_000_000u64.to_le_bytes()),
            ContentValue::Value {
                value: ValueData::DateTime(130_000_000_000_000_000)
            }
        );
    }

    #[test]
    fn a_floating_value_may_carry_its_own_text() {
        let bare = read_value(sdk::FT_NUMERIC_FLOATING, &padded(&0.5f64.to_le_bytes())).unwrap();
        assert_eq!(
            bare,
            ContentValue::Value {
                value: ValueData::Float {
                    value: 0.5,
                    text: None
                }
            }
        );

        let mut bytes = 0.5f64.to_le_bytes().to_vec();
        bytes.extend(wide("1:2"));
        let with_text = read_value(sdk::FT_NUMERIC_FLOATING, &padded(&bytes)).unwrap();
        assert_eq!(
            with_text,
            ContentValue::Value {
                value: ValueData::Float {
                    value: 0.5,
                    text: Some("1:2".into())
                }
            }
        );
    }

    #[test]
    fn dates_and_times_are_three_units_each() {
        let mut bytes = Vec::new();
        for part in [2024u16, 1, 2] {
            bytes.extend(part.to_le_bytes());
        }
        assert_eq!(
            read_value(sdk::FT_DATE, &padded(&bytes)).unwrap(),
            ContentValue::Value {
                value: ValueData::Date {
                    year: 2024,
                    month: 1,
                    day: 2
                }
            }
        );

        let mut bytes = Vec::new();
        for part in [3u16, 4, 5] {
            bytes.extend(part.to_le_bytes());
        }
        assert_eq!(
            read_value(sdk::FT_TIME, &padded(&bytes)).unwrap(),
            ContentValue::Value {
                value: ValueData::Time {
                    hour: 3,
                    minute: 4,
                    second: 5
                }
            }
        );
    }

    #[test]
    fn text_comes_back_in_both_encodings() {
        let value = |returned, bytes: &[u8]| read_value(returned, &padded(bytes)).unwrap();
        assert_eq!(value(sdk::FT_STRINGW, &wide("尺寸")), text("尺寸"));
        assert_eq!(
            value(sdk::FT_FULL_TEXTW, &wide("all of it")),
            ContentValue::Value {
                value: ValueData::FullText("all of it".into())
            }
        );
        assert_eq!(value(sdk::FT_STRING, b"plain ansi\0"), text("plain ansi"));
        assert_eq!(value(sdk::FT_MULTIPLE_CHOICE, b"Folder\0"), text("Folder"));
        assert_eq!(
            value(sdk::FT_FULL_TEXT, b"first block\0"),
            ContentValue::Value {
                value: ValueData::FullText("first block".into())
            }
        );
    }

    #[test]
    fn the_error_codes_keep_their_meaning() {
        let empty = [0u8; 16];
        assert_eq!(
            read_value(sdk::FT_NO_SUCH_FIELD, &empty).unwrap(),
            ContentValue::NoSuchField
        );
        assert_eq!(
            read_value(sdk::FT_FILE_ERROR, &empty).unwrap(),
            ContentValue::FileError
        );
        assert_eq!(
            read_value(sdk::FT_FIELD_EMPTY, &empty).unwrap(),
            ContentValue::Empty
        );
        assert_eq!(
            read_value(sdk::FT_ON_DEMAND, &empty).unwrap(),
            ContentValue::OnDemand { placeholder: None }
        );
        assert_eq!(
            read_value(sdk::FT_DELAYED, &padded(&wide("wait"))).unwrap(),
            ContentValue::Delayed {
                placeholder: Some("wait".into())
            }
        );
        assert_eq!(
            read_value(sdk::FT_NOT_SUPPORTED, &empty).unwrap(),
            ContentValue::NotSupported
        );
        // `ft_comparecontent` is a type for "Synchronize dirs", not a value,
        // and `ft_setcancel` belongs to an editor that nothing here opens.
        for stranger in [100, -6, 0x7fff] {
            assert!(
                matches!(read_value(stranger, &empty), Err(BridgeError::Failed(_))),
                "{stranger}"
            );
        }
    }

    #[test]
    fn an_unterminated_string_stops_at_the_end_of_the_buffer() {
        assert_eq!(text_from_wide(&wide("ab")[..4], 0).as_deref(), Some("ab"));
        // Three bytes: one unit and a stray one, which cannot be a unit.
        assert_eq!(text_from_wide(&[0x61, 0x00, 0x62], 0).as_deref(), Some("a"));
        assert_eq!(text_from_wide(&[0x00, 0x00, 0x62], 0), None);
        assert_eq!(text_from_wide(&[], 0), None);
        assert_eq!(text_from_wide(&[0, 0], 2), None);
        assert_eq!(text_from_wide(&[0, 0], 3), None);
    }

    #[test]
    fn field_flags_are_decoded_as_whole_numbers() {
        assert_eq!(decode_field_flags(0), FieldFlags::default());
        assert!(decode_field_flags(sdk::CONTFLAGS_EDIT).edit);
        let everything = sdk::CONTFLAGS_EDIT
            | sdk::CONTFLAGS_SUBST_DATE
            | sdk::CONTFLAGS_FIELD_EDIT
            | sdk::CONTFLAGS_FIELD_SEARCH
            | sdk::CONTFLAGS_SEARCH_PAGE_ONLY;
        assert_eq!(
            decode_field_flags(everything),
            FieldFlags {
                edit: true,
                field_edit: true,
                field_search: true,
                search_page_only: true,
                substitute: Some(Substitute::Date)
            }
        );
        let substitutions = [
            (sdk::CONTFLAGS_SUBST_SIZE, Substitute::Size),
            (sdk::CONTFLAGS_SUBST_DATE_TIME, Substitute::DateTime),
            (sdk::CONTFLAGS_SUBST_DATE, Substitute::Date),
            (sdk::CONTFLAGS_SUBST_TIME, Substitute::Time),
            (sdk::CONTFLAGS_SUBST_ATTRIBUTES, Substitute::Attributes),
            (
                sdk::CONTFLAGS_SUBST_ATTRIBUTES_TEXT,
                Substitute::AttributesText,
            ),
            (
                sdk::CONTFLAGS_PASS_THROUGH_SIZE_FLOAT,
                Substitute::SizePassThrough,
            ),
        ];
        for (raw, substitute) in substitutions {
            assert_eq!(
                decode_field_flags(raw).substitute,
                Some(substitute),
                "{raw}"
            );
        }
    }

    #[test]
    fn only_known_field_types_are_accepted() {
        let known = [
            FieldKind::Numeric32,
            FieldKind::Numeric64,
            FieldKind::Floating,
            FieldKind::Date,
            FieldKind::Time,
            FieldKind::Boolean,
            FieldKind::MultipleChoice,
            FieldKind::Text,
            FieldKind::FullText,
            FieldKind::DateTime,
            FieldKind::TextWide,
            FieldKind::FullTextWide,
        ];
        for (offset, kind) in known.into_iter().enumerate() {
            assert_eq!(field_kind(offset as i32 + 1), Some(kind));
        }
        for stranger in [0, 13, 100, -1, -5] {
            assert_eq!(field_kind(stranger), None, "{stranger}");
        }
    }

    #[test]
    fn a_path_may_not_contain_a_zero() {
        assert!(wide_string("a\0b").is_err());
        assert_eq!(wide_string("ab").unwrap(), vec![0x61, 0x62, 0]);
    }

    #[test]
    fn the_settings_path_is_written_in_ansi_with_its_terminator() {
        let mut field = [0i8; sdk::MAX_PATH];
        write_ini_name(&mut field, "C:\\cfg\\wincmd.ini").unwrap();
        let bytes: Vec<u8> = field.iter().map(|&byte| byte as u8).collect();
        let expected = b"C:\\cfg\\wincmd.ini\0";
        assert_eq!(&bytes[..expected.len()], expected);
        assert!(bytes[expected.len()..].iter().all(|&byte| byte == 0));

        let too_long = "a".repeat(sdk::MAX_PATH);
        assert!(matches!(
            write_ini_name(&mut field, &too_long),
            Err(BridgeError::BadRequest(_))
        ));
    }

    static STOP_ASKED: AtomicBool = AtomicBool::new(false);

    /// A `ContentStopGetValueW` that only records that it was called.
    ///
    /// # Safety
    ///
    /// Reads none of its arguments.
    unsafe extern "system" fn remember_stop(_file: *mut u16) {
        STOP_ASKED.store(true, Ordering::SeqCst);
    }

    #[test]
    fn a_stop_is_not_passed_on_while_no_value_call_is_running() {
        let stopper = Stopper {
            stop_get_value: Some(remember_stop),
            value_in_flight: Arc::new(AtomicBool::new(false)),
        };
        STOP_ASKED.store(false, Ordering::SeqCst);
        stopper.stop("note.txt");
        assert!(
            !STOP_ASKED.load(Ordering::SeqCst),
            "no value is being computed, so the plugin is not told to stop one"
        );

        stopper.value_in_flight.store(true, Ordering::SeqCst);
        stopper.stop("note.txt");
        assert!(
            STOP_ASKED.load(Ordering::SeqCst),
            "a stop reaches the plugin while a value is running"
        );
    }
}
