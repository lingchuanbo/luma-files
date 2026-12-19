#![cfg_attr(test, allow(dead_code))]

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use nohrs_core::telemetry::LogErr;
use windows::Win32::Foundation::{
    ERROR_SUCCESS, GetLastError, GlobalFree, HANDLE, HGLOBAL, SetLastError,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::w;

use super::file_ops::ClipMode;

pub(super) fn write(paths: &[String], mode: ClipMode) -> Result<()> {
    let files = Memory::new(&file_drop_bytes(paths)?)?;
    let effect = Memory::new(&drop_effect(mode).to_le_bytes())?;
    let effect_format = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    ensure!(
        effect_format != 0,
        "Could not register the file clipboard format"
    );
    let _clipboard = Clipboard::open()?;
    unsafe { EmptyClipboard()? };
    files.publish(CF_HDROP.0 as u32)?;
    if let Err(error) = effect.publish(effect_format) {
        unsafe { EmptyClipboard() }.log_err();
        return Err(error);
    }
    Ok(())
}

/// Reads the native file list another program put on the clipboard.
///
/// Explorer and image managers publish copied files as `CF_HDROP`, with the
/// copy/cut choice in `Preferred DropEffect`; there is often no text mirror at
/// all. The list is read as separate paths here because gpui's own fallback
/// concatenates the names without a separator, which turns several copied
/// pictures into one impossible path.
pub(super) fn read() -> Option<(ClipMode, Vec<PathBuf>)> {
    let _clipboard = Clipboard::open_for_read()?;
    let paths = read_file_list()?;
    Some((read_effect().unwrap_or(ClipMode::Copy), paths))
}

/// The system clipboard's change counter. It moves whenever any program
/// replaces or clears the clipboard, which is how the explorer can tell its own
/// retained copy apart from a newer one made somewhere else.
pub(super) fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Empties the clipboard for a cut that is consuming it, returning the counter
/// from just before the clear. If the clear fails, the old counter still names
/// the list the cut took, so a paste fallback can refuse to read it again.
pub(super) fn consume_for_cut() -> u32 {
    let before = sequence();
    if let Some(clipboard) = Clipboard::open_for_read() {
        if let Err(error) = unsafe { EmptyClipboard() } {
            tracing::warn!(%error, "could not empty the clipboard after a cut");
        }
        drop(clipboard);
    }
    before
}

fn read_file_list() -> Option<Vec<PathBuf>> {
    let handle = unsafe { GetClipboardData(CF_HDROP.0 as u32) }.ok()?;
    let global = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(global) };
    if pointer.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(global) };
    let bytes = if size == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec()
    };
    // Modern programs publish a wide list, which is parsed without trusting the
    // shell's shell-item state. The ANSI form (and anything unexpected) goes
    // through DragQueryFileW, which understands both.
    let paths = parse_wide_file_drop(&bytes).or_else(|| Some(shell_file_names(HDROP(pointer))));
    if let Err(error) = unsafe { GlobalUnlock(global) } {
        tracing::warn!(%error, "could not unlock the clipboard file list");
    }
    paths.filter(|paths| !paths.is_empty())
}

fn shell_file_names(hdrop: HDROP) -> Vec<PathBuf> {
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::new();
    for index in 0..count {
        let length = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
        if length == 0 {
            continue;
        }
        let mut buffer = vec![0u16; length + 1];
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(buffer.as_mut_slice())) } as usize;
        if copied == 0 {
            continue;
        }
        buffer.truncate(copied);
        paths.push(PathBuf::from(OsString::from_wide(&buffer)));
    }
    paths
}

// Splits the wide `CF_HDROP` payload at each null: the list ends at an empty
// name. A payload that is not wide, is shorter than its header, or has no empty
// terminator is refused so the caller can let the shell read it instead.
fn parse_wide_file_drop(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let header_size = std::mem::size_of::<DROPFILES>();
    if bytes.len() < header_size {
        return None;
    }
    let header = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<DROPFILES>()) };
    if !header.fWide.as_bool() {
        return None;
    }
    let offset = header.pFiles as usize;
    if offset < header_size || offset > bytes.len() {
        return None;
    }
    let units: Vec<u16> = bytes[offset..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let mut paths = Vec::new();
    let mut start = 0;
    for (index, unit) in units.iter().enumerate() {
        if *unit != 0 {
            continue;
        }
        if index == start {
            return Some(paths);
        }
        paths.push(PathBuf::from(OsString::from_wide(&units[start..index])));
        start = index + 1;
    }
    None
}

fn read_effect() -> Option<ClipMode> {
    let format = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    if format == 0 {
        return None;
    }
    let bytes = read_global_bytes(format)?;
    let effect = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    Some(effect_mode(effect))
}

fn effect_mode(effect: u32) -> ClipMode {
    if effect & DROPEFFECT_MOVE.0 != 0 {
        ClipMode::Cut
    } else {
        ClipMode::Copy
    }
}

fn read_global_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let global = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(global) };
    if pointer.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(global) };
    let bytes = if size == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec()
    };
    if let Err(error) = unsafe { GlobalUnlock(global) } {
        tracing::warn!(%error, "could not unlock a clipboard format");
    }
    Some(bytes)
}

fn drop_effect(mode: ClipMode) -> u32 {
    match mode {
        ClipMode::Copy => DROPEFFECT_COPY.0,
        ClipMode::Cut => DROPEFFECT_MOVE.0,
    }
}

fn file_drop_bytes(paths: &[String]) -> Result<Vec<u8>> {
    ensure!(!paths.is_empty(), "No files selected");
    let header = DROPFILES {
        pFiles: std::mem::size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    let mut bytes = vec![0; std::mem::size_of::<DROPFILES>()];
    unsafe { std::ptr::write_unaligned(bytes.as_mut_ptr().cast::<DROPFILES>(), header) };
    for path in paths {
        ensure!(
            Path::new(path).is_absolute(),
            "File clipboard requires an absolute path"
        );
        ensure!(!path.contains('\0'), "File path contains a null character");
        for unit in std::ffi::OsStr::new(path).encode_wide().chain(Some(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    Ok(bytes)
}

struct Clipboard;

impl Clipboard {
    fn open() -> Result<Self> {
        let owner = unsafe { GetActiveWindow() };
        ensure!(
            !owner.0.is_null(),
            "No active window for the file clipboard"
        );
        unsafe { OpenClipboard(Some(owner)) }.context("Could not open the file clipboard")?;
        Ok(Self)
    }

    fn open_for_read() -> Option<Self> {
        unsafe { OpenClipboard(None) }.ok()?;
        Some(Self)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() }.log_err();
    }
}

struct Memory(HGLOBAL);

impl Memory {
    fn new(bytes: &[u8]) -> Result<Self> {
        let memory = Self(unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? });
        let target = unsafe { GlobalLock(memory.0) };
        ensure!(!target.is_null(), "Could not lock file clipboard memory");
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
            SetLastError(ERROR_SUCCESS);
            if GlobalUnlock(memory.0).is_err() && GetLastError() != ERROR_SUCCESS {
                return Err(windows::core::Error::from_win32().into());
            }
        }
        Ok(memory)
    }

    fn publish(self, format: u32) -> Result<()> {
        unsafe { SetClipboardData(format, Some(HANDLE(self.0.0))) }?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { GlobalFree(Some(self.0)) }.log_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_drop_has_a_wide_header_and_separate_null_terminated_paths() {
        let paths = vec![
            "C:\\项目\\文件 a.txt".into(),
            "\\\\server\\share\\folder".into(),
        ];
        let bytes = file_drop_bytes(&paths).unwrap();
        let header = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<DROPFILES>()) };
        assert_eq!(std::mem::size_of::<DROPFILES>(), header.pFiles as usize);
        assert!(header.fWide.as_bool());
        let names: Vec<u16> = bytes[header.pFiles as usize..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(
            "C:\\项目\\文件 a.txt\0\\\\server\\share\\folder\0\0",
            String::from_utf16(&names).unwrap()
        );
    }

    #[test]
    fn file_drop_rejects_empty_relative_and_embedded_null_paths() {
        for paths in [
            vec![],
            vec!["relative.txt".into()],
            vec!["C:\\a\0b.txt".into()],
        ] {
            assert!(file_drop_bytes(&paths).is_err());
        }
    }

    #[test]
    fn copy_and_cut_publish_distinct_shell_effects() {
        assert_eq!(DROPEFFECT_COPY.0, drop_effect(ClipMode::Copy));
        assert_eq!(DROPEFFECT_MOVE.0, drop_effect(ClipMode::Cut));
    }

    #[test]
    fn a_wide_file_list_keeps_every_path_separate() {
        let paths = vec![
            r"E:\图库\Pixcall\a.png".to_string(),
            r"E:\图库\Pixcall\b c.jpg".to_string(),
            r"\\server\share\图片.webp".to_string(),
        ];
        let bytes = file_drop_bytes(&paths).unwrap();
        let parsed: Vec<String> = parse_wide_file_drop(&bytes)
            .expect("the wide list parses")
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(parsed, paths, "several copied pictures stay separate paths");
    }

    #[test]
    fn an_unterminated_or_ansi_file_list_is_left_to_the_shell() {
        let bytes = file_drop_bytes(&[r"C:\a.png".into()]).unwrap();
        let without_last_terminator = &bytes[..bytes.len() - 2];
        assert!(parse_wide_file_drop(without_last_terminator).is_none());

        let mut ansi = bytes.clone();
        let mut header = unsafe { std::ptr::read_unaligned(ansi.as_ptr().cast::<DROPFILES>()) };
        header.fWide = false.into();
        unsafe { std::ptr::write_unaligned(ansi.as_mut_ptr().cast::<DROPFILES>(), header) };
        assert!(parse_wide_file_drop(&ansi).is_none());
        assert!(parse_wide_file_drop(&bytes[..4]).is_none());
    }

    #[test]
    fn the_native_effect_says_cut_only_when_move_is_set() {
        assert_eq!(effect_mode(DROPEFFECT_COPY.0), ClipMode::Copy);
        assert_eq!(effect_mode(DROPEFFECT_MOVE.0), ClipMode::Cut);
        assert_eq!(
            effect_mode(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0),
            ClipMode::Cut
        );
        assert_eq!(effect_mode(0), ClipMode::Copy);
    }

    #[test]
    fn native_memory_preserves_the_file_drop_payload() {
        let bytes = file_drop_bytes(&["C:\\资料\\a.txt".into()]).unwrap();
        let memory = Memory::new(&bytes).unwrap();
        let pointer = unsafe { GlobalLock(memory.0) };
        assert!(!pointer.is_null());
        let stored = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), bytes.len()) };
        assert_eq!(bytes.as_slice(), stored);
        unsafe {
            SetLastError(ERROR_SUCCESS);
            let result = GlobalUnlock(memory.0);
            assert!(result.is_ok() || GetLastError() == ERROR_SUCCESS);
        }
        let _writer: fn(&[String], ClipMode) -> Result<()> = write;
    }
}
