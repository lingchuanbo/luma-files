//! Total Commander's content plugin interface, translated from the official
//! header `contplug.h`, version 2.12 — the version this bridge claims to be
//! (design document §5.3): <https://ghisler.github.io/WDX-SDK/contplug.h.htm>.
//!
//! This is the one place the SDK's numbers appear. Each one names the line it
//! came from so it can be checked against the header instead of being trusted.

/// `char DefaultIniName[MAX_PATH]`. `MAX_PATH` is 260 (`winnt.h`).
pub const MAX_PATH: usize = 260;

// What `ContentGetSupportedField` declares a field to be, and what
// `ContentGetValue` returns for it on success.
/// `#define ft_nomorefields 0`
pub const FT_NO_MORE_FIELDS: i32 = 0;
/// `#define ft_numeric_32 1`
pub const FT_NUMERIC_32: i32 = 1;
/// `#define ft_numeric_64 2`
pub const FT_NUMERIC_64: i32 = 2;
/// `#define ft_numeric_floating 3`
pub const FT_NUMERIC_FLOATING: i32 = 3;
/// `#define ft_date 4`
pub const FT_DATE: i32 = 4;
/// `#define ft_time 5`
pub const FT_TIME: i32 = 5;
/// `#define ft_boolean 6`
pub const FT_BOOLEAN: i32 = 6;
/// `#define ft_multiplechoice 7`
pub const FT_MULTIPLE_CHOICE: i32 = 7;
/// `#define ft_string 8`
pub const FT_STRING: i32 = 8;
/// `#define ft_fulltext 9`
pub const FT_FULL_TEXT: i32 = 9;
/// `#define ft_datetime 10`
pub const FT_DATE_TIME: i32 = 10;
/// `#define ft_stringw 11`
pub const FT_STRINGW: i32 = 11;
/// `#define ft_fulltextw 12`
pub const FT_FULL_TEXTW: i32 = 12;

// What `ContentGetValue` returns instead of a type. `ft_setcancel` (-6) is left
// out: it belongs to `ContentEditValue`, which nothing here calls.
/// `#define ft_nosuchfield -1 // error, invalid field number given`
pub const FT_NO_SUCH_FIELD: i32 = -1;
/// `#define ft_fileerror -2 // file i/o error`
pub const FT_FILE_ERROR: i32 = -2;
/// `#define ft_fieldempty -3 // field valid, but empty`
pub const FT_FIELD_EMPTY: i32 = -3;
/// `#define ft_ondemand -4 // field will be retrieved only when user presses <SPACEBAR>`
pub const FT_ON_DEMAND: i32 = -4;
/// `#define ft_notsupported -5 // function not supported`
pub const FT_NOT_SUPPORTED: i32 = -5;
/// `#define ft_delayed 0 // field takes a long time to extract -> try again in background`
pub const FT_DELAYED: i32 = 0;

// `ContentGetSupportedFieldFlags`. The substitution values are whole
// combinations, not single bits: the SDK lists them as mutually exclusive.
/// `#define contflags_edit 1`
pub const CONTFLAGS_EDIT: i32 = 1;
/// `#define contflags_substsize 2`
pub const CONTFLAGS_SUBST_SIZE: i32 = 2;
/// `#define contflags_substdatetime 4`
pub const CONTFLAGS_SUBST_DATE_TIME: i32 = 4;
/// `#define contflags_substdate 6`
pub const CONTFLAGS_SUBST_DATE: i32 = 6;
/// `#define contflags_substtime 8`
pub const CONTFLAGS_SUBST_TIME: i32 = 8;
/// `#define contflags_substattributes 10`
pub const CONTFLAGS_SUBST_ATTRIBUTES: i32 = 10;
/// `#define contflags_substattributestr 12`
pub const CONTFLAGS_SUBST_ATTRIBUTES_TEXT: i32 = 12;
/// `#define contflags_passthrough_size_float 14`
pub const CONTFLAGS_PASS_THROUGH_SIZE_FLOAT: i32 = 14;
/// `#define contflags_substmask 14`
pub const CONTFLAGS_SUBST_MASK: i32 = 14;
/// `#define contflags_fieldedit 16`
pub const CONTFLAGS_FIELD_EDIT: i32 = 16;
/// `#define contflags_fieldsearch 32`
pub const CONTFLAGS_FIELD_SEARCH: i32 = 32;
/// `#define contflags_searchpageonly 64`
pub const CONTFLAGS_SEARCH_PAGE_ONLY: i32 = 64;

// The `state` of `ContentSendStateInformation`.
/// `#define contst_readnewdir 1`
pub const CONTST_READ_NEW_DIR: i32 = 1;
/// `#define contst_refreshpressed 2`
pub const CONTST_REFRESH_PRESSED: i32 = 2;
/// `#define contst_showhint 4`
pub const CONTST_SHOW_HINT: i32 = 4;

// The `flags` of `ContentGetValue`.
/// `#define CONTENT_DELAYIFSLOW 1 // ContentGetValue called in foreground`
pub const CONTENT_DELAY_IF_SLOW: i32 = 1;

/// What `ContentSetDefaultParams` is handed (`contplug.h`, after the
/// `ft_delayed` line): the interface version and where the plugin should keep
/// its settings.
///
/// `int size; DWORD PluginInterfaceVersionLow; DWORD PluginInterfaceVersionHi;
/// char DefaultIniName[MAX_PATH];`
#[repr(C)]
pub struct ContentDefaultParamStruct {
    /// `size`: the size of the structure, in bytes.
    pub size: i32,
    /// `PluginInterfaceVersionLow`: the part of the version after the comma.
    pub plugin_interface_version_low: u32,
    /// `PluginInterfaceVersionHi`: the part before it.
    pub plugin_interface_version_high: u32,
    /// `DefaultIniName`: a zero-ended path, in the ANSI code page.
    pub default_ini_name: [i8; MAX_PATH],
}

impl ContentDefaultParamStruct {
    /// The structure filled in for content plugin interface 2.12, the version
    /// this bridge implements. The SDK's own documentation of the struct reads
    /// "version 1.30, the low DWORD is 30 and the high DWORD is 1", and its
    /// changelog reports 1.4 as `Hi=1, Low=4`, so 2.12 is `Hi=2, Low=12`.
    pub fn for_version(high: u32, low: u32) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as i32,
            plugin_interface_version_low: low,
            plugin_interface_version_high: high,
            default_ini_name: [0; MAX_PATH],
        }
    }
}

/// The version of the content plugin interface this bridge claims to be.
pub const INTERFACE_VERSION: (u32, u32) = (2, 12);

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_struct_is_what_the_header_lays_out() {
        // int, two DWORDs, then 260 bytes; every member is 4 bytes aligned.
        assert_eq!(
            std::mem::size_of::<ContentDefaultParamStruct>(),
            4 + 4 + 4 + MAX_PATH
        );
        let parameters = ContentDefaultParamStruct::for_version(2, 12);
        assert_eq!(
            parameters.size,
            std::mem::size_of::<ContentDefaultParamStruct>() as i32
        );
        assert_eq!(parameters.plugin_interface_version_high, 2);
        assert_eq!(parameters.plugin_interface_version_low, 12);
        assert!(parameters.default_ini_name.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn the_error_codes_are_negative_except_delayed() {
        // The SDK gives `ft_delayed` the value 0, the same as `ft_nomorefields`:
        // the two are told apart by which function returned them.
        assert_eq!(FT_DELAYED, 0);
        assert_eq!(FT_NO_MORE_FIELDS, 0);
        assert_eq!(FT_NO_SUCH_FIELD, -1);
        assert_eq!(FT_FILE_ERROR, -2);
        assert_eq!(FT_FIELD_EMPTY, -3);
        assert_eq!(FT_ON_DEMAND, -4);
        assert_eq!(FT_NOT_SUPPORTED, -5);
    }
}
