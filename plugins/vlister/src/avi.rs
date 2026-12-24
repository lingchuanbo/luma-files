//! RIFF headers: `.avi`.
//!
//! `hdrl` (the main header and one `strl` per stream) sits at the start of the
//! file, before any `movi` data, so only a small prefix is read.

use crate::lumafiles::plugin::types::PluginError;

use crate::source::{le_u16, le_u32, read_prefix, ByteSource, VideoMeta};

/// The header chunks are a few KiB; 2 MiB covers files with huge `strl` lists.
const MAX_HEADER_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Default)]
struct State {
    micro_per_frame: Option<u32>,
    total_frames: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    video_codec: Option<&'static str>,
    audio_codec: Option<&'static str>,
    stream: Stream,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum Stream {
    #[default]
    Unknown,
    Video,
    Audio,
}

pub(crate) fn parse(source: &dyn ByteSource) -> Result<VideoMeta, PluginError> {
    let data = read_prefix(source, MAX_HEADER_BYTES)?;
    Ok(parse_riff(&data))
}

fn parse_riff(data: &[u8]) -> VideoMeta {
    if data.get(0..4) != Some(b"RIFF") || data.get(8..12) != Some(b"AVI ") {
        return VideoMeta::default();
    }
    let mut state = State::default();
    walk(data, 12, data.len(), &mut state);
    let mut meta = VideoMeta {
        width: state.width,
        height: state.height,
        video_codec: state.video_codec,
        audio_codec: state.audio_codec,
        ..VideoMeta::default()
    };
    if let (Some(micro), Some(frames)) = (state.micro_per_frame, state.total_frames) {
        if micro > 0 && frames > 0 {
            let seconds = f64::from(micro) * f64::from(frames) / 1_000_000.0;
            if seconds.is_finite() && seconds > 0.0 {
                meta.duration_seconds = Some(seconds.round().max(1.0) as u64);
            }
            let fps = 1_000_000.0 / f64::from(micro);
            if fps.is_finite() && fps > 0.0 {
                meta.frame_rate = Some(fps);
            }
        }
    }
    meta
}

fn walk(data: &[u8], start: usize, end: usize, state: &mut State) {
    let mut position = start;
    while position.saturating_add(8) <= end {
        let Some(id) = data.get(position..position + 4) else {
            return;
        };
        let Some(size) = le_u32(data, position + 4) else {
            return;
        };
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let payload_start = position + 8;
        let payload_end = payload_start.saturating_add(size).min(end);
        match id {
            b"LIST" => {
                let list_type = data.get(payload_start..payload_start + 4);
                match list_type {
                    Some(b"hdrl") | Some(b"strl") => {
                        walk(data, payload_start + 4, payload_end, state);
                    }
                    _ => {}
                }
            }
            b"avih" => parse_avih(data, payload_start, payload_end, state),
            b"strh" => parse_strh(data, payload_start, payload_end, state),
            b"strf" => parse_strf(data, payload_start, payload_end, state),
            _ => {}
        }
        // Chunks are word aligned.
        position = payload_end.saturating_add(size & 1);
        if position <= payload_end && size == 0 {
            position = payload_end.saturating_add(8);
        }
    }
}

fn parse_avih(data: &[u8], start: usize, end: usize, state: &mut State) {
    if end < start + 40 {
        return;
    }
    state.micro_per_frame = le_u32(data, start);
    state.total_frames = le_u32(data, start + 16);
    state.width = le_u32(data, start + 32).filter(|width| *width > 0);
    state.height = le_u32(data, start + 36).filter(|height| *height > 0);
}

fn parse_strh(data: &[u8], start: usize, end: usize, state: &mut State) {
    if end < start + 8 {
        return;
    }
    state.stream = match data.get(start..start + 4) {
        Some(b"vids") => Stream::Video,
        Some(b"auds") => Stream::Audio,
        _ => Stream::Unknown,
    };
    if state.stream == Stream::Video {
        let handler: [u8; 4] = data
            .get(start + 4..start + 8)
            .and_then(|bytes| bytes.try_into().ok())
            .unwrap_or([0; 4]);
        state.video_codec = video_codec(handler);
    }
}

fn parse_strf(data: &[u8], start: usize, end: usize, state: &mut State) {
    match state.stream {
        Stream::Video => {
            // BITMAPINFOHEADER: biCompression at 16; a zero handler in `strh`
            // still leaves the real fourcc here.
            if state.video_codec.is_none() && end >= start + 20 {
                let compression: [u8; 4] = data
                    .get(start + 16..start + 20)
                    .and_then(|bytes| bytes.try_into().ok())
                    .unwrap_or([0; 4]);
                state.video_codec = video_codec(compression);
            }
            if state.width.is_none() {
                state.width =
                    le_u32(data, start + 4).filter(|width| *width > 0 && *width < 100_000);
            }
            if state.height.is_none() {
                state.height =
                    le_u32(data, start + 8).filter(|height| *height > 0 && *height < 100_000);
            }
        }
        Stream::Audio => {
            if state.audio_codec.is_none() {
                state.audio_codec = le_u16(data, start).and_then(audio_codec);
            }
        }
        Stream::Unknown => {}
    }
}

fn video_codec(fourcc: [u8; 4]) -> Option<&'static str> {
    let codec = match &fourcc {
        b"H264" | b"X264" | b"h264" | b"AVC1" => "h264",
        b"HEVC" | b"H265" | b"hvc1" | b"hev1" => "hevc",
        b"AV01" => "av1",
        b"VP90" => "vp9",
        b"VP80" => "vp8",
        b"DIVX" | b"XVID" | b"DX50" | b"MP42" | b"FMP4" => "mpeg4",
        b"MJPG" => "mjpeg",
        b"IV50" => "indeo5",
        b"MPEG" => "mpeg2",
        _ => return None,
    };
    Some(codec)
}

fn audio_codec(format_tag: u16) -> Option<&'static str> {
    let codec = match format_tag {
        0x0001 => "pcm",
        0x0003 => "pcm",
        0x0050 => "mp2",
        0x0055 => "mp3",
        0x00FF | 0x160 | 0x161 => "aac",
        0x2000 => "ac3",
        0x2001 => "dts",
        0xF1AC => "flac",
        0x704F => "opus",
        _ => return None,
    };
    Some(codec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_vec();
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            bytes.push(0);
        }
        bytes
    }

    fn list(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut inner = kind.to_vec();
        inner.extend_from_slice(payload);
        chunk(b"LIST", &inner)
    }

    fn avih(micro_per_frame: u32, total_frames: u32, width: u32, height: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 56];
        payload[0..4].copy_from_slice(&micro_per_frame.to_le_bytes());
        payload[16..20].copy_from_slice(&total_frames.to_le_bytes());
        payload[32..36].copy_from_slice(&width.to_le_bytes());
        payload[36..40].copy_from_slice(&height.to_le_bytes());
        chunk(b"avih", &payload)
    }

    fn strh(kind: &[u8; 4], handler: &[u8; 4]) -> Vec<u8> {
        let mut payload = vec![0u8; 56];
        payload[0..4].copy_from_slice(kind);
        payload[4..8].copy_from_slice(handler);
        chunk(b"strh", &payload)
    }

    fn strf_audio(format_tag: u16) -> Vec<u8> {
        let mut payload = vec![0u8; 18];
        payload[0..2].copy_from_slice(&format_tag.to_le_bytes());
        payload[2..4].copy_from_slice(&2u16.to_le_bytes());
        payload[4..8].copy_from_slice(&48_000u32.to_le_bytes());
        chunk(b"strf", &payload)
    }

    fn sample_file() -> Vec<u8> {
        let mut hdrl = avih(40_000, 250, 1920, 1080);
        hdrl.extend_from_slice(&list(
            b"strl",
            &[strh(b"vids", b"H264"), chunk(b"strf", &[0u8; 40])].concat(),
        ));
        hdrl.extend_from_slice(&list(
            b"strl",
            &[strh(b"auds", b"\0\0\0\0"), strf_audio(0x0055)].concat(),
        ));
        let mut body = b"AVI ".to_vec();
        body.extend_from_slice(&list(b"hdrl", &hdrl));
        body.extend_from_slice(&list(b"movi", &[0u8; 8]));
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    #[test]
    fn the_main_header_gives_size_duration_codecs_and_frame_rate() {
        let meta = parse_riff(&sample_file());
        assert_eq!(meta.duration_seconds, Some(10));
        assert_eq!(meta.width, Some(1920));
        assert_eq!(meta.height, Some(1080));
        assert_eq!(meta.video_codec, Some("h264"));
        assert_eq!(meta.audio_codec, Some("mp3"));
        assert_eq!(meta.frame_rate, Some(25.0));
    }

    #[test]
    fn something_that_is_not_a_riff_avi_reports_nothing() {
        assert_eq!(parse_riff(b"RIFFxxxxWAVE"), VideoMeta::default());
    }
}
