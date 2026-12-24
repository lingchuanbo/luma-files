//! EBML headers: Matroska (`.mkv`) and WebM.
//!
//! `Info` and `Tracks` sit before the first `Cluster`, so reading the start of
//! the file is enough; parsing stops as soon as a cluster shows up.

use crate::lumafiles::plugin::types::PluginError;

use crate::source::{read_prefix, ByteSource, VideoMeta};

/// Header elements are normally a few KiB; the cap keeps a damaged file from
/// making the column read megabytes it does not need.
const MAX_HEADER_BYTES: u64 = 8 * 1024 * 1024;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_A966;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TIMECODE_SCALE: u32 = 0x002A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_DEFAULT_DURATION: u32 = 0x0023_E383;

const DEFAULT_TIMECODE_SCALE: u64 = 1_000_000;

/// Element header: the id, then a size (`None` for "unknown", used by a
/// streaming segment).
struct Element {
    id: u32,
    size: Option<u64>,
    payload_start: usize,
}

fn vint_length(first: u8) -> Option<usize> {
    if first == 0 {
        return None;
    }
    Some(first.leading_zeros() as usize + 1)
}

fn read_id(data: &[u8], position: &mut usize) -> Option<u32> {
    let first = *data.get(*position)?;
    let length = vint_length(first)?;
    if length > 4 {
        return None;
    }
    let mut value = 0u32;
    for index in 0..length {
        value = (value << 8) | u32::from(*data.get(*position + index)?);
    }
    *position = position.checked_add(length)?;
    Some(value)
}

fn read_size(data: &[u8], position: &mut usize) -> Option<Option<u64>> {
    let first = *data.get(*position)?;
    let length = vint_length(first)?;
    let mask = if length >= 8 { 0 } else { 0xFFu8 >> length };
    let mut value = u64::from(first & mask);
    let mut all_ones = (first & mask) == mask;
    for index in 1..length {
        let byte = *data.get(*position + index)?;
        value = (value << 8) | u64::from(byte);
        all_ones = all_ones && byte == 0xFF;
    }
    *position = position.checked_add(length)?;
    if all_ones {
        // "Unknown size" is a real element size, not a failed read.
        Some(None)
    } else {
        Some(Some(value))
    }
}

fn element(data: &[u8], position: &mut usize) -> Option<Element> {
    let id = read_id(data, position)?;
    let size = read_size(data, position)?;
    Some(Element {
        id,
        size,
        payload_start: *position,
    })
}

/// End of an element's payload, clamped to the buffer.
fn payload_end(element: &Element, limit: usize) -> usize {
    match element.size {
        Some(size) => element
            .payload_start
            .saturating_add(usize::try_from(size).unwrap_or(usize::MAX))
            .min(limit),
        None => limit,
    }
}

fn payload_bytes<'a>(data: &'a [u8], element: &Element, end: usize) -> &'a [u8] {
    let start = element.payload_start.min(end);
    data.get(start..end).unwrap_or(&[])
}

pub(crate) fn parse(source: &dyn ByteSource) -> Result<VideoMeta, PluginError> {
    let data = read_prefix(source, MAX_HEADER_BYTES)?;
    Ok(parse_header(&data))
}

fn parse_header(data: &[u8]) -> VideoMeta {
    let mut meta = VideoMeta::default();
    let mut position = 0usize;
    let mut segment = None;
    while let Some(found) = element(data, &mut position) {
        let end = payload_end(&found, data.len());
        match found.id {
            ID_SEGMENT => {
                segment = Some((found.payload_start, end));
                break;
            }
            // The EBML header describes the file, not the media.
            ID_EBML => position = end,
            _ => position = end,
        }
    }
    let Some((start, end)) = segment else {
        return meta;
    };

    let mut position = start;
    while position < end {
        let Some(found) = element(data, &mut position) else {
            break;
        };
        let element_end = payload_end(&found, end);
        match found.id {
            ID_CLUSTER => break,
            ID_INFO => parse_info(payload_bytes(data, &found, element_end), &mut meta),
            ID_TRACKS => parse_tracks(payload_bytes(data, &found, element_end), &mut meta),
            _ => {}
        }
        if element_end <= position {
            break;
        }
        position = element_end;
    }
    meta
}

fn parse_info(payload: &[u8], meta: &mut VideoMeta) {
    let mut scale = DEFAULT_TIMECODE_SCALE;
    let mut duration = None;
    let mut position = 0usize;
    while let Some(found) = element(payload, &mut position) {
        let end = payload_end(&found, payload.len());
        match found.id {
            ID_TIMECODE_SCALE => {
                if let Some(value) = read_uint(payload_bytes(payload, &found, end)) {
                    scale = value.max(1);
                }
            }
            ID_DURATION => duration = read_float(payload_bytes(payload, &found, end)),
            _ => {}
        }
        if end <= position {
            break;
        }
        position = end;
    }
    if let Some(duration) = duration {
        // Duration is counted in timecode units, not in seconds.
        let seconds = duration * scale as f64 / 1_000_000_000.0;
        if seconds.is_finite() && seconds > 0.0 {
            meta.duration_seconds = Some(seconds.round().max(1.0) as u64);
        }
    }
}

fn parse_tracks(payload: &[u8], meta: &mut VideoMeta) {
    let mut position = 0usize;
    while let Some(found) = element(payload, &mut position) {
        let end = payload_end(&found, payload.len());
        if found.id == ID_TRACK_ENTRY {
            parse_track_entry(payload_bytes(payload, &found, end), meta);
        }
        if end <= position {
            break;
        }
        position = end;
    }
}

fn parse_track_entry(payload: &[u8], meta: &mut VideoMeta) {
    let mut track_type = None;
    let mut codec_id = None;
    let mut width = None;
    let mut height = None;
    let mut default_duration = None;
    let mut position = 0usize;
    while let Some(found) = element(payload, &mut position) {
        let end = payload_end(&found, payload.len());
        let value = payload_bytes(payload, &found, end);
        match found.id {
            ID_TRACK_TYPE => track_type = read_uint(value),
            ID_CODEC_ID => codec_id = Some(read_string(value)),
            ID_VIDEO => {
                let (video_width, video_height) = parse_video(value);
                width = width.or(video_width);
                height = height.or(video_height);
            }
            ID_PIXEL_WIDTH => width = read_uint(value).and_then(|value| u32::try_from(value).ok()),
            ID_PIXEL_HEIGHT => {
                height = read_uint(value).and_then(|value| u32::try_from(value).ok())
            }
            ID_DEFAULT_DURATION => default_duration = read_uint(value),
            _ => {}
        }
        if end <= position {
            break;
        }
        position = end;
    }
    let codec = codec_id.as_deref().and_then(codec_name);
    match track_type {
        Some(1) => {
            if width.is_some() {
                meta.width = width;
            }
            if height.is_some() {
                meta.height = height;
            }
            if meta.video_codec.is_none() {
                meta.video_codec = codec;
            }
            if meta.frame_rate.is_none() {
                meta.frame_rate = default_duration
                    .filter(|duration| *duration > 0)
                    .map(|duration| 1_000_000_000.0 / duration as f64)
                    .filter(|fps| fps.is_finite() && *fps > 0.0);
            }
        }
        Some(2) if meta.audio_codec.is_none() => meta.audio_codec = codec,
        _ => {}
    }
}

/// The `Video` element inside a track entry: `PixelWidth` and `PixelHeight`.
fn parse_video(payload: &[u8]) -> (Option<u32>, Option<u32>) {
    let mut width = None;
    let mut height = None;
    let mut position = 0usize;
    while let Some(found) = element(payload, &mut position) {
        let end = payload_end(&found, payload.len());
        let value = payload_bytes(payload, &found, end);
        match found.id {
            ID_PIXEL_WIDTH => width = read_uint(value).and_then(|value| u32::try_from(value).ok()),
            ID_PIXEL_HEIGHT => {
                height = read_uint(value).and_then(|value| u32::try_from(value).ok())
            }
            _ => {}
        }
        if end <= position {
            break;
        }
        position = end;
    }
    (width, height)
}

fn read_uint(data: &[u8]) -> Option<u64> {
    if data.is_empty() || data.len() > 8 {
        return None;
    }
    let mut value = 0u64;
    for byte in data {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

fn read_float(data: &[u8]) -> Option<f64> {
    match data.len() {
        4 => Some(f64::from(f32::from_be_bytes([
            data[0], data[1], data[2], data[3],
        ]))),
        8 => Some(f64::from_be_bytes([
            data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
        ])),
        _ => None,
    }
}

fn read_string(data: &[u8]) -> String {
    let end = data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).trim().to_string()
}

fn codec_name(codec_id: &str) -> Option<&'static str> {
    let codec = match codec_id {
        "V_MPEG4/ISO/AVC" => "h264",
        "V_MPEGH/ISO/HEVC" => "hevc",
        "V_AV1" => "av1",
        "V_VP9" => "vp9",
        "V_VP8" => "vp8",
        "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" => "mpeg4",
        "V_MPEG2" => "mpeg2",
        "V_THEORA" => "theora",
        "V_PRORES" => "prores",
        "A_AAC" | "A_AAC/MPEG4/LC" => "aac",
        "A_OPUS" => "opus",
        "A_VORBIS" => "vorbis",
        "A_AC3" => "ac3",
        "A_EAC3" => "eac3",
        "A_DTS" => "dts",
        "A_MPEG/L3" => "mp3",
        "A_MPEG/L2" => "mp2",
        "A_FLAC" => "flac",
        "A_ALAC" => "alac",
        "A_PCM/INT/LIT" | "A_PCM/INT/BIG" | "A_PCM/FLOAT/IEEE" => "pcm",
        _ => return None,
    };
    Some(codec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id_bytes(id: u32) -> Vec<u8> {
        // Element ids are stored with their marker bits, so only the bytes
        // that are actually part of the id are written.
        let bytes = id.to_be_bytes();
        let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(3);
        bytes[first..].to_vec()
    }

    fn size_bytes(size: u64) -> Vec<u8> {
        // Two-byte vint: 0x40 | high bits, then low byte.
        let value = size | 0x4000;
        vec![(value >> 8) as u8, value as u8]
    }

    fn element_bytes(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = id_bytes(id);
        bytes.extend_from_slice(&size_bytes(payload.len() as u64));
        bytes.extend_from_slice(payload);
        bytes
    }

    fn uint_payload(value: u64) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
        bytes[first..].to_vec()
    }

    fn track_entry(
        track_type: u64,
        codec: &str,
        width: u32,
        height: u32,
        default_duration: u64,
    ) -> Vec<u8> {
        let mut payload = element_bytes(ID_TRACK_TYPE, &uint_payload(track_type));
        payload.extend_from_slice(&element_bytes(ID_CODEC_ID, codec.as_bytes()));
        if width > 0 {
            let mut video = element_bytes(ID_PIXEL_WIDTH, &uint_payload(u64::from(width)));
            video.extend_from_slice(&element_bytes(
                ID_PIXEL_HEIGHT,
                &uint_payload(u64::from(height)),
            ));
            payload.extend_from_slice(&element_bytes(ID_VIDEO, &video));
        }
        if default_duration > 0 {
            payload.extend_from_slice(&element_bytes(
                ID_DEFAULT_DURATION,
                &uint_payload(default_duration),
            ));
        }
        element_bytes(ID_TRACK_ENTRY, &payload)
    }

    fn sample_file() -> Vec<u8> {
        let mut info = element_bytes(ID_TIMECODE_SCALE, &uint_payload(1_000_000));
        // Duration is counted in timecode units; 5000 units of 1 ms are 5 s.
        info.extend_from_slice(&element_bytes(ID_DURATION, &5000.0f32.to_be_bytes()));
        let mut tracks = track_entry(1, "V_MPEG4/ISO/AVC", 1920, 1080, 40_000_000);
        tracks.extend_from_slice(&track_entry(2, "A_AAC", 0, 0, 0));

        let mut segment = element_bytes(ID_INFO, &info);
        segment.extend_from_slice(&element_bytes(ID_TRACKS, &tracks));
        segment.extend_from_slice(&element_bytes(ID_CLUSTER, &[0u8; 8]));

        let mut file = element_bytes(ID_EBML, &[0u8; 4]);
        file.extend_from_slice(&element_bytes(ID_SEGMENT, &segment));
        file
    }

    #[test]
    fn info_and_tracks_give_duration_size_codecs_and_frame_rate() {
        let meta = parse_header(&sample_file());
        assert_eq!(meta.duration_seconds, Some(5));
        assert_eq!(meta.width, Some(1920));
        assert_eq!(meta.height, Some(1080));
        assert_eq!(meta.video_codec, Some("h264"));
        assert_eq!(meta.audio_codec, Some("aac"));
        assert_eq!(meta.frame_rate, Some(25.0));
    }

    #[test]
    fn an_unknown_segment_size_still_parses_the_header() {
        let mut file = element_bytes(ID_EBML, &[0u8; 4]);
        let mut segment = id_bytes(ID_SEGMENT);
        // Two-byte vint with every value bit set means "unknown size".
        segment.extend_from_slice(&[0x7F, 0xFF]);
        let mut info = element_bytes(ID_TIMECODE_SCALE, &uint_payload(1_000_000));
        info.extend_from_slice(&element_bytes(ID_DURATION, &3000.0f64.to_be_bytes()));
        let tracks = track_entry(1, "V_VP9", 1280, 720, 33_333_333);
        let mut body = element_bytes(ID_INFO, &info);
        body.extend_from_slice(&element_bytes(ID_TRACKS, &tracks));
        segment.extend_from_slice(&body);
        file.extend_from_slice(&segment);

        let meta = parse_header(&file);
        assert_eq!(meta.duration_seconds, Some(3), "{meta:?}");
        assert_eq!(meta.video_codec, Some("vp9"));
        assert_eq!(meta.width, Some(1280));
        assert!(meta.frame_rate.is_some());
    }

    #[test]
    fn a_file_without_a_segment_reports_nothing() {
        let meta = parse_header(&element_bytes(ID_EBML, &[0u8; 4]));
        assert_eq!(meta, VideoMeta::default());
    }
}
