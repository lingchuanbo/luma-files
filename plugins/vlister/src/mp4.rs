//! ISO base media headers: MP4, M4V and MOV.
//!
//! The top-level box list is walked with 16-byte header reads (`moov` can sit
//! after a multi-gigabyte `mdat`, so nothing is read in between), then the
//! `moov` payload is read once and parsed in memory.

use crate::lumafiles::plugin::types::PluginError;

use crate::source::{be_u32, be_u64, read_at, ByteSource, VideoMeta};

/// `moov` is normally a few hundred KiB; the cap keeps a corrupt or unusual
/// file from making the column read megabytes it does not need.
const MAX_MOOV_BYTES: u64 = 8 * 1024 * 1024;

/// One box found by [`Boxes`].
struct Found<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}

/// Iterates the boxes in one buffer.
struct Boxes<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Boxes<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }
}

impl<'a> Iterator for Boxes<'a> {
    type Item = Found<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let remaining = self.data.len().checked_sub(self.position)?;
        if remaining < 8 {
            return None;
        }
        let mut size = u64::from(be_u32(self.data, self.position)?);
        let kind: [u8; 4] = self
            .data
            .get(self.position + 4..self.position + 8)?
            .try_into()
            .ok()?;
        let mut header = 8usize;
        if size == 1 {
            size = be_u64(self.data, self.position + 8)?;
            header = 16;
        } else if size == 0 {
            // "To the end of the file": only meaningful for the last box.
            size = remaining as u64;
        }
        if size < header as u64 {
            return None;
        }
        let start = self.position.checked_add(header)?;
        let end = self
            .position
            .checked_add(usize::try_from(size).ok()?)?
            .min(self.data.len());
        self.position = self.position.checked_add(usize::try_from(size).ok()?)?;
        Some(Found {
            kind,
            payload: self.data.get(start..end)?,
        })
    }
}

fn find<'a>(data: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    Boxes::new(data)
        .find(|found| &found.kind == wanted)
        .map(|found| found.payload)
}

/// Parse the header of an MP4/MOV file.
pub(crate) fn parse(source: &dyn ByteSource) -> Result<VideoMeta, PluginError> {
    let size = source.size();
    let mut offset = 0u64;
    let mut moov = None;
    while offset.saturating_add(8) <= size {
        let header = read_at(source, offset, 16)?;
        if header.len() < 8 {
            break;
        }
        let mut box_size = u64::from(be_u32(&header, 0).unwrap_or(0));
        let kind = &header[4..8];
        let mut header_len = 8u64;
        if box_size == 1 {
            box_size = be_u64(&header, 8).unwrap_or(0);
            header_len = 16;
        } else if box_size == 0 {
            box_size = size - offset;
        }
        if box_size < header_len || box_size == 0 {
            break;
        }
        if kind == b"moov" {
            let start = offset + header_len;
            let end = (offset + box_size).min(size);
            moov = Some((start, end - start));
            break;
        }
        offset = offset.saturating_add(box_size);
    }
    let Some((start, length)) = moov else {
        return Ok(VideoMeta::default());
    };
    let data = read_at(source, start, length.min(MAX_MOOV_BYTES))?;
    Ok(parse_moov(&data))
}

#[derive(Default)]
struct Track {
    kind: TrackKind,
    width: Option<u32>,
    height: Option<u32>,
    codec: Option<&'static str>,
    timescale: Option<u32>,
    duration: Option<u64>,
    samples: Option<u64>,
    sample_duration: Option<u64>,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum TrackKind {
    #[default]
    Unknown,
    Video,
    Audio,
}

fn parse_moov(data: &[u8]) -> VideoMeta {
    let mut meta = VideoMeta::default();
    let mut movie_duration = None;
    let mut tracks = Vec::new();
    for found in Boxes::new(data) {
        match &found.kind {
            b"mvhd" => movie_duration = parse_mvhd(found.payload),
            b"trak" => tracks.push(parse_trak(found.payload)),
            _ => {}
        }
    }
    if let Some(duration) = movie_duration {
        meta.duration_seconds = Some(duration);
    }

    let video = tracks.iter().find(|track| track.kind == TrackKind::Video);
    let audio = tracks.iter().find(|track| track.kind == TrackKind::Audio);
    if let Some(video) = video {
        meta.width = video.width;
        meta.height = video.height;
        meta.video_codec = video.codec;
        meta.frame_rate = frame_rate(video);
        if meta.duration_seconds.is_none() {
            meta.duration_seconds = track_duration(video);
        }
    }
    if let Some(audio) = audio {
        meta.audio_codec = audio.codec;
    }
    meta
}

/// `mvhd`: movie timescale and duration, in seconds.
fn parse_mvhd(payload: &[u8]) -> Option<u64> {
    let version = *payload.first()?;
    let (timescale, duration) = if version == 1 {
        (be_u32(payload, 20)?, be_u64(payload, 24)?)
    } else {
        (be_u32(payload, 12)?, u64::from(be_u32(payload, 16)?))
    };
    seconds(timescale, duration)
}

fn seconds(timescale: u32, duration: u64) -> Option<u64> {
    if timescale == 0 || duration == 0 {
        return None;
    }
    let seconds = duration as f64 / f64::from(timescale);
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    Some(seconds.round().max(1.0) as u64)
}

fn track_duration(track: &Track) -> Option<u64> {
    seconds(track.timescale?, track.duration?)
}

/// Frames per second from the sample table: `stts` gives the sample count and
/// the sum of the sample durations in the track's timescale.
fn frame_rate(track: &Track) -> Option<f64> {
    let samples = track.samples?;
    let duration = track.sample_duration?;
    let timescale = track.timescale?;
    if samples == 0 || duration == 0 || timescale == 0 {
        return None;
    }
    let fps = samples as f64 * f64::from(timescale) / duration as f64;
    if fps.is_finite() && fps > 0.0 {
        Some(fps)
    } else {
        None
    }
}

fn parse_trak(payload: &[u8]) -> Track {
    let mut track = Track::default();
    if let Some(tkhd) = find(payload, b"tkhd") {
        let (width, height) = parse_tkhd(tkhd);
        track.width = width;
        track.height = height;
    }
    if let Some(mdia) = find(payload, b"mdia") {
        if let Some(mdhd) = find(mdia, b"mdhd") {
            let (timescale, duration) = parse_mdhd(mdhd);
            track.timescale = timescale;
            track.duration = duration;
        }
        if let Some(hdlr) = find(mdia, b"hdlr") {
            track.kind = match hdlr.get(8..12) {
                Some(b"vide") => TrackKind::Video,
                Some(b"soun") => TrackKind::Audio,
                _ => TrackKind::Unknown,
            };
        }
        if let Some(stbl) = find(mdia, b"minf").and_then(|minf| find(minf, b"stbl")) {
            if let Some(stsd) = find(stbl, b"stsd") {
                track.codec = sample_entry(stsd).and_then(|fourcc| match track.kind {
                    TrackKind::Video => video_codec(fourcc),
                    TrackKind::Audio => audio_codec(fourcc),
                    TrackKind::Unknown => None,
                });
            }
            if let Some(stts) = find(stbl, b"stts") {
                let (samples, duration) = parse_stts(stts);
                track.samples = samples;
                track.sample_duration = duration;
            }
        }
    }
    track
}

/// `tkhd`: display width and height, stored as 16.16 fixed point.
fn parse_tkhd(payload: &[u8]) -> (Option<u32>, Option<u32>) {
    let width = if *payload.first().unwrap_or(&0) == 1 {
        be_u32(payload, 88)
    } else {
        be_u32(payload, 76)
    };
    let height = if *payload.first().unwrap_or(&0) == 1 {
        be_u32(payload, 92)
    } else {
        be_u32(payload, 80)
    };
    let whole = |value: Option<u32>| value.map(|v| v >> 16).filter(|v| *v > 0);
    (whole(width), whole(height))
}

/// `mdhd`: media timescale and duration.
fn parse_mdhd(payload: &[u8]) -> (Option<u32>, Option<u64>) {
    if *payload.first().unwrap_or(&0) == 1 {
        (be_u32(payload, 20), be_u64(payload, 24))
    } else {
        (be_u32(payload, 12), be_u32(payload, 16).map(u64::from))
    }
}

/// The first sample entry's format, four characters.
fn sample_entry(stsd: &[u8]) -> Option<[u8; 4]> {
    let _entry_count = be_u32(stsd, 4)?;
    let entry = stsd.get(8..)?;
    let _size = be_u32(entry, 0)?;
    entry.get(4..8)?.try_into().ok()
}

/// Total samples and the sum of their durations from `stts`.
fn parse_stts(stts: &[u8]) -> (Option<u64>, Option<u64>) {
    let Some(count) = be_u32(stts, 4) else {
        return (None, None);
    };
    let mut samples = 0u64;
    let mut duration = 0u64;
    for index in 0..count {
        let Some(entry) = usize::try_from(index).ok().and_then(|index| {
            let start = 8usize.checked_add(index.checked_mul(8)?)?;
            stts.get(start..start.checked_add(8)?)
        }) else {
            break;
        };
        let sample_count = u64::from(be_u32(entry, 0).unwrap_or(0));
        let sample_delta = u64::from(be_u32(entry, 4).unwrap_or(0));
        samples = samples.saturating_add(sample_count);
        duration = duration.saturating_add(sample_count.saturating_mul(sample_delta));
    }
    if samples == 0 || duration == 0 {
        (None, None)
    } else {
        (Some(samples), Some(duration))
    }
}

fn video_codec(fourcc: [u8; 4]) -> Option<&'static str> {
    let codec = match &fourcc {
        b"avc1" | b"avc3" | b"AVC1" => "h264",
        b"hvc1" | b"hev1" | b"hvc2" => "hevc",
        b"av01" => "av1",
        b"vp09" => "vp9",
        b"vp08" => "vp8",
        b"mp4v" | b"MP4V" => "mpeg4",
        b"mjpa" | b"mjpb" => "mjpeg",
        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" => "prores",
        b"dvh1" | b"dvhe" => "hevc",
        _ => return None,
    };
    Some(codec)
}

fn audio_codec(fourcc: [u8; 4]) -> Option<&'static str> {
    let codec = match &fourcc {
        b"mp4a" | b"MP4A" => "aac",
        b"ac-3" => "ac3",
        b"ec-3" => "eac3",
        b"Opus" => "opus",
        b"fLaC" => "flac",
        b"alac" => "alac",
        b"dtsc" | b"dtsh" | b"dtsl" => "dts",
        b"samr" | b"sawb" => "amr",
        b"lpcm" | b"sowt" | b"twos" | b"in24" | b"in32" => "pcm",
        b".mp3" | b"mp3 " => "mp3",
        _ => return None,
    };
    Some(codec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::read_at;

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()) as u32;
        let mut bytes = size.to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 100];
        payload[12..16].copy_from_slice(&timescale.to_be_bytes());
        payload[16..20].copy_from_slice(&duration.to_be_bytes());
        boxed(b"mvhd", &payload)
    }

    fn tkhd_v0(width: u32, height: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 84];
        payload[76..80].copy_from_slice(&(width << 16).to_be_bytes());
        payload[80..84].copy_from_slice(&(height << 16).to_be_bytes());
        boxed(b"tkhd", &payload)
    }

    fn mdhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 24];
        payload[12..16].copy_from_slice(&timescale.to_be_bytes());
        payload[16..20].copy_from_slice(&duration.to_be_bytes());
        boxed(b"mdhd", &payload)
    }

    fn hdlr(kind: &[u8; 4]) -> Vec<u8> {
        let mut payload = vec![0u8; 20];
        payload[8..12].copy_from_slice(kind);
        boxed(b"hdlr", &payload)
    }

    fn stsd(fourcc: &[u8; 4]) -> Vec<u8> {
        let mut payload = vec![0u8; 8];
        payload[4..8].copy_from_slice(&1u32.to_be_bytes());
        let mut entry = 16u32.to_be_bytes().to_vec();
        entry.extend_from_slice(fourcc);
        entry.extend_from_slice(&[0u8; 4]);
        payload.extend_from_slice(&entry);
        boxed(b"stsd", &payload)
    }

    fn stts(samples: u32, delta: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 8];
        payload[4..8].copy_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&samples.to_be_bytes());
        payload.extend_from_slice(&delta.to_be_bytes());
        boxed(b"stts", &payload)
    }

    fn trak(
        width: u32,
        height: u32,
        kind: &[u8; 4],
        fourcc: &[u8; 4],
        samples: u32,
        delta: u32,
    ) -> Vec<u8> {
        let mut stbl = stsd(fourcc);
        stbl.extend_from_slice(&stts(samples, delta));
        let minf = boxed(b"minf", &boxed(b"stbl", &stbl));
        let mut mdia = mdhd_v0(1000, 10_000);
        mdia.extend_from_slice(&hdlr(kind));
        mdia.extend_from_slice(&minf);
        let mut payload = tkhd_v0(width, height);
        payload.extend_from_slice(&boxed(b"mdia", &mdia));
        boxed(b"trak", &payload)
    }

    #[test]
    fn a_video_track_gives_size_codec_and_frame_rate() {
        let mut moov = mvhd_v0(1000, 10_000);
        moov.extend_from_slice(&trak(1920, 1080, b"vide", b"avc1", 300, 40));
        let meta = parse_moov(&moov);
        assert_eq!(meta.duration_seconds, Some(10));
        assert_eq!(meta.width, Some(1920));
        assert_eq!(meta.height, Some(1080));
        assert_eq!(meta.video_codec, Some("h264"));
        assert_eq!(meta.frame_rate, Some(25.0));
        assert_eq!(meta.audio_codec, None);
    }

    #[test]
    fn the_moov_can_follow_a_mdat() {
        let mut moov = mvhd_v0(1000, 2000);
        moov.extend_from_slice(&trak(640, 480, b"vide", b"hvc1", 25, 40));
        let mut file = boxed(b"ftyp", b"isomisom");
        file.extend_from_slice(&boxed(b"mdat", &[0u8; 32]));
        file.extend_from_slice(&boxed(b"moov", &moov));
        let meta = parse(&(&file[..])).expect("parse");
        assert_eq!(meta.duration_seconds, Some(2));
        assert_eq!(meta.width, Some(640));
        assert_eq!(meta.video_codec, Some("hevc"));
        assert_eq!(meta.frame_rate, Some(25.0));
    }

    #[test]
    fn a_file_without_moov_reports_nothing() {
        let file = boxed(b"ftyp", b"isomisom");
        let meta = parse(&(&file[..])).expect("parse");
        assert_eq!(meta, VideoMeta::default());
    }

    #[test]
    fn read_at_is_used_for_the_box_walk() {
        let file = boxed(b"ftyp", b"isom");
        assert_eq!(
            read_at(&&file[..], 0, 4).expect("read"),
            12u32.to_be_bytes()
        );
    }
}
