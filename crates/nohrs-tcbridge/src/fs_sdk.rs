//! Total Commander's file system (WFX) plugin interface, translated from the
//! official header `fsplugin.h`, version 2.1 (27 April 2010) — the version
//! this bridge claims to be (design document §5.3, §8):
//! <https://ghisler.github.io/WFX-SDK/fsplugin.h.htm>.
//!
//! This is the one place the file system SDK's layouts appear. Each one names
//! the header line it came from so it can be checked against the header instead
//! of being trusted.

use std::path::Path;

/// `char DefaultIniName[MAX_PATH]`; `MAX_PATH` is 260 (`winnt.h`).
pub const MAX_PATH: usize = 260;

/// `DWORD cAlternateFileName[14]` of `WIN32_FIND_DATAW` (`minwinbase.h`).
pub const ALTERNATE_NAME: usize = 14;

/// What `FsSetDefaultParams` is handed (`fsplugin.h`, after `FsInit`):
///
/// `typedef struct { int size; DWORD PluginInterfaceVersionLow; DWORD
/// PluginInterfaceVersionHi; char DefaultIniName[MAX_PATH]; }
/// FsDefaultParamStruct;`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FsDefaultParamStruct {
    /// `size`: the size of the structure, in bytes.
    pub size: i32,
    /// `PluginInterfaceVersionLow`: the part after the comma, times 100 (WFX
    /// interface 2.1 is low 10, high 2; the SDK's own example: 1.3 is low 30).
    pub plugin_interface_version_low: u32,
    /// `PluginInterfaceVersionHi`: the part before the comma.
    pub plugin_interface_version_high: u32,
    /// `DefaultIniName`: the settings file suggested to the plugin, as a
    /// zero-ended path in the ANSI code page.
    pub default_ini_name: [i8; MAX_PATH],
}

impl FsDefaultParamStruct {
    /// The structure filled in for WFX interface 2.1 with `ini_name` as the
    /// suggested settings file.
    pub fn for_version(high: u32, low: u32, ini_name: &Path) -> Self {
        let mut default_ini_name = [0_i8; MAX_PATH];
        let text = ini_name.to_string_lossy();
        let bytes = text.as_bytes();
        let length = bytes.len().min(MAX_PATH - 1);
        for (slot, byte) in default_ini_name.iter_mut().zip(&bytes[..length]) {
            *slot = *byte as i8;
        }
        Self {
            size: std::mem::size_of::<Self>() as i32,
            plugin_interface_version_low: low,
            plugin_interface_version_high: high,
            default_ini_name,
        }
    }
}

/// The version of the file system plugin interface this bridge claims to be:
/// WFX 2.1 (low 10, high 2; see [`FsDefaultParamStruct`]).
pub const INTERFACE_VERSION: (u32, u32) = (2, 10);

/// `winnt.h`: `FILE_ATTRIBUTE_DIRECTORY` — the `dwFileAttributes` bit for a
/// directory (`FsFindFirst` documentation says to test it).
#[allow(dead_code)]
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// `WIN32_FIND_DATAW` as `minwinbase.h` lays it out, limited to the fields this
/// bridge reads. The size and offsets are checked by the tests below.
///
/// ```c
/// typedef struct _WIN32_FIND_DATAW {
///   DWORD dwFileAttributes;
///   FILETIME ftCreationTime;
///   FILETIME ftLastAccessTime;
///   FILETIME ftLastWriteTime;
///   DWORD nFileSizeHigh, nFileSizeLow;
///   DWORD dwReserved0, dwReserved1;
///   WCHAR cFileName[MAX_PATH];
///   WCHAR cAlternateFileName[14];
/// } WIN32_FIND_DATAW;
/// ```
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FindFileDataW {
    /// `dwFileAttributes`.
    pub dw_file_attributes: u32,
    /// `ftCreationTime.dwLowDateTime`.
    pub ft_creation_time_low: u32,
    /// `ftCreationTime.dwHighDateTime`.
    pub ft_creation_time_high: u32,
    /// `ftLastAccessTime.dwLowDateTime`.
    pub ft_last_access_time_low: u32,
    /// `ftLastAccessTime.dwHighDateTime`.
    pub ft_last_access_time_high: u32,
    /// `ftLastWriteTime.dwLowDateTime`.
    pub ft_last_write_time_low: u32,
    /// `ftLastWriteTime.dwHighDateTime`.
    pub ft_last_write_time_high: u32,
    /// `nFileSizeHigh`.
    pub n_file_size_high: u32,
    /// `nFileSizeLow`.
    pub n_file_size_low: u32,
    /// `dwReserved0` (on Unix-like plugins: the file mode, with the high bit
    /// of `dwFileAttributes` set).
    pub dw_reserved0: u32,
    /// `dwReserved1`.
    pub dw_reserved1: u32,
    /// `cFileName[MAX_PATH]`, zero-ended.
    pub c_file_name: [u16; MAX_PATH],
    /// `cAlternateFileName[14]`, zero-ended.
    pub c_alternate_file_name: [u16; ALTERNATE_NAME],
}

impl Default for FindFileDataW {
    fn default() -> Self {
        Self {
            dw_file_attributes: 0,
            ft_creation_time_low: 0,
            ft_creation_time_high: 0,
            ft_last_access_time_low: 0,
            ft_last_access_time_high: 0,
            ft_last_write_time_low: 0,
            ft_last_write_time_high: 0,
            n_file_size_high: 0,
            n_file_size_low: 0,
            dw_reserved0: 0,
            dw_reserved1: 0,
            c_file_name: [0; MAX_PATH],
            c_alternate_file_name: [0; ALTERNATE_NAME],
        }
    }
}

impl FindFileDataW {
    /// `cFileName` as text, cut at its closing zero.
    pub fn file_name(&self) -> String {
        let length = self
            .c_file_name
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(MAX_PATH);
        String::from_utf16_lossy(&self.c_file_name[..length])
    }

    /// `nFileSizeHigh:nFileSizeLow` as one number of bytes.
    pub fn size(&self) -> u64 {
        ((self.n_file_size_high as u64) << 32) | self.n_file_size_low as u64
    }

    /// `dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY`.
    #[allow(dead_code)]
    pub fn is_directory(&self) -> bool {
        self.dw_file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    /// `ftLastWriteTime` as Windows file-time ticks, when it is not zero.
    pub fn last_write(&self) -> Option<u64> {
        let ticks =
            ((self.ft_last_write_time_high as u64) << 32) | self.ft_last_write_time_low as u64;
        (ticks != 0).then_some(ticks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_params_are_the_sdk_shape() {
        let parameters = FsDefaultParamStruct::for_version(2, 10, Path::new(r"C:\cfg\wincmd.ini"));
        assert_eq!(parameters.size, 272);
        assert_eq!(
            std::mem::size_of::<FsDefaultParamStruct>(),
            parameters.size as usize
        );
        assert_eq!(parameters.plugin_interface_version_high, 2);
        assert_eq!(parameters.plugin_interface_version_low, 10);
        assert_eq!(INTERFACE_VERSION, (2, 10));
        let text: Vec<u8> = parameters
            .default_ini_name
            .iter()
            .take_while(|byte| **byte != 0)
            .map(|byte| *byte as u8)
            .collect();
        assert_eq!(String::from_utf8(text).unwrap(), r"C:\cfg\wincmd.ini");
    }

    #[test]
    fn win32_find_data_has_the_windows_layout() {
        // WIN32_FIND_DATAW is 592 bytes on Windows x64: 44 bytes of header
        // fields followed by 520 + 28 bytes of names.
        assert_eq!(std::mem::size_of::<FindFileDataW>(), 592);
        assert_eq!(std::mem::offset_of!(FindFileDataW, c_file_name), 44);
        assert_eq!(
            std::mem::offset_of!(FindFileDataW, c_alternate_file_name),
            564
        );
    }

    #[test]
    fn a_find_data_reads_its_name_size_time_and_kind() {
        let mut data = FindFileDataW::default();
        let name: Vec<u16> = "报告.pdf".encode_utf16().collect();
        data.c_file_name[..name.len()].copy_from_slice(&name);
        data.dw_file_attributes = 0x20;
        data.n_file_size_high = 2;
        data.n_file_size_low = 5;
        data.ft_last_write_time_high = 1;
        data.ft_last_write_time_low = 7;
        assert_eq!(data.file_name(), "报告.pdf");
        assert!(!data.is_directory());
        assert_eq!(data.size(), (2_u64 << 32) | 5);
        assert_eq!(data.last_write(), Some((1_u64 << 32) | 7));
        as_directory(&mut data);
        assert!(data.is_directory());
        let empty = FindFileDataW::default();
        assert_eq!(empty.last_write(), None);
        assert_eq!(empty.size(), 0);
    }

    fn as_directory(data: &mut FindFileDataW) {
        data.dw_file_attributes |= FILE_ATTRIBUTE_DIRECTORY;
    }
}
