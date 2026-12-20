//! Total Commander's viewer (Lister) plugin interface, translated from the
//! official header `listplug.h`, version 2.13 — the version this bridge claims
//! to be (design document §5.3):
//! <https://ghisler.github.io/WLX-SDK/listplug.h.htm>.
//!
//! This is the one place the viewer SDK's layouts appear. Each one names the
//! header line it came from so it can be checked against the header instead of
//! being trusted.

use std::path::Path;

/// `char DefaultIniName[MAX_PATH]`. `MAX_PATH` is 260 (`winnt.h`); the same
/// size the content SDK's parameter struct uses.
pub const MAX_PATH: usize = 260;

/// What `ListSetDefaultParams` is handed (`listplug.h`):
///
/// `typedef struct { int size; DWORD PluginInterfaceVersionLow; DWORD
/// PluginInterfaceVersionHi; char DefaultIniName[MAX_PATH]; }
/// ListDefaultParamStruct;`
#[repr(C)]
pub struct ListDefaultParamStruct {
    /// `size`: the size of the structure, in bytes.
    pub size: i32,
    /// `PluginInterfaceVersionLow`: the part of the version after the comma,
    /// times 100 (1.30 is low 30, high 1; 2.13 is low 13, high 2).
    pub plugin_interface_version_low: u32,
    /// `PluginInterfaceVersionHi`: the part before the comma.
    pub plugin_interface_version_high: u32,
    /// `DefaultIniName`: the settings file suggested to the plugin, as a
    /// zero-ended path in the ANSI code page.
    pub default_ini_name: [i8; MAX_PATH],
}

impl ListDefaultParamStruct {
    /// The structure filled in for viewer plugin interface 2.13, the version
    /// this bridge implements, with `ini_name` as the suggested settings file.
    pub fn for_version(high: u32, low: u32, ini_name: &Path) -> Self {
        let mut default_ini_name = [0_i8; MAX_PATH];
        let text = ini_name.to_string_lossy();
        let bytes = text.as_bytes();
        // Keep room for the closing zero; a longer path is truncated, the
        // plugin then falls back to its own folder.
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

/// The version of the viewer plugin interface this bridge claims to be:
/// `ListLoadW` & co. at 2.13, the version the official header describes.
pub const INTERFACE_VERSION: (u32, u32) = (2, 13);

/// `#define lc_copy 1` — `ListSendCommand`: copy the selection to the clipboard.
pub const LC_COPY: i32 = 1;
/// `#define lc_newparams 2` — `ListSendCommand`: new show parameters, in
/// `Parameter` as a combination of the `lcp_*` flags.
pub const LC_NEWPARAMS: i32 = 2;
/// `#define lc_selectall 3` — `ListSendCommand`: select the whole contents.
pub const LC_SELECTALL: i32 = 3;

/// `#define lcs_findfirst 1` — `ListSearchTextW`: search from the beginning of
/// the first displayed line (without it: find next).
pub const LCS_FINDFIRST: i32 = 1;

/// `#define lcp_wraptext 1` — text: word wrap on.
pub const LCP_WRAP_TEXT: i32 = 1;
/// `#define lcp_fittowindow 2` — images: fit to window.
pub const LCP_FIT_TO_WINDOW: i32 = 2;
/// `#define lcp_darkmode 128` — the host uses a dark theme.
pub const LCP_DARK_MODE: i32 = 128;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_struct_is_what_the_header_lays_out() {
        // int, two DWORDs, then 260 bytes; every member is 4 bytes aligned.
        assert_eq!(std::mem::size_of::<ListDefaultParamStruct>(), 12 + MAX_PATH);
        let parameters =
            ListDefaultParamStruct::for_version(2, 13, Path::new(r"C:\cfg\wincmd.ini"));
        assert_eq!(
            parameters.size,
            std::mem::size_of::<ListDefaultParamStruct>() as i32
        );
        assert_eq!(parameters.plugin_interface_version_high, 2);
        assert_eq!(parameters.plugin_interface_version_low, 13);
        let text: Vec<u8> = parameters
            .default_ini_name
            .iter()
            .take_while(|&&byte| byte != 0)
            .map(|&byte| byte as u8)
            .collect();
        assert_eq!(String::from_utf8(text).unwrap(), r"C:\cfg\wincmd.ini");
    }

    #[test]
    fn a_very_long_ini_path_is_truncated_and_still_zero_ended() {
        let long = format!("C:\\{}\\wincmd.ini", "x".repeat(400));
        let parameters = ListDefaultParamStruct::for_version(2, 13, Path::new(&long));
        assert_eq!(parameters.default_ini_name[MAX_PATH - 1], 0);
        assert_eq!(parameters.default_ini_name[0], b'C' as i8);
    }
}
