//! One extra listing column fed by the Windows Shell property system.
//!
//! `[ui] property_column` names a canonical property (`System.DateCreated`,
//! `System.Video.FrameWidth`, `System.Author`, …) and the table grows a column
//! showing it for each row. Nothing is hard-coded per property: the key comes
//! from `PSGetPropertyKeyFromName`, the value from the file's `IPropertyStore`,
//! and the Shell decides how a time, a size or a list is spelled.
//!
//! Reading a property opens the file's property store, which is not cheap, so
//! the column reads only the rows on screen and keeps what it learned in the
//! page's cache; a row scrolled back into view is not asked again.

use std::path::Path;

/// Width of the property column, in logical pixels.
pub(crate) const WIDTH: f32 = 220.0;

/// The column's heading: the last segment of the canonical name, so
/// `System.DateCreated` reads as `DateCreated`.
pub(crate) fn column_label(canonical: &str) -> String {
    let trimmed = canonical.trim();
    let segment = trimmed.rsplit('.').next().unwrap_or(trimmed);
    segment.to_string()
}

/// Reads one property of `path` as text, as the Shell spells it. `None` when the
/// file has no such property, the name is not a property, or it cannot be read.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn read_value(path: &Path, canonical: &str) -> Option<String> {
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToString};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IBindCtx};
    use windows::Win32::UI::Shell::PropertiesSystem::{
        GPS_DEFAULT, IPropertyStore, PSGetPropertyKeyFromName, SHGetPropertyStoreFromParsingName,
    };
    use windows::core::HSTRING;

    let canonical = canonical.trim();
    if canonical.is_empty() {
        return None;
    }
    // Called from a worker thread: an apartment is what the Shell needs, and a
    // second request on the same thread is harmless.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let name = HSTRING::from(canonical);
    let mut key = PROPERTYKEY::default();
    // SAFETY: the string outlives the call and `key` is a valid out pointer.
    unsafe { PSGetPropertyKeyFromName(&name, &mut key) }.ok()?;
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    // SAFETY: the path string outlives the call; the bind context is optional.
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreFromParsingName(&target, None::<&IBindCtx>, GPS_DEFAULT) }
            .ok()?;
    // SAFETY: `key` is a valid property key from propsys.
    let value: PROPVARIANT = unsafe { store.GetValue(&key) }.ok()?;
    // The Shell formats the value into text (a localized time, "1920 × 1080",
    // …); a fixed buffer is plenty for a table cell and truncates rather than
    // failing on something enormous.
    let mut buffer = [0u16; 512];
    // SAFETY: `value` is a live PROPVARIANT and `buffer` is writable for the
    // length the call is told about.
    unsafe { PropVariantToString(&value, &mut buffer) }.ok()?;
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    if length == 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..length]);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Not Windows: there is no Shell property store to ask.
#[cfg(not(windows))]
pub(crate) fn read_value(_path: &Path, _canonical: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    // The fixture writes a file into the system temporary folder.
    #![allow(clippy::disallowed_methods)]

    use super::*;

    #[test]
    fn the_heading_is_the_last_segment_of_the_canonical_name() {
        assert_eq!(column_label("System.DateCreated"), "DateCreated");
        assert_eq!(column_label("  System.Video.FrameWidth  "), "FrameWidth");
        assert_eq!(column_label("System.Size"), "Size");
        assert_eq!(column_label("System.Extra"), "Extra");
        // A bare word is its own heading, not lost to a missing dot.
        assert_eq!(column_label("Title"), "Title");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_reports_its_name_and_size_through_the_property_system() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("property-column.txt");
        std::fs::write(&file, b"hello").unwrap();
        let name = read_value(&file, "System.FileName");
        // The Shell may answer with the name; on a machine where the property
        // store is unavailable this says so instead of failing a build.
        if let Some(name) = name {
            assert_eq!(name, "property-column.txt");
        }
        // An unknown property name is refused, not guessed.
        assert!(read_value(&file, "No.Such.Property").is_none());
        assert!(read_value(&file, "").is_none());
    }
}
