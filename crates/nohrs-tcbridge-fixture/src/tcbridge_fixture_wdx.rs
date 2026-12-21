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
// The fixture's scratch tree is built with plain file writes on purpose: it
// stands in for someone else's plugin, not for the app's own file operations.
#![allow(clippy::disallowed_methods)]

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
    fn SetLastError(error: u32);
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
// Viewer (WLX) exports, added for the P2-c hang isolation test and the
// P2-d thumbnail test.
//
// `ListLoadW` stands in for a viewer plugin that never returns when the file
// name contains `hang`: a plugin stuck there holds the bridge's viewer thread
// (and its bridge process), which is exactly what the host's watchdog has to
// survive. Other files get no window.
//
// `ListGetPreviewBitmapW` stands in for a viewer plugin that makes its own
// thumbnails: a visible pattern (checkerboard, yellow border, red centre)
// is drawn into a 32-bit DIB section sized to the request (at most 96×64).
//
// `ListGetDetectString` reports the empty detect string ("every file"), so
// the host tries this viewer for whatever file is handed to it.

#[repr(C)]
struct FixtureBitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateDIBSection(
        hdc: *mut c_void,
        bitmap_info: *const FixtureBitmapInfoHeader,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn LoadIconW(instance: *mut c_void, icon: *const u16) -> *mut c_void;
    fn CopyIcon(icon: *mut c_void) -> *mut c_void;
}

/// Whether the zero-ended UTF-16 file path contains `needle` (ASCII,
/// case-insensitive).
///
/// # Safety
///
/// `file` is null or a zero-ended UTF-16 string, as the SDK specifies.
unsafe fn wide_contains(file: *const u16, needle: &str) -> bool {
    if file.is_null() {
        return false;
    }
    let mut length = 0usize;
    // SAFETY: a zero-ended string; the bound stops on a runaway pointer.
    while unsafe { *file.add(length) } != 0 {
        length += 1;
        if length > 32768 {
            return false;
        }
    }
    // SAFETY: `length` code units were just read from `file`, all valid.
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(file, length) });
    text.to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// `HWND __stdcall ListLoadW(HWND ParentWin, WCHAR* FileToLoad, int ShowFlags)`
///
/// Sleeps two minutes when the file name contains `hang` (the stand-in for a
/// hung viewer); otherwise returns no window, as a plugin that cannot show
/// this file would.
///
/// # Safety
///
/// Called by the bridge with the arguments the SDK gives; `file` is a
/// zero-ended UTF-16 path.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ListLoadW(
    _parent: *mut c_void,
    file: *const u16,
    _show_flags: c_int,
) -> *mut c_void {
    // SAFETY: the bridge passes the SDK's zero-ended path.
    if unsafe { wide_contains(file, "hang") } {
        std::thread::sleep(Duration::from_secs(120));
    }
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

/// `HBITMAP __stdcall ListGetPreviewBitmapW(WCHAR* FileToLoad, int width, int height, char* contentbuf, int contentbuflen)`
///
/// Returns a freshly made DIB section with a checkerboard pattern, a yellow
/// border and a red centre square, at most 96×64 and within the requested
/// box. The caller (TC, or the bridge) owns the HBITMAP and deletes it.
///
/// # Safety
///
/// Called by the bridge with a zero-ended UTF-16 path and the SDK's sizes;
/// `contentbuf` is not read here.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn ListGetPreviewBitmapW(
    _file: *const u16,
    width: c_int,
    height: c_int,
    _contentbuf: *mut c_char,
    _contentbuflen: c_int,
) -> *mut c_void {
    let out_w = width.clamp(16, 96);
    let out_h = height.clamp(16, 64);
    let header = FixtureBitmapInfoHeader {
        size: std::mem::size_of::<FixtureBitmapInfoHeader>() as u32,
        width: out_w,
        height: out_h,
        planes: 1,
        bit_count: 32,
        compression: 0, // BI_RGB
        size_image: (out_w * out_h * 4) as u32,
        x_pels_per_meter: 0,
        y_pels_per_meter: 0,
        clr_used: 0,
        clr_important: 0,
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: a screen DC is asked for (may be null, which CreateDIBSection
    // accepts) and released again right after; the header is a live local,
    // and the returned bits pointer is checked before being written to.
    let screen = unsafe { GetDC(std::ptr::null_mut()) };
    // SAFETY: `header` lives through the call; DIB_RGB_COLORS is 0.
    let bitmap =
        unsafe { CreateDIBSection(screen, &header, 0, &mut bits, std::ptr::null_mut(), 0) };
    if !screen.is_null() {
        // SAFETY: `screen` came from GetDC just above and is released once.
        unsafe { ReleaseDC(std::ptr::null_mut(), screen) };
    }
    if bitmap.is_null() || bits.is_null() {
        return std::ptr::null_mut();
    }
    let pixels = out_w as usize * out_h as usize;
    // SAFETY: `CreateDIBSection` returned a writable 32-bit DIB of
    // `out_w * out_h` pixels through `bits`.
    let target = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, pixels * 4) };
    for y in 0..out_h {
        for x in 0..out_w {
            let border = x < 3 || y < 3 || x >= out_w - 3 || y >= out_h - 3;
            let centre = (x - out_w / 2).abs() < 9 && (y - out_h / 2).abs() < 7;
            let (r, g, b) = if border {
                (245, 205, 40) // yellow frame
            } else if centre {
                (225, 35, 45) // red block in the middle
            } else if (x / 8 + y / 8) % 2 == 0 {
                (40, 110, 235) // blue checks
            } else {
                (245, 130, 30) // orange checks
            };
            let at = (y as usize * out_w as usize + x as usize) * 4;
            target[at] = b;
            target[at + 1] = g;
            target[at + 2] = r;
            target[at + 3] = 0xFF;
        }
    }
    bitmap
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

// ---------------------------------------------------------------------------
// The file system (WFX) side, for P3-b/P3-c: a small tree backed by a real
// directory under the temp folder, so that reads, transfers, writes, execute,
// preview bitmaps and content columns can all be exercised against a real
// plugin without a network server.
//
//   \                  the root
//     子目录            a folder (with `inside.txt` and `Deeper\leaf.txt`)
//     Empty Folder      a folder whose listing is ERROR_NO_MORE_FILES
//     alpha.txt         1234 bytes
//     beta.bin          5,000,000 bytes
//     中文 文件.log     42 bytes, reported with no time
//     Report.pdf        2048 bytes (opening it navigates to \子目录, testing
//                       FS_EXEC_SYMLINK; other files return FS_EXEC_YOURSELF)
//
// The tree lives at `%TEMP%\luma-wfx-fixture` (or `LUMA_WFX_FIXTURE_ROOT`);
// removing that folder makes the next listing seed it again. Layouts below are
// written from `fsplugin.h` 2.1 on their own, like the content and viewer
// parts above.
// ---------------------------------------------------------------------------

const WFX_ERROR_FILE_NOT_FOUND: u32 = 2;
const WFX_ERROR_NO_MORE_FILES: u32 = 18;
const WFX_FS_FILE_OK: i32 = 0;
const WFX_FS_FILE_EXISTS: i32 = 1;
const WFX_FS_FILE_NOTFOUND: i32 = 2;
const WFX_FS_FILE_READERROR: i32 = 3;
const WFX_FS_FILE_WRITEERROR: i32 = 4;
const WFX_FS_COPYFLAGS_OVERWRITE: i32 = 1;
const WFX_FS_FILE_USERABORT: i32 = 5;

const WFX_FT_NOMOREFIELDS: i32 = 0;
const WFX_FT_NUMERIC_64: i32 = 2;
const WFX_FT_BOOLEAN: i32 = 6;
const WFX_FT_MULTIPLECHOICE: i32 = 7;
const WFX_FT_STRING: i32 = 8;
const WFX_FT_STRINGW: i32 = 11;
const WFX_FT_NOSUCHFIELD: i32 = -1;
const WFX_FT_FILEERROR: i32 = -2;
const WFX_FT_FIELDEMPTY: i32 = -3;

const WFX_FS_BITMAP_NONE: i32 = 0;
const WFX_FS_BITMAP_EXTRACTED: i32 = 1;
const WFX_FS_EXEC_OK: i32 = 0;
const WFX_FS_EXEC_YOURSELF: i32 = -1;
const WFX_FS_EXEC_SYMLINK: i32 = -2;

/// `WIN32_FIND_DATAW`: 592 bytes; names start at offset 44.
#[repr(C)]
pub struct WfxFindData {
    attributes: u32,
    creation_time: [u32; 2],
    last_access_time: [u32; 2],
    last_write_time: [u32; 2],
    size_high: u32,
    size_low: u32,
    reserved0: u32,
    reserved1: u32,
    file_name: [u16; 260],
    alternate_name: [u16; 14],
}

struct WfxEntry {
    name: String,
    directory: bool,
    size: u64,
    written: Option<u64>,
}

struct WfxSearch {
    entries: Vec<WfxEntry>,
    next: usize,
}

fn wfx_root() -> std::path::PathBuf {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        if let Ok(custom) = std::env::var("LUMA_WFX_FIXTURE_ROOT")
            && std::path::Path::new(&custom).is_absolute()
        {
            let _ = std::fs::create_dir_all(&custom);
            return std::path::PathBuf::from(custom);
        }
        let candidate = std::env::temp_dir().join("luma-wfx-fixture");
        if std::fs::create_dir_all(&candidate).is_ok() {
            return candidate;
        }
        // Some sandboxes make `%TEMP%` read-only for child processes; the
        // fixture's own scratch folder under the repository is the fallback.
        let fallback =
            std::path::PathBuf::from("D:/BoBO/prime-files/target/verify/wfx-fixture-root");
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    })
    .clone()
}

fn wfx_seed() -> std::path::PathBuf {
    let root = wfx_root();
    if !root.join("alpha.txt").exists() {
        let _ = std::fs::create_dir_all(root.join("子目录").join("Deeper"));
        let _ = std::fs::create_dir_all(root.join("Empty Folder"));
        let _ = std::fs::write(root.join("alpha.txt"), vec![b'a'; 1234]);
        let _ = std::fs::write(root.join("beta.bin"), vec![b'b'; 5_000_000]);
        let _ = std::fs::write(root.join("中文 文件.log"), vec![b'l'; 42]);
        let _ = std::fs::write(root.join("Report.pdf"), vec![b'p'; 2048]);
        let _ = std::fs::write(root.join("子目录").join("inside.txt"), b"inside\n");
        let _ = std::fs::write(root.join("子目录").join("Deeper").join("leaf.txt"), b"l");
    }
    root
}

/// The real path behind a plugin path, or `None` for a path trying to climb
/// out of the fixture root.
fn wfx_backing(internal: &str) -> Option<std::path::PathBuf> {
    if !internal.starts_with('\\') {
        return None;
    }
    let mut path = wfx_root();
    for part in internal.trim_start_matches('\\').split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') || part.contains('/') {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn wfx_text(pointer: *const u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let mut units: Vec<u16> = Vec::new();
    for index in 0..4096 {
        // SAFETY: the caller passes a zero-ended UTF-16 string; stop at its
        // zero or at a sane bound, whichever comes first.
        let unit = unsafe { *pointer.add(index) };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

fn wfx_write_text(pointer: *mut u16, capacity: usize, text: &str) {
    if pointer.is_null() || capacity == 0 {
        return;
    }
    // SAFETY: the caller passes a writable WCHAR buffer of at least
    // `capacity` units; it is zeroed here and then filled up to capacity-1.
    unsafe { std::ptr::write_bytes(pointer, 0, capacity) };
    let units: Vec<u16> = text.encode_utf16().take(capacity - 1).collect();
    // SAFETY: `units.len() <= capacity - 1` and the buffer is writable.
    unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), pointer, units.len()) };
}

fn wfx_write_ansi(pointer: *mut c_char, max_length: c_int, text: &str) {
    if pointer.is_null() || max_length <= 0 {
        return;
    }
    let capacity = max_length as usize;
    // SAFETY: the caller passes a writable ANSI buffer of `max_length` bytes.
    unsafe { std::ptr::write_bytes(pointer as *mut u8, 0, capacity) };
    let bytes = text.as_bytes();
    let count = bytes.len().min(capacity - 1);
    // SAFETY: `count <= capacity - 1` and the buffer is writable.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, count) };
}

fn wfx_ticks(time: std::time::SystemTime) -> Option<u64> {
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((since.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(since.subsec_nanos()) / 100)
}

fn wfx_entries(internal: &str) -> Result<Vec<WfxEntry>, u32> {
    let root = wfx_seed();
    let _ = root;
    let backing = wfx_backing(internal).ok_or(WFX_ERROR_FILE_NOT_FOUND)?;
    if !backing.is_dir() {
        return Err(WFX_ERROR_FILE_NOT_FOUND);
    }
    let mut entries = Vec::new();
    if internal == "\\" {
        // A few plugins still hand out the dot entries; the bridge filters
        // them out, and the root listing checks just that.
        entries.push(WfxEntry {
            name: ".".into(),
            directory: true,
            size: 0,
            written: None,
        });
        entries.push(WfxEntry {
            name: "..".into(),
            directory: true,
            size: 0,
            written: None,
        });
    }
    let read = std::fs::read_dir(&backing).map_err(|_| WFX_ERROR_FILE_NOT_FOUND)?;
    let mut found: Vec<WfxEntry> = Vec::new();
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        let Ok(metadata) = item.metadata() else {
            continue;
        };
        let directory = metadata.is_dir();
        let written = if name == "中文 文件.log" {
            None
        } else {
            metadata.modified().ok().and_then(wfx_ticks)
        };
        found.push(WfxEntry {
            name,
            directory,
            size: if directory { 0 } else { metadata.len() },
            written,
        });
    }
    found.sort_by(|left, right| left.name.cmp(&right.name));
    entries.extend(found);
    Ok(entries)
}

fn wfx_fill(data: *mut WfxFindData, entry: &WfxEntry) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` is the caller's WIN32_FIND_DATAW, writable for its full
    // 592 bytes; zeroing it first clears the names and unused fields.
    unsafe { std::ptr::write_bytes(data, 0, 1) };
    // SAFETY: `data` is non-null and points to a live struct just cleared.
    let target = unsafe { &mut *data };
    target.attributes = if entry.directory { 0x10 } else { 0x20 };
    target.size_high = (entry.size >> 32) as u32;
    target.size_low = entry.size as u32;
    if let Some(ticks) = entry.written {
        target.last_write_time = [ticks as u32, (ticks >> 32) as u32];
    }
    let units: Vec<u16> = entry.name.encode_utf16().take(259).collect();
    target.file_name[..units.len()].copy_from_slice(&units);
}

fn wfx_copy_tree(source: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::fs::create_dir_all(target)?;
        for item in std::fs::read_dir(source)? {
            let item = item?;
            wfx_copy_tree(&item.path(), &target.join(item.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(source, target).map(|_| ())
    }
}

fn wfx_remove_tree(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsInitW`; the progress callback is kept so that
/// `FsGetFileW`/`FsPutFileW` can report progress the way the SDK asks.
pub unsafe extern "system" fn FsInitW(
    _plugin_nr: c_int,
    progress: *mut c_void,
    _log: *mut c_void,
    _request: *mut c_void,
) -> c_int {
    PROGRESS_PROC.store(progress as usize, Ordering::SeqCst);
    0
}

/// The `tProgressProcW` the bridge passed to `FsInitW`, as an address (`0`
/// before `FsInitW`).
static PROGRESS_PROC: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Calls the bridge's `tProgressProcW` when it was given; its non-zero answer
/// means the user cancelled.
fn wfx_progress(source: &str, target: &str, percent: c_int) -> c_int {
    let address = PROGRESS_PROC.load(Ordering::SeqCst);
    if address == 0 {
        return 0;
    }
    let callback: unsafe extern "system" fn(c_int, *mut u16, *mut u16, c_int) -> c_int =
        // SAFETY: the address is the callback pointer the bridge passed to
        // `FsInitW`, whose signature is `tProgressProcW`.
        unsafe { std::mem::transmute(address) };
    let mut source: Vec<u16> = source.encode_utf16().chain(std::iter::once(0)).collect();
    let mut target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings are zero-ended and live through the call.
    unsafe { callback(0, source.as_mut_ptr(), target.as_mut_ptr(), percent) }
}

/// Reports 0 → 33 → 66 → 100 % (pausing a little at each step so the host's
/// progress dialog is observable) for `beta.bin`, and just 0 → 100 for the
/// other files. Returns `true` when the callback asked to abort.
fn wfx_transfer_progress(source: &str, target: &str, slow: bool) -> bool {
    if wfx_progress(source, target, 0) != 0 {
        return true;
    }
    if slow {
        for percent in [33, 66] {
            std::thread::sleep(Duration::from_millis(2500));
            if wfx_progress(source, target, percent) != 0 {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(2500));
    }
    wfx_progress(source, target, 100) != 0
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsSetDefaultParams`; the pointer is not read.
pub unsafe extern "system" fn FsSetDefaultParams(_parameters: *mut c_void) {}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsGetDefRootName`; `buffer` must be writable for
/// `max_length` bytes.
pub unsafe extern "system" fn FsGetDefRootName(buffer: *mut c_char, max_length: c_int) {
    wfx_write_ansi(buffer, max_length, "LumaFixture");
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsFindFirstW`; `path` must be a zero-ended UTF-16
/// string and `data` writable for one `WIN32_FIND_DATAW`.
pub unsafe extern "system" fn FsFindFirstW(path: *mut u16, data: *mut WfxFindData) -> *mut c_void {
    if path.is_null() {
        // SAFETY: tells the bridge why the search did not start.
        unsafe { SetLastError(WFX_ERROR_FILE_NOT_FOUND) };
        return (-1_isize) as *mut c_void;
    }
    let text = wfx_text(path);
    let entries = match wfx_entries(&text) {
        Ok(entries) => entries,
        Err(code) => {
            // SAFETY: tells the bridge why the search did not start.
            unsafe { SetLastError(code) };
            return (-1_isize) as *mut c_void;
        }
    };
    if entries.is_empty() {
        // The SDK's way of saying "this directory is empty".
        // SAFETY: as above.
        unsafe { SetLastError(WFX_ERROR_NO_MORE_FILES) };
        return (-1_isize) as *mut c_void;
    }
    wfx_fill(data, &entries[0]);
    Box::into_raw(Box::new(WfxSearch { entries, next: 1 })) as *mut c_void
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsFindNextW`; `handle` must come from
/// `FsFindFirstW` and `data` be writable for one `WIN32_FIND_DATAW`.
pub unsafe extern "system" fn FsFindNextW(handle: *mut c_void, data: *mut WfxFindData) -> i32 {
    if handle.is_null() || handle == (-1_isize) as *mut c_void {
        return 0;
    }
    // SAFETY: `handle` came from `FsFindFirstW` via `Box::into_raw` above.
    let search = unsafe { &mut *(handle as *mut WfxSearch) };
    if search.next >= search.entries.len() {
        return 0;
    }
    wfx_fill(data, &search.entries[search.next]);
    search.next += 1;
    1
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsFindClose`; `handle` must come from
/// `FsFindFirstW` and not have been closed already.
pub unsafe extern "system" fn FsFindClose(handle: *mut c_void) -> c_int {
    if handle.is_null() || handle == (-1_isize) as *mut c_void {
        return 0;
    }
    // SAFETY: `handle` came from `Box::into_raw` in `FsFindFirstW` and is
    // closed exactly once by the bridge.
    drop(unsafe { Box::from_raw(handle as *mut WfxSearch) });
    0
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsMkDirW`; `path` is a zero-ended UTF-16 path.
pub unsafe extern "system" fn FsMkDirW(path: *mut u16) -> i32 {
    let text = wfx_text(path);
    let Some(backing) = wfx_backing(&text) else {
        return 0;
    };
    i32::from(std::fs::create_dir(&backing).is_ok())
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsRemoveDirW`; `path` is a zero-ended UTF-16 path.
pub unsafe extern "system" fn FsRemoveDirW(path: *mut u16) -> i32 {
    let text = wfx_text(path);
    let Some(backing) = wfx_backing(&text) else {
        return 0;
    };
    i32::from(std::fs::remove_dir(&backing).is_ok())
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsDeleteFileW`; `path` is a zero-ended UTF-16 path.
pub unsafe extern "system" fn FsDeleteFileW(path: *mut u16) -> i32 {
    let text = wfx_text(path);
    let Some(backing) = wfx_backing(&text) else {
        return 0;
    };
    i32::from(std::fs::remove_file(&backing).is_ok())
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsPutFileW`; both names are zero-ended UTF-16
/// strings, the first local, the second inside the plugin.
pub unsafe extern "system" fn FsPutFileW(local: *mut u16, remote: *mut u16, flags: c_int) -> c_int {
    let local = std::path::PathBuf::from(wfx_text(local));
    let remote = wfx_text(remote);
    let Some(backing) = wfx_backing(&remote) else {
        return WFX_FS_FILE_WRITEERROR;
    };
    if !local.is_file() {
        return WFX_FS_FILE_READERROR;
    }
    if backing.exists() && flags & WFX_FS_COPYFLAGS_OVERWRITE == 0 {
        return WFX_FS_FILE_EXISTS;
    }
    if let Some(parent) = backing.parent()
        && !parent.is_dir()
    {
        return WFX_FS_FILE_WRITEERROR;
    }
    let slow = local
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("beta.bin"));
    if wfx_transfer_progress(&local.to_string_lossy(), &remote, slow) {
        return WFX_FS_FILE_USERABORT;
    }
    match std::fs::copy(&local, &backing) {
        Ok(_) => WFX_FS_FILE_OK,
        Err(_) => WFX_FS_FILE_WRITEERROR,
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsGetFileW`; both names are zero-ended UTF-16
/// strings, the first inside the plugin, the second local. `ri` is ignored.
pub unsafe extern "system" fn FsGetFileW(
    remote: *mut u16,
    local: *mut u16,
    flags: c_int,
    _info: *mut c_void,
) -> c_int {
    let remote = wfx_text(remote);
    let local = std::path::PathBuf::from(wfx_text(local));
    let Some(backing) = wfx_backing(&remote) else {
        return WFX_FS_FILE_NOTFOUND;
    };
    if !backing.is_file() {
        return WFX_FS_FILE_NOTFOUND;
    }
    if local.exists() && flags & WFX_FS_COPYFLAGS_OVERWRITE == 0 {
        return WFX_FS_FILE_EXISTS;
    }
    let slow = remote.eq_ignore_ascii_case("\\beta.bin");
    if wfx_transfer_progress(&remote, &local.to_string_lossy(), slow) {
        return WFX_FS_FILE_USERABORT;
    }
    match std::fs::copy(&backing, &local) {
        Ok(_) => WFX_FS_FILE_OK,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            WFX_FS_FILE_WRITEERROR
        }
        Err(_) => WFX_FS_FILE_WRITEERROR,
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsRenMovFileW`; both names are zero-ended UTF-16
/// strings; `old_info` is ignored.
pub unsafe extern "system" fn FsRenMovFileW(
    old: *mut u16,
    new: *mut u16,
    move_it: i32,
    overwrite: i32,
    _info: *mut c_void,
) -> c_int {
    let old_text = wfx_text(old);
    let new_text = wfx_text(new);
    let Some(old_backing) = wfx_backing(&old_text) else {
        return WFX_FS_FILE_NOTFOUND;
    };
    let Some(new_backing) = wfx_backing(&new_text) else {
        return WFX_FS_FILE_WRITEERROR;
    };
    if !old_backing.exists() {
        return WFX_FS_FILE_NOTFOUND;
    }
    if new_backing.exists() {
        if overwrite == 0 {
            return WFX_FS_FILE_EXISTS;
        }
        if new_backing == old_backing {
            return WFX_FS_FILE_OK;
        }
        if wfx_remove_tree(&new_backing).is_err() {
            return WFX_FS_FILE_WRITEERROR;
        }
    }
    if move_it != 0 && std::fs::rename(&old_backing, &new_backing).is_ok() {
        return WFX_FS_FILE_OK;
    }
    if wfx_copy_tree(&old_backing, &new_backing).is_err() {
        return WFX_FS_FILE_WRITEERROR;
    }
    if move_it != 0 && wfx_remove_tree(&old_backing).is_err() {
        return WFX_FS_FILE_WRITEERROR;
    }
    WFX_FS_FILE_OK
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsExecuteFileW`; `remote` is a writable
/// zero-ended UTF-16 path and `verb` a zero-ended UTF-16 verb. `main_window`
/// is ignored.
pub unsafe extern "system" fn FsExecuteFileW(
    _main_window: *mut c_void,
    remote: *mut u16,
    verb: *mut u16,
) -> c_int {
    let path = wfx_text(remote);
    let verb = wfx_text(verb);
    if !verb.eq_ignore_ascii_case("open") {
        return WFX_FS_EXEC_OK;
    }
    if path == "\\" || path == "\\子目录" {
        return WFX_FS_EXEC_OK;
    }
    if path == "\\Report.pdf" {
        // A pretend symbolic link: clicking it goes to `\子目录`.
        wfx_write_text(remote, 1024, "\\子目录");
        return WFX_FS_EXEC_SYMLINK;
    }
    // Everything else: let the host download and open it locally.
    WFX_FS_EXEC_YOURSELF
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsGetPreviewBitmapW`; `remote` is a zero-ended
/// UTF-16 path and `returned` a writable out pointer for an HBITMAP.
pub unsafe extern "system" fn FsGetPreviewBitmapW(
    remote: *mut u16,
    width: c_int,
    height: c_int,
    returned: *mut *mut c_void,
) -> c_int {
    if returned.is_null() {
        return WFX_FS_BITMAP_NONE;
    }
    let path = wfx_text(remote);
    if path.is_empty() || path.ends_with("beta.bin") {
        return WFX_FS_BITMAP_NONE;
    }
    let out_w = width.clamp(16, 96) as u32;
    let out_h = height.clamp(16, 64) as u32;
    let header = FixtureBitmapInfoHeader {
        size: std::mem::size_of::<FixtureBitmapInfoHeader>() as u32,
        width: out_w as i32,
        height: -(out_h as i32),
        planes: 1,
        bit_count: 32,
        compression: 0,
        size_image: out_w * out_h * 4,
        x_pels_per_meter: 0,
        y_pels_per_meter: 0,
        clr_used: 0,
        clr_important: 0,
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: a screen DC is asked for and released again right after; the
    // header is a live local and the bits pointer is checked before writing.
    let screen = unsafe { GetDC(std::ptr::null_mut()) };
    // SAFETY: `header` lives through the call; DIB_RGB_COLORS is 0.
    let bitmap =
        unsafe { CreateDIBSection(screen, &header, 0, &mut bits, std::ptr::null_mut(), 0) };
    if !screen.is_null() {
        // SAFETY: `screen` came from GetDC just above and is released once.
        unsafe { ReleaseDC(std::ptr::null_mut(), screen) };
    }
    if bitmap.is_null() || bits.is_null() {
        return WFX_FS_BITMAP_NONE;
    }
    let pixels = (out_w * out_h) as usize;
    // SAFETY: `CreateDIBSection` returned a writable 32-bit DIB of
    // `out_w * out_h` pixels through `bits`.
    let target = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, pixels * 4) };
    let dir = wfx_backing(&path).is_some_and(|backing| backing.is_dir());
    for y in 0..out_h {
        for x in 0..out_w {
            let border = x < 2 || y < 2 || x >= out_w - 2 || y >= out_h - 2;
            let (r, g, b) = if border {
                (240, 190, 30)
            } else if dir {
                (220, 130, 20)
            } else if (x / 8 + y / 8) % 2 == 0 {
                (30, 150, 90)
            } else {
                (200, 230, 210)
            };
            let at = (y as usize * out_w as usize + x as usize) * 4;
            target[at] = b;
            target[at + 1] = g;
            target[at + 2] = r;
            target[at + 3] = 0xFF;
        }
    }
    // SAFETY: `returned` is the caller's writable out pointer.
    unsafe { *returned = bitmap };
    WFX_FS_BITMAP_EXTRACTED
}

/// Writes one ANSI field name and units; `FT_NOMOREFIELDS` past the list.
fn wfx_field(index: c_int, name: *mut c_char, units: *mut c_char, maxlen: c_int) -> c_int {
    let (kind, field, unit) = match index {
        0 => (WFX_FT_STRING, "Kind", ""),
        1 => (WFX_FT_NUMERIC_64, "Size", "bytes|KB"),
        2 => (WFX_FT_STRINGW, "Title", ""),
        3 => (WFX_FT_BOOLEAN, "Hidden?", ""),
        4 => (WFX_FT_MULTIPLECHOICE, "Rating", "Low|Medium|High"),
        _ => return WFX_FT_NOMOREFIELDS,
    };
    wfx_write_ansi(name, maxlen, field);
    wfx_write_ansi(units, maxlen, unit);
    kind
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsContentGetSupportedField`; `name` and `units`
/// must be writable for `maxlen` bytes each.
pub unsafe extern "system" fn FsContentGetSupportedField(
    index: c_int,
    name: *mut c_char,
    units: *mut c_char,
    maxlen: c_int,
) -> c_int {
    wfx_field(index, name, units, maxlen)
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsContentGetValueW`; `remote` is a zero-ended
/// UTF-16 path and `value` writable for `maxlen` bytes.
pub unsafe extern "system" fn FsContentGetValueW(
    remote: *mut u16,
    field: c_int,
    unit: c_int,
    value: *mut c_void,
    maxlen: c_int,
    _flags: c_int,
) -> c_int {
    if value.is_null() {
        return WFX_FT_FILEERROR;
    }
    let path = wfx_text(remote);
    let Some(backing) = wfx_backing(&path) else {
        return WFX_FT_FILEERROR;
    };
    let Ok(metadata) = std::fs::metadata(&backing) else {
        return WFX_FT_FILEERROR;
    };
    let name = backing
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let directory = metadata.is_dir();
    match field {
        0 => {
            let text = if directory { "Folder" } else { "File" };
            let bytes = text.as_bytes();
            let capacity = maxlen.max(0) as usize;
            if capacity == 0 {
                return WFX_FT_FILEERROR;
            }
            // SAFETY: `value` is writable for `maxlen` bytes.
            unsafe {
                std::ptr::write_bytes(value as *mut u8, 0, capacity);
                let count = bytes.len().min(capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), value as *mut u8, count);
            }
            WFX_FT_STRING
        }
        1 => {
            let size = if directory { 0 } else { metadata.len() };
            let shown = if unit == 1 { size / 1024 } else { size } as i64;
            // SAFETY: `value` is writable for at least 8 bytes and aligned.
            unsafe { *(value as *mut i64) = shown };
            WFX_FT_NUMERIC_64
        }
        2 => {
            if name == "alpha.txt" {
                return WFX_FT_FIELDEMPTY;
            }
            let text = format!("标题：{name}");
            let capacity = (maxlen.max(0) as usize) / 2;
            wfx_write_text(value as *mut u16, capacity, &text);
            WFX_FT_STRINGW
        }
        3 => {
            // SAFETY: `value` is writable for at least 4 bytes and aligned.
            unsafe { *(value as *mut i32) = 0 };
            WFX_FT_BOOLEAN
        }
        4 => {
            // Choice index 1 = Medium; the bridge maps it through the choices.
            // SAFETY: `value` is writable for `maxlen` bytes.
            unsafe { std::ptr::write_bytes(value as *mut u8, 0, maxlen.max(1) as usize) };
            // SAFETY: at least one byte was just zeroed.
            unsafe { *(value as *mut u8) = 1 };
            WFX_FT_MULTIPLECHOICE
        }
        _ => WFX_FT_NOSUCHFIELD,
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsContentPluginUnloading`; nothing is held.
pub unsafe extern "system" fn FsContentPluginUnloading() {}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsGetBackgroundFlags`; reads nothing.
pub unsafe extern "system" fn FsGetBackgroundFlags() -> c_int {
    3
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsStatusInfoW`; `remote` is a UTF-16 path this
/// fixture does not read. Only here so the bridge's start/end calls are
/// exercised.
pub unsafe extern "system" fn FsStatusInfoW(
    _remote: *mut u16,
    _start_end: c_int,
    _operation: c_int,
) {
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsDisconnectW`; the root is not read.
pub unsafe extern "system" fn FsDisconnectW(_root: *mut u16) -> i32 {
    1
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsSetAttrW`; the path is read, attributes ignored.
pub unsafe extern "system" fn FsSetAttrW(path: *mut u16, _attributes: c_int) -> i32 {
    let text = wfx_text(path);
    i32::from(wfx_backing(&text).is_some_and(|backing| backing.exists()))
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsSetTimeW`; the path is read, the times ignored.
pub unsafe extern "system" fn FsSetTimeW(
    path: *mut u16,
    _creation: *mut u64,
    _access: *mut u64,
    _write: *mut u64,
) -> i32 {
    let text = wfx_text(path);
    i32::from(wfx_backing(&text).is_some_and(|backing| backing.exists()))
}

/// `IDI_INFORMATION` from `winuser.h`; the other stock icons are beside it.
const IDI_ERROR: usize = 32513;
const IDI_QUESTION: usize = 32514;
const IDI_WARNING: usize = 32515;
const IDI_INFORMATION: usize = 32516;
const IDI_SHIELD: usize = 32518;

/// Loads one of Windows' stock icons as a shared `HICON` (never destroyed by
/// the caller).
///
/// # Safety
///
/// `LoadIconW` with a null instance and an integer resource id returns a
/// shared icon owned by the system, or null.
unsafe fn stock_icon(id: usize) -> *mut c_void {
    // SAFETY: as described above; the id is one of the `IDI_*` constants.
    unsafe { LoadIconW(std::ptr::null_mut(), id as *const u16) }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// Called by the bridge as `FsExtractCustomIconW`; `remote` is a zero-ended
/// UTF-16 path and `returned` a writable out slot for an HICON.
pub unsafe extern "system" fn FsExtractCustomIconW(
    remote: *mut u16,
    flags: c_int,
    returned: *mut *mut c_void,
) -> c_int {
    if returned.is_null() {
        return 0;
    }
    let path = wfx_text(remote);
    let name = path.rsplit('\\').next().unwrap_or("");
    let lower = name.to_ascii_lowercase();
    if lower == "report.pdf" && flags & 2 == 0 {
        // `FS_ICON_DELAYED`: the bridge asks again with `FS_ICONFLAG_BACKGROUND`.
        return 3;
    }
    let icon = if lower == "alpha.txt" {
        // A shared stock icon: the plugin still owns it, so the caller must
        // not destroy it (`FS_ICON_EXTRACTED`).
        // SAFETY: see `stock_icon`.
        unsafe { stock_icon(IDI_INFORMATION) }
    } else if lower == "report.pdf" {
        // SAFETY: see `stock_icon`.
        unsafe { stock_icon(IDI_WARNING) }
    } else if name == "子目录" {
        // SAFETY: see `stock_icon`.
        unsafe { stock_icon(IDI_SHIELD) }
    } else if lower == "empty folder" {
        // SAFETY: see `stock_icon`.
        unsafe { stock_icon(IDI_ERROR) }
    } else if name == "中文 文件.log" {
        // A copy the caller owns and must destroy (`FS_ICON_EXTRACTED_DESTROY`).
        // SAFETY: `CopyIcon` duplicates a live stock icon; the copy is freed by
        // the bridge with DestroyIcon after reading it.
        unsafe { CopyIcon(stock_icon(IDI_QUESTION)) }
    } else {
        std::ptr::null_mut()
    };
    if icon.is_null() {
        // `beta.bin` and anything not listed above: use the default icon.
        return 0;
    }
    // SAFETY: `returned` was checked non-null above and is the caller's out
    // slot for the HICON.
    unsafe { *returned = icon };
    if name == "中文 文件.log" { 2 } else { 1 }
}
