//! vLister: the metadata of video files as content columns.
//!
//! The Total Commander `vlister` it is named after plays a video by starting
//! `mpv` and embedding its window. The WASM plugin sandbox cannot start a
//! process or embed a native window, so this plugin takes the part that fits
//! the content world: duration, resolution, codecs, frame rate and bit rate,
//! read from the container header (MP4/MOV, Matroska/WebM, AVI).
//!
//! Build with `noh plugin build`, then try it with
//! `noh plugin test --file <video>`.

wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/content-plugin" });

mod avi;
mod matroska;
mod mp4;
mod source;

use std::sync::Mutex;

use exports::lumafiles::plugin::content::{
    self, FieldDef, FieldFlags, FieldKind, FieldValue, GetResult,
};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::types::{Blob, PluginError, WritableBlob};

use source::VideoMeta;

/// The video containers the columns are offered for (SDK guide §7).
const DETECT_STRING: &str =
    r#"EXT="MP4" | EXT="M4V" | EXT="MOV" | EXT="MKV" | EXT="WEBM" | EXT="AVI""#;

/// The four bytes that start every Matroska/WebM file (`EBML` element id).
const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// Headers of the file the host last asked about.
///
/// The host asks for one field at a time, so a row would otherwise be parsed
/// seven times. The key is the name and size, so a changed file is read again.
static LAST_HEADERS: Mutex<Option<(u64, String, VideoMeta)>> = Mutex::new(None);

struct Vlister;

impl lifecycle::Guest for Vlister {
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    fn shutdown() {
        if let Ok(mut cache) = LAST_HEADERS.lock() {
            *cache = None;
        }
    }

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

impl content::Guest for Vlister {
    fn detect_string() -> String {
        DETECT_STRING.into()
    }

    /// Field indices are positions in this list and must stay stable; add new
    /// fields at the end.
    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef {
                name: "Duration".into(),
                kind: FieldKind::Int64,
                units: vec!["seconds".into(), "minutes".into()],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            FieldDef {
                name: "Width".into(),
                kind: FieldKind::Int32,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: true,
            },
            FieldDef {
                name: "Height".into(),
                kind: FieldKind::Int32,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: true,
            },
            FieldDef {
                name: "VideoCodec".into(),
                kind: FieldKind::Text,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            FieldDef {
                name: "AudioCodec".into(),
                kind: FieldKind::Text,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            FieldDef {
                name: "FrameRate".into(),
                kind: FieldKind::Float,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            FieldDef {
                name: "BitRate".into(),
                kind: FieldKind::Int64,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: true,
            },
        ]
    }

    fn get(
        file: &Blob,
        field: u32,
        unit: u32,
        _allow_slow: bool,
    ) -> Result<GetResult, PluginError> {
        let Some(meta) = headers_of(file)? else {
            return Ok(GetResult::Unsupported);
        };
        let result = match field {
            0 => match meta.duration_seconds {
                Some(seconds) => GetResult::Value(FieldValue::Int(duration_in(seconds, unit))),
                None => GetResult::Empty,
            },
            1 => match meta.width {
                Some(width) => GetResult::Value(FieldValue::Int(i64::from(width))),
                None => GetResult::Empty,
            },
            2 => match meta.height {
                Some(height) => GetResult::Value(FieldValue::Int(i64::from(height))),
                None => GetResult::Empty,
            },
            3 => match meta.video_codec {
                Some(codec) => GetResult::Value(FieldValue::Text(codec.into())),
                None => GetResult::Empty,
            },
            4 => match meta.audio_codec {
                Some(codec) => GetResult::Value(FieldValue::Text(codec.into())),
                None => GetResult::Empty,
            },
            5 => match meta.frame_rate {
                Some(frame_rate) => GetResult::Value(FieldValue::Float(frame_rate)),
                None => GetResult::Empty,
            },
            6 => match bit_rate(file.size(), meta.duration_seconds) {
                Some(bit_rate) => GetResult::Value(FieldValue::Int(bit_rate)),
                None => GetResult::Empty,
            },
            _ => GetResult::Unsupported,
        };
        Ok(result)
    }

    fn fulltext(_file: &Blob, _field: u32, _offset: u64) -> Result<Option<String>, PluginError> {
        Ok(None)
    }

    fn set(
        _file: &WritableBlob,
        _field: u32,
        _unit: u32,
        _value: FieldValue,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn dir_changed(_dir: String) {
        // The cache is keyed by the file itself; a directory change leaves it
        // valid, and a changed file misses the key.
    }
}

/// `Duration` in the unit the column asked for: seconds, or minutes.
fn duration_in(seconds: u64, unit: u32) -> i64 {
    if unit == 1 {
        let minutes = (seconds as f64 / 60.0).round().max(0.0);
        return minutes as i64;
    }
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

/// Overall bit rate in bits per second, from the file size and the duration.
fn bit_rate(size: u64, duration_seconds: Option<u64>) -> Option<i64> {
    let seconds = duration_seconds?;
    if seconds == 0 {
        return None;
    }
    let bits = size.saturating_mul(8);
    Some(i64::try_from(bits / seconds).unwrap_or(i64::MAX))
}

/// The parsed headers of `file`, reusing the last parse when it is the same
/// file (the host asks one field at a time).
fn headers_of(file: &Blob) -> Result<Option<VideoMeta>, PluginError> {
    let size = file.size();
    let name = file.name();
    if let Ok(cache) = LAST_HEADERS.lock() {
        if let Some((cached_size, cached_name, meta)) = cache.as_ref() {
            if *cached_size == size && *cached_name == name {
                return Ok(Some(meta.clone()));
            }
        }
    }
    let Some(meta) = parse_headers(file)? else {
        return Ok(None);
    };
    if let Ok(mut cache) = LAST_HEADERS.lock() {
        *cache = Some((size, name, meta.clone()));
    }
    Ok(Some(meta))
}

/// Pick the container by its magic bytes and parse its header.
fn parse_headers(file: &Blob) -> Result<Option<VideoMeta>, PluginError> {
    let head = source::read_at(file, 0, 16)?;
    if head.get(4..8) == Some(b"ftyp") {
        return mp4::parse(file).map(Some);
    }
    if head.starts_with(&EBML_MAGIC) {
        return matroska::parse(file).map(Some);
    }
    if head.get(0..4) == Some(b"RIFF") && head.get(8..12) == Some(b"AVI ") {
        return avi::parse(file).map(Some);
    }
    Ok(None)
}

export!(Vlister);
