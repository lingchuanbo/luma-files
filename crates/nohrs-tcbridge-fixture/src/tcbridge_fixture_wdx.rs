//! A Total Commander content plugin that exists for the tests of
//! `luma-tcbridge` and of the main program's side of it.
//!
//! It offers every kind of field the SDK defines, with values that can be
//! worked out in advance, and it reacts to the name of the file it is asked
//! about:
//!
//! | file name starts with | what a value call does |
//! |---|---|
//! | `crash-` | reads address zero, which ends the bridge process |
//! | `hang-` | sleeps for two minutes, ignoring any stop |
//! | `stop-` | the slow pass waits until `ContentStopGetValueW` comes |
//! | `fail-` | answers `ft_fileerror`: the file cannot be read |
//! | `weird-` | answers with a number the SDK does not define |
//!
//! Its behaviour at load time follows the path it is told its settings are in:
//!
//! | settings path contains | what loading does |
//! |---|---|
//! | `crash-on-load` | ends the bridge process while `ContentSetDefaultParams` runs |
//! | `slow-load` | takes 1.5 s inside `ContentSetDefaultParams` |
//!
//! The constants below are taken from `contplug.h` 2.12 on their own, not
//! shared with the bridge's `sdk.rs`, so that the two translations are checked
//! against each other whenever the tests run.
#![allow(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

use std::ffi::{c_char, c_int, c_void};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
}

// contplug.h
const FT_NO_MORE_FIELDS: c_int = 0;
const FT_NUMERIC_32: c_int = 1;
const FT_NUMERIC_64: c_int = 2;
const FT_NUMERIC_FLOATING: c_int = 3;
const FT_DATE: c_int = 4;
const FT_TIME: c_int = 5;
const FT_BOOLEAN: c_int = 6;
const FT_MULTIPLE_CHOICE: c_int = 7;
const FT_STRING: c_int = 8;
const FT_DATETIME: c_int = 10;
const FT_STRINGW: c_int = 11;
const FT_NO_SUCH_FIELD: c_int = -1;
const FT_FILE_ERROR: c_int = -2;
const FT_FIELD_EMPTY: c_int = -3;
const FT_ON_DEMAND: c_int = -4;
const FT_NOT_SUPPORTED: c_int = -5;
const FT_DELAYED: c_int = 0;
const CONTFLAGS_EDIT: c_int = 1;
const CONTFLAGS_SUBST_SIZE: c_int = 2;
const CONTFLAGS_SUBST_DATE_TIME: c_int = 4;
const CONTENT_DELAY_IF_SLOW: c_int = 1;
const MAX_PATH: usize = 260;

/// One line of the field table.
struct Definition {
    /// The field's name, ANSI with its zero.
    name: &'static [u8],
    /// Its type, one of the `ft_*` values.
    kind: c_int,
    /// Its units or choices, ANSI, separated by `|`.
    units: &'static [u8],
}

const FIELDS: [Definition; 17] = [
    Definition {
        name: b"size\0",
        kind: FT_NUMERIC_64,
        units: b"bytes|kbytes|Mbytes\0",
    },
    Definition {
        name: b"lines\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
    Definition {
        name: b"ondemand\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
    Definition {
        name: b"name\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
    Definition {
        name: b"kind\0",
        kind: FT_MULTIPLE_CHOICE,
        units: b"File|Folder\0",
    },
    Definition {
        name: b"empty\0",
        kind: FT_NUMERIC_32,
        units: b"\0",
    },
    Definition {
        name: b"ratio\0",
        kind: FT_NUMERIC_FLOATING,
        units: b"\0",
    },
    Definition {
        name: b"day\0",
        kind: FT_DATE,
        units: b"\0",
    },
    Definition {
        name: b"clock\0",
        kind: FT_TIME,
        units: b"\0",
    },
    Definition {
        name: b"stamp\0",
        kind: FT_DATETIME,
        units: b"\0",
    },
    Definition {
        name: b"flag\0",
        kind: FT_BOOLEAN,
        units: b"\0",
    },
    Definition {
        name: b"down\0",
        kind: FT_NUMERIC_32,
        units: b"\0",
    },
    Definition {
        name: b"ini\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
    Definition {
        name: b"version\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
    Definition {
        name: b"plain\0",
        kind: FT_STRING,
        units: b"\0",
    },
    Definition {
        name: b"state\0",
        kind: FT_NUMERIC_32,
        units: b"\0",
    },
    Definition {
        name: b"statepath\0",
        kind: FT_STRINGW,
        units: b"\0",
    },
];

const SIZE: c_int = 0;
const LINES: c_int = 1;
const ON_DEMAND: c_int = 2;
const NAME: c_int = 3;
const KIND: c_int = 4;
const EMPTY: c_int = 5;
const RATIO: c_int = 6;
const DAY: c_int = 7;
const CLOCK: c_int = 8;
const STAMP: c_int = 9;
const FLAG: c_int = 10;
const DOWN: c_int = 11;
const INI: c_int = 12;
const VERSION: c_int = 13;
const PLAIN: c_int = 14;
const STATE: c_int = 15;
const STATE_PATH: c_int = 16;

const DETECT_STRING: &[u8] = b"EXT=\"TXT\" | EXT=\"FIX\"\0";

/// How long a `hang-` file keeps the call thread: past the minute the main
/// program waits before it gives up on a bridge.
const HANG: Duration = Duration::from_secs(120);

/// How long a `stop-` file waits for a stop that never comes, so that a test
/// which forgets to stop it fails instead of hanging.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

static STOPPED: AtomicBool = AtomicBool::new(false);

/// What the plugin has been told since it was loaded.
#[derive(Default)]
struct Remembered {
    ini_name: String,
    version: String,
    state: Option<(c_int, String)>,
}

static REMEMBERED: Mutex<Remembered> = Mutex::new(Remembered::EMPTY);

impl Remembered {
    const EMPTY: Self = Self {
        ini_name: String::new(),
        version: String::new(),
        state: None,
    };
}

fn remembered() -> MutexGuard<'static, Remembered> {
    REMEMBERED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `int size; DWORD PluginInterfaceVersionLow; DWORD PluginInterfaceVersionHi; char DefaultIniName[MAX_PATH];`
#[repr(C)]
pub struct ContentDefaultParamStruct {
    size: i32,
    plugin_interface_version_low: u32,
    plugin_interface_version_high: u32,
    default_ini_name: [c_char; MAX_PATH],
}

/// `int ContentGetDetectString(char* DetectString, int maxlen)`
///
/// # Safety
///
/// Called by the bridge only, with the arguments the SDK specifies.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetDetectString(
    detect_string: *mut c_char,
    maxlen: c_int,
) -> c_int {
    // SAFETY: the SDK lets the plugin write `maxlen` bytes, and `put_ansi` writes fewer than that.
    unsafe { put_ansi(detect_string.cast(), maxlen, DETECT_STRING) };
    0
}

/// `void ContentSetDefaultParams(ContentDefaultParamStruct* dps)`
///
/// # Safety
///
/// `dps` is a valid, initialized structure, as the SDK specifies.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentSetDefaultParams(dps: *mut ContentDefaultParamStruct) {
    // SAFETY: the SDK passes a valid, initialized structure.
    let dps = unsafe { &*dps };
    let mut remembered = remembered();
    remembered.version = format!(
        "{}.{}",
        dps.plugin_interface_version_high, dps.plugin_interface_version_low
    );
    remembered.ini_name = String::from_utf8_lossy(
        &dps.default_ini_name
            .iter()
            .take_while(|&&byte| byte != 0)
            .map(|&byte| byte as u8)
            .collect::<Vec<u8>>(),
    )
    .into_owned();
    // A test asks for a bridge that dies or dawdles while the plugin loads by
    // putting a word into the settings path it hands over.
    if remembered.ini_name.contains("crash-on-load") {
        crash();
    }
    if remembered.ini_name.contains("slow-load") {
        std::thread::sleep(Duration::from_millis(1500));
    }
}

/// `int ContentGetSupportedField(int FieldIndex, char* FieldName, char* Units, int maxlen)`
///
/// # Safety
///
/// `field_name` and `units` each have room for `maxlen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetSupportedField(
    field_index: c_int,
    field_name: *mut c_char,
    units: *mut c_char,
    maxlen: c_int,
) -> c_int {
    let Some(definition) = usize::try_from(field_index)
        .ok()
        .and_then(|index| FIELDS.get(index))
    else {
        return FT_NO_MORE_FIELDS;
    };
    // SAFETY: the SDK lets the plugin write `maxlen` bytes into each, and `put_ansi` writes fewer than that.
    unsafe {
        put_ansi(field_name.cast(), maxlen, definition.name);
        put_ansi(units.cast(), maxlen, definition.units);
    }
    definition.kind
}

/// `int ContentGetSupportedFieldFlags(int FieldIndex)`
///
/// # Safety
///
/// Called by the bridge only; it takes no pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetSupportedFieldFlags(field_index: c_int) -> c_int {
    match field_index {
        -1 => CONTFLAGS_EDIT | CONTFLAGS_SUBST_SIZE | CONTFLAGS_SUBST_DATE_TIME,
        SIZE => CONTFLAGS_SUBST_SIZE,
        STAMP => CONTFLAGS_SUBST_DATE_TIME,
        FLAG => CONTFLAGS_EDIT,
        _ => 0,
    }
}

/// `int ContentGetDefaultSortOrder(int FieldIndex)`
///
/// # Safety
///
/// Called by the bridge only; it takes no pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetDefaultSortOrder(field_index: c_int) -> c_int {
    match field_index {
        DOWN => -1,
        _ => 1,
    }
}

/// The ANSI version, which only exists so that a test can tell a plugin that
/// has it alone from one that has neither.
///
/// # Safety
///
/// Called by nothing: it reads none of its arguments.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetValue(
    _file_name: *mut c_char,
    _field_index: c_int,
    _unit_index: c_int,
    _field_value: *mut c_void,
    _maxlen: c_int,
    _flags: c_int,
) -> c_int {
    FT_NOT_SUPPORTED
}

/// `int ContentGetValueW(WCHAR* FileName, int FieldIndex, int UnitIndex, void* FieldValue, int maxlen, int flags)`
///
/// # Safety
///
/// `file_name` is zero-ended and `field_value` has room for `maxlen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentGetValueW(
    file_name: *mut u16,
    field_index: c_int,
    unit_index: c_int,
    field_value: *mut c_void,
    maxlen: c_int,
    flags: c_int,
) -> c_int {
    // SAFETY: the SDK passes a zero-ended file name and a buffer of `maxlen` bytes.
    let (file, stem) = unsafe { file_stem(file_name) };
    if stem.starts_with("crash-") {
        return crash();
    }
    if stem.starts_with("hang-") {
        std::thread::sleep(HANG);
    }
    if stem.starts_with("fail-") {
        return FT_FILE_ERROR;
    }
    if stem.starts_with("weird-") {
        return 12_345;
    }
    let quick = flags & CONTENT_DELAY_IF_SLOW != 0;
    // SAFETY: every branch below writes less than the `maxlen` bytes the SDK says fit.
    unsafe {
        match field_index {
            SIZE => {
                let Ok(metadata) = std::fs::metadata(&file) else {
                    return FT_FILE_ERROR;
                };
                let bytes = metadata.len();
                let size = match unit_index {
                    0 => bytes,
                    1 => bytes / 1024,
                    2 => bytes / 1024 / 1024,
                    _ => return FT_NO_SUCH_FIELD,
                };
                write_number(field_value, size as i64);
                FT_NUMERIC_64
            }
            LINES => {
                STOPPED.store(false, Ordering::SeqCst);
                if quick {
                    put_wide(field_value, maxlen, "…");
                    return FT_DELAYED;
                }
                // A `stop-` file is answered only once a stop comes — or
                // never, when none does — and then as empty either way.
                if stem.starts_with("stop-") {
                    wait_for_stop();
                    return FT_FIELD_EMPTY;
                }
                let Ok(mut opened) = std::fs::File::open(&file) else {
                    return FT_FILE_ERROR;
                };
                let mut text = Vec::new();
                if opened.read_to_end(&mut text).is_err() {
                    return FT_FILE_ERROR;
                }
                put_wide(
                    field_value,
                    maxlen,
                    &(text.iter().filter(|&&byte| byte == b'\n').count()).to_string(),
                );
                FT_STRINGW
            }
            ON_DEMAND => {
                if quick {
                    put_wide(field_value, maxlen, "press space");
                    return FT_ON_DEMAND;
                }
                put_wide(field_value, maxlen, "demanded");
                FT_STRINGW
            }
            NAME => {
                let name = Path::new(&file)
                    .file_name()
                    .map_or(String::new(), |name| name.to_string_lossy().into_owned());
                put_wide(field_value, maxlen, &name);
                FT_STRINGW
            }
            KIND => {
                let is_folder = file.ends_with('\\');
                put_ansi(
                    field_value.cast(),
                    maxlen,
                    if is_folder { b"Folder\0" } else { b"File\0" },
                );
                FT_MULTIPLE_CHOICE
            }
            EMPTY => FT_FIELD_EMPTY,
            RATIO => {
                write_number(field_value, 0.5f64);
                if maxlen as usize >= 8 + 8 {
                    put_wide(field_value.byte_add(8), maxlen - 8, "1:2");
                }
                FT_NUMERIC_FLOATING
            }
            DAY => {
                write_parts(field_value, &[2024, 1, 2]);
                FT_DATE
            }
            CLOCK => {
                write_parts(field_value, &[3, 4, 5]);
                FT_TIME
            }
            STAMP => {
                write_number(field_value, 130_000_000_000_000_000u64);
                FT_DATETIME
            }
            FLAG => {
                write_number(field_value, 1i32);
                FT_BOOLEAN
            }
            DOWN => {
                write_number(field_value, unit_index);
                FT_NUMERIC_32
            }
            INI => {
                let ini_name = remembered().ini_name.clone();
                put_wide(field_value, maxlen, &ini_name);
                FT_STRINGW
            }
            VERSION => {
                let version = remembered().version.clone();
                put_wide(field_value, maxlen, &version);
                FT_STRINGW
            }
            PLAIN => {
                put_ansi(field_value.cast(), maxlen, b"plain ansi\0");
                FT_STRING
            }
            STATE => {
                let state = remembered().state.as_ref().map_or(-1, |(state, _)| *state);
                write_number(field_value, state);
                FT_NUMERIC_32
            }
            STATE_PATH => {
                let path = remembered()
                    .state
                    .as_ref()
                    .map_or_else(String::new, |(_, path)| path.clone());
                put_wide(field_value, maxlen, &path);
                FT_STRINGW
            }
            _ => FT_NO_SUCH_FIELD,
        }
    }
}

/// `void ContentStopGetValueW(WCHAR* FileName)`
///
/// # Safety
///
/// Called by the bridge only; it reads none of its arguments.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentStopGetValueW(_file_name: *mut u16) {
    STOPPED.store(true, Ordering::SeqCst);
}

/// `void ContentSendStateInformationW(int state, WCHAR* path)`
///
/// # Safety
///
/// `path` is zero-ended.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentSendStateInformationW(state: c_int, path: *mut u16) {
    // SAFETY: the SDK passes a zero-ended path.
    let (path, _) = unsafe { file_stem(path) };
    remembered().state = Some((state, path));
}

/// `void ContentPluginUnloading(void)`
///
/// # Safety
///
/// Called by the bridge only; it takes nothing.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ContentPluginUnloading() {
    let ini_name = remembered().ini_name.clone();
    if !ini_name.is_empty() {
        // Whether this was called at all is the only thing a test can see of
        // unloading, since nothing answers afterwards.
        let marker = std::fs::File::create(format!("{ini_name}.unloaded"))
            .and_then(|mut file| file.write_all(b"unloaded\n"));
        if let Err(error) = marker {
            eprintln!("tcbridge-fixture: could not write the unload marker: {error}");
        }
    }
}

/// The file name at `pointer` and its lower-cased stem, without extension.
///
/// # Safety
///
/// `pointer` is zero-ended.
unsafe fn file_stem(pointer: *mut u16) -> (String, String) {
    let mut length = 0;
    // SAFETY: walks from `pointer` over the zero-ended string the caller vouches for.
    while unsafe { *pointer.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: `length` units were just read, so they are all readable.
    let file = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) });
    let stem = Path::new(&file)
        .file_stem()
        .map_or(String::new(), |stem| stem.to_string_lossy().into_owned())
        .to_lowercase();
    (file, stem)
}

/// Copies `bytes`, zero included, into `target`, cutting it to `maxlen - 1`
/// bytes when it is longer.
///
/// # Safety
///
/// `target` has room for `maxlen` bytes.
unsafe fn put_ansi(target: *mut u8, maxlen: c_int, bytes: &[u8]) {
    if maxlen <= 0 || target.is_null() {
        return;
    }
    let room = maxlen as usize - 1;
    let copied = bytes.len().min(room);
    // SAFETY: at most `room` bytes go to `target`, and a zero after them.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, copied);
        *target.add(copied) = 0;
    }
}

/// `text` as UTF-16 with its zero into `target`, when it fits.
///
/// # Safety
///
/// `target` has room for `maxlen` bytes.
unsafe fn put_wide(target: *mut c_void, maxlen: c_int, text: &str) {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    if maxlen <= 0 || target.is_null() || units.len() * 2 > maxlen as usize {
        return;
    }
    // SAFETY: the check above bounds the copy to the `maxlen` bytes the caller vouches for.
    unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), target.cast::<u16>(), units.len()) };
}

/// # Safety
///
/// `target` has room for a `T`.
unsafe fn write_number<T>(target: *mut c_void, value: T) {
    // SAFETY: a plain store of the size the caller vouches for.
    unsafe { target.cast::<T>().write(value) };
}

/// # Safety
///
/// `target` has room for `parts.len() * 2` bytes.
unsafe fn write_parts(target: *mut c_void, parts: &[u16]) {
    // SAFETY: as vouched for by the caller.
    unsafe { std::ptr::copy_nonoverlapping(parts.as_ptr(), target.cast::<u16>(), parts.len()) };
}

fn wait_for_stop() -> bool {
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        if STOPPED.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

// ---------------------------------------------------------------------------
// Viewer (WLX) exports, added for the P2-c hang isolation test.
//
// The same DLL also stands in for a viewer plugin that never returns from
// `ListLoadW`: a plugin stuck there holds the bridge's viewer thread (and its
// bridge process), which is exactly what the host's watchdog has to survive.
// `ListGetDetectString` reports the empty detect string ("every file"), so
// the host tries this viewer for whatever file is handed to it.

/// `HWND __stdcall ListLoadW(HWND ParentWin, WCHAR* FileToLoad, int ShowFlags)`
///
/// Never returns: the stand-in for a viewer plugin hung in `ListLoadW`.
///
/// # Safety
///
/// Called by the bridge with the arguments the SDK gives; this fixture
/// ignores them.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ListLoadW(
    _parent: *mut c_void,
    _file: *const u16,
    _show_flags: c_int,
) -> *mut c_void {
    std::thread::sleep(Duration::from_secs(120));
    std::ptr::null_mut()
}

/// `void __stdcall ListCloseWindow(HWND ListWin)` — no window was ever made.
///
/// # Safety
///
/// Called by the bridge with the window handle the SDK gives (none here).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ListCloseWindow(_window: *mut c_void) {}

/// `void __stdcall ListGetDetectString(char* DetectString, int maxlen)` —
/// writes the empty string: "this viewer takes every file".
///
/// # Safety
///
/// `buffer` is a writable buffer of `maxlen` bytes, as the SDK specifies.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ListGetDetectString(buffer: *mut c_char, maxlen: c_int) {
    if !buffer.is_null() && maxlen > 0 {
        // SAFETY: the caller gives `buffer` room for `maxlen` bytes; one
        // zero byte is written inside it.
        unsafe { *buffer = 0 };
    }
}

fn crash() -> c_int {
    // SAFETY: deliberate: the process ends here with the status an access
    // violation produces, which is the crash the tests ask for. Ending it
    // through the system call keeps the fixture free of undefined behaviour.
    unsafe {
        TerminateProcess(GetCurrentProcess(), 0xC000_0005);
    }
    std::process::abort()
}
