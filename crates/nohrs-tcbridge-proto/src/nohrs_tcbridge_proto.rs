//! The named-pipe protocol between LumaFiles and `luma-tcbridge.exe`.
//!
//! The bridge loads a Total Commander plugin out of process and answers the main
//! program over one named pipe per plugin. Both sides link this crate and
//! nothing heavier: the bridge has to stay small and start fast, so it may not
//! depend on `nohrs-core` or anything above it (design document §2.1).
//!
//! Every frame starts with a 17-byte little-endian header (§5.2):
//!
//! | offset | size | field |
//! |--------|------|-------|
//! | 0      | 4    | total length in bytes, header included |
//! | 4      | 1    | [`FrameKind`] |
//! | 5      | 8    | request id, which a [`FrameKind::Response`] answers |
//! | 13     | 4    | length of the JSON body |
//! | 17     | n    | JSON body |
//! | 17 + n | …    | binary payload |
//!
//! Only pictures and file heads travel in the payload, never bytes inside the
//! JSON. A frame is at most [`MAX_FRAME`].
//!
//! The conversation: the bridge connects and sends [`Event::Hello`] as its first
//! frame; the main program answers with [`Payload::Welcome`], or closes the pipe
//! when the token or [`PROTO_VERSION`] does not match. After that the main
//! program sends [`Request`] frames and each comes back as a [`FrameKind::Response`]
//! carrying an [`Answer`], in any order. The bridge sends [`Event::Heartbeat`]
//! from the thread that runs plugin calls, so a heartbeat means "not stuck in
//! the plugin", not merely "process alive".

mod message;

#[cfg(windows)]
pub mod pipe;

use std::io::{self, Read, Write};

pub use message::{
    Answer, BridgeError, ContentState, ContentValue, Event, Field, FieldFlags, FieldKind,
    FsContentValue, FsEntry, FsExecuteResult, FsField, FsFieldKind, Level, Payload, Request,
    SortOrder, Substitute, ValueData, ViewerCommand, ViewerFrame, ViewerLabels, ViewerMenuEntry,
};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The protocol both sides must speak; a mismatch refuses the connection.
// Version 2 added the viewer calls (`LoadViewer`, `ViewerOpen`, `ViewerClose`)
// and their answer payload (P2-a, 2026-12-20). Version 3 added the viewer
// window's menu/keyboard channel (`ViewerCommand` / `ViewerBounds` events) and
// the placement, icon, plugin-menu and label fields of `ViewerOpen` (P2-b
// shell + Lister commands, 2026-12-20). Version 4 added viewer thumbnails
// (`ViewerThumbnail` → `Thumbnail`, and `Loaded.preview_bitmap`) (P2-d,
// 2026-12-20). Version 5 added the file system plugin (WFX) calls (`LoadFs`,
// `FsList`) and their answers (P3-a, 2026-12-20). Version 6 added the rest of
// the file system calls (transfers, writing, execute, preview bitmaps,
// content fields, status, disconnect, attributes, times) (P3-c, 2026-12-20).
// Version 7 added custom file system icons (`FsExtractIcon`) and transfer
// progress events (`Event::FsProgress`) (P3.5, 2026-12-21).
// Version 8 added `ViewerPopup`: a borderless viewer window at an exact
// screen rectangle, for the preview panel.
// The two sides are built and shipped together; an older bridge says so at
// the handshake instead of failing on an unknown call later.
pub const PROTO_VERSION: u16 = 8;

/// The largest frame either side accepts (§5.2).
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// The bytes in front of the JSON body.
pub const HEADER_LEN: usize = 17;

/// The request id the handshake uses; calls start at 1.
pub const HANDSHAKE_ID: u64 = 0;

/// What a frame carries (§5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    /// Main program to bridge: a [`Request`].
    Request = 1,
    /// Bridge to main program: the [`Answer`] to a request.
    Response = 2,
    /// Bridge to main program: a plugin callback, needing a reply.
    Callback = 3,
    /// Main program to bridge: the reply to a callback.
    CallbackReply = 4,
    /// Bridge to main program: a one-way notice, an [`Event`].
    Event = 5,
}

impl FrameKind {
    /// The kind a header byte names, or `None` for one this build does not know.
    pub fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Request),
            2 => Some(Self::Response),
            3 => Some(Self::Callback),
            4 => Some(Self::CallbackReply),
            5 => Some(Self::Event),
            _ => None,
        }
    }
}

/// One frame as it travels: its header fields and its two bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Which of the five kinds this is.
    pub kind: FrameKind,
    /// The request this frame answers, or the request's own id.
    pub id: u64,
    /// The JSON body, already serialized.
    pub json: Vec<u8>,
    /// The binary payload, empty unless the message carries raw bytes.
    pub payload: Vec<u8>,
}

impl Frame {
    /// A frame with the JSON body already serialized.
    pub fn new(kind: FrameKind, id: u64, json: Vec<u8>, payload: Vec<u8>) -> Self {
        Self {
            kind,
            id,
            json,
            payload,
        }
    }

    /// A frame whose JSON body is `body`, serialized in place.
    pub fn from_json<T: Serialize>(kind: FrameKind, id: u64, body: &T) -> io::Result<Self> {
        let json = serde_json::to_vec(body)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Self::new(kind, id, json, Vec::new()))
    }

    /// The JSON body read back as `T`.
    pub fn body<T: DeserializeOwned>(&self) -> io::Result<T> {
        serde_json::from_slice(&self.json)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// The frame on the wire, header included.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let json_len = u32::try_from(self.json.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "json body longer than 4 GiB")
        })?;
        let total = HEADER_LEN
            .checked_add(self.json.len())
            .and_then(|sum| sum.checked_add(self.payload.len()))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "frame longer than memory")
            })?;
        if total > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("frame of {total} bytes is over the {MAX_FRAME} limit"),
            ));
        }
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(&(total as u32).to_le_bytes());
        bytes.push(self.kind as u8);
        bytes.extend_from_slice(&self.id.to_le_bytes());
        bytes.extend_from_slice(&json_len.to_le_bytes());
        bytes.extend_from_slice(&self.json);
        bytes.extend_from_slice(&self.payload);
        Ok(bytes)
    }
}

/// Parse one whole frame, header included. The length check comes before any
/// allocation, so a hostile length cannot make the reader reserve the machine.
pub fn decode(bytes: &[u8]) -> io::Result<Frame> {
    if bytes.len() < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame of {} bytes is shorter than its {HEADER_LEN}-byte header",
                bytes.len()
            ),
        ));
    }
    let kind = FrameKind::from_byte(bytes[4]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown frame type {}", bytes[4]),
        )
    })?;
    let declared = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if declared != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame declares {declared} bytes but {} arrived",
                bytes.len()
            ),
        ));
    }
    let json_len = u32::from_le_bytes([bytes[13], bytes[14], bytes[15], bytes[16]]) as usize;
    let body = HEADER_LEN.checked_add(json_len).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the json body's length runs past the address space",
        )
    })?;
    if body > bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "json body of {json_len} bytes runs past the end of a {}-byte frame",
                bytes.len()
            ),
        ));
    }
    let id = u64::from_le_bytes([
        bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12],
    ]);
    Ok(Frame {
        kind,
        id,
        json: bytes[HEADER_LEN..body].to_vec(),
        payload: bytes[body..].to_vec(),
    })
}

/// A declared frame length has to name a whole header and stay under the cap.
fn check_total(total: usize) -> io::Result<()> {
    if total < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {total} bytes is shorter than its {HEADER_LEN}-byte header"),
        ));
    }
    if total > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {total} bytes is over the {MAX_FRAME} limit"),
        ));
    }
    Ok(())
}

/// Read the next frame, waiting for it whole. `Ok(None)` is a stream that ended
/// cleanly between two frames; one that ends inside a frame is an error.
///
/// Timeouts are not survived here: a reader that can time out is read through
/// [`FrameReader`] instead, which keeps the part of a frame that has arrived.
pub fn read_frame<R: Read + ?Sized>(reader: &mut R) -> io::Result<Option<Frame>> {
    let mut length = [0u8; 4];
    let mut got = 0;
    while got < length.len() {
        match reader.read(&mut length[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("the stream ended inside a frame header ({got} of 4 bytes read)"),
                ));
            }
            Ok(read) => got += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let total = u32::from_le_bytes(length) as usize;
    check_total(total)?;
    let mut bytes = vec![0u8; total];
    bytes[..4].copy_from_slice(&length);
    reader.read_exact(&mut bytes[4..])?;
    decode(&bytes).map(Some)
}

/// Reads frames from a stream whose reads may time out between bytes.
///
/// A timeout only pauses the reading: the part of a frame that already
/// arrived is kept, and the next call carries on where the last one stopped.
/// `Ok(None)` therefore means "no complete frame has arrived yet", which is
/// either a quiet stream or a clean end between two frames — [`FrameReader::at_end`]
/// tells the two apart. A stream that ends inside a frame, or a header whose
/// declared length is under the header's own or over [`MAX_FRAME`], is an
/// error, never a panic and never a silently dropped frame.
pub struct FrameReader<R> {
    reader: R,
    /// Bytes that have arrived but do not make a whole frame yet, always
    /// starting at the beginning of a frame.
    pending: Vec<u8>,
    /// The stream ended cleanly between two frames.
    ended: bool,
}

impl<R: Read> FrameReader<R> {
    /// A reader that starts with nothing read and nothing held over.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Vec::new(),
            ended: false,
        }
    }

    /// Whether the stream ended cleanly at a frame boundary.
    pub fn at_end(&self) -> bool {
        self.ended
    }

    /// Bytes of a frame that has begun to arrive but is not complete yet.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// The next whole frame, or `Ok(None)` when none has arrived yet.
    pub fn read_frame(&mut self) -> io::Result<Option<Frame>> {
        loop {
            if self.ended {
                return Ok(None);
            }
            if self.pending.len() >= 4 {
                let total = u32::from_le_bytes([
                    self.pending[0],
                    self.pending[1],
                    self.pending[2],
                    self.pending[3],
                ]) as usize;
                check_total(total)?;
                if self.pending.len() >= total {
                    let frame = decode(&self.pending[..total])?;
                    self.pending.drain(..total);
                    return Ok(Some(frame));
                }
            }
            let mut chunk = [0u8; 8192];
            match self.reader.read(&mut chunk) {
                Ok(0) => {
                    self.ended = true;
                    if self.pending.is_empty() {
                        return Ok(None);
                    }
                    let read = self.pending.len();
                    self.pending.clear();
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("the stream ended inside a frame ({read} bytes read)"),
                    ));
                }
                Ok(read) => self.pending.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => return Ok(None),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// Write one frame whole, so a reader never sees half of it.
pub fn write_frame<W: Write + ?Sized>(writer: &mut W, frame: &Frame) -> io::Result<()> {
    writer.write_all(&frame.encode()?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> Frame {
        Frame::new(
            FrameKind::Response,
            7,
            br#"{"result":"ok"}"#.to_vec(),
            vec![1, 2, 3],
        )
    }

    #[test]
    fn a_frame_survives_the_wire_with_both_bodies() {
        let frame = sample();
        let bytes = frame.encode().unwrap();
        assert_eq!(bytes.len(), HEADER_LEN + 15 + 3);
        let back = decode(&bytes).unwrap();
        assert_eq!(back, frame);
    }

    #[test]
    fn the_header_lays_out_as_documented() {
        let bytes = sample().encode().unwrap();
        assert_eq!(&bytes[..4], &35u32.to_le_bytes());
        assert_eq!(bytes[4], FrameKind::Response as u8);
        assert_eq!(&bytes[5..13], &7u64.to_le_bytes());
        assert_eq!(&bytes[13..17], &15u32.to_le_bytes());
        assert_eq!(&bytes[17..32], br#"{"result":"ok"}"#);
        assert_eq!(&bytes[32..], &[1, 2, 3]);
    }

    #[test]
    fn an_empty_stream_is_none_and_a_cut_frame_is_an_error() {
        let mut empty: &[u8] = &[];
        assert!(read_frame(&mut empty).unwrap().is_none());

        let bytes = sample().encode().unwrap();
        for cut in 1..bytes.len() {
            let mut cut_stream = &bytes[..cut];
            let error = read_frame(&mut cut_stream).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "cut at {cut}");
        }
    }

    #[test]
    fn two_frames_read_back_to_back() {
        let first = sample();
        let second = Frame::new(FrameKind::Event, 0, b"{}".to_vec(), Vec::new());
        let mut stream = first.encode().unwrap();
        stream.extend(second.encode().unwrap());
        let mut reader: &[u8] = &stream;
        assert_eq!(read_frame(&mut reader).unwrap(), Some(first));
        assert_eq!(read_frame(&mut reader).unwrap(), Some(second));
        assert!(read_frame(&mut reader).unwrap().is_none());
    }

    #[test]
    fn a_length_over_the_limit_is_refused_before_it_is_read() {
        let mut header = (MAX_FRAME as u32 + 1).to_le_bytes().to_vec();
        header.extend([0u8; 8]);
        let mut stream: &[u8] = &header;
        let error = read_frame(&mut stream).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_header_that_does_not_add_up_is_refused() {
        let mut bytes = sample().encode().unwrap();
        bytes[13..17].copy_from_slice(&1_000u32.to_le_bytes());
        assert_eq!(
            decode(&bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        bytes[4] = 9;
        assert_eq!(
            decode(&bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        assert_eq!(
            decode(&bytes[..16]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn a_frame_over_the_limit_cannot_be_encoded() {
        // The limit is on the whole frame, its header included.
        let full = MAX_FRAME - HEADER_LEN;
        let big = Frame::new(FrameKind::Event, 0, Vec::new(), vec![0u8; full]);
        assert!(big.encode().is_ok());
        let too_big = Frame::new(FrameKind::Event, 0, Vec::new(), vec![0u8; full + 1]);
        assert_eq!(
            too_big.encode().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn every_frame_kind_has_its_own_byte() {
        for kind in [
            FrameKind::Request,
            FrameKind::Response,
            FrameKind::Callback,
            FrameKind::CallbackReply,
            FrameKind::Event,
        ] {
            assert_eq!(FrameKind::from_byte(kind as u8), Some(kind));
        }
        assert_eq!(FrameKind::from_byte(0), None);
        assert_eq!(FrameKind::from_byte(6), None);
    }

    #[test]
    fn a_declared_length_under_the_header_is_refused_not_panicked() {
        for total in 0..HEADER_LEN {
            let mut bytes = (total as u32).to_le_bytes().to_vec();
            bytes.extend([0u8; 5]);
            let error = read_frame(&mut bytes.as_slice()).unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "total {total}: {error}"
            );
            let mut frames = FrameReader::new(bytes.as_slice());
            let error = frames.read_frame().unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "total {total}: {error}"
            );
        }
    }

    /// Hands out at most `piece` bytes per read and times out between pieces,
    /// the way a pipe read under a short tick does.
    struct Trickle<'a> {
        bytes: &'a [u8],
        piece: usize,
        timeouts: usize,
    }

    impl Read for Trickle<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.bytes.is_empty() {
                return Ok(0);
            }
            if self.timeouts > 0 {
                self.timeouts -= 1;
                return Err(io::Error::new(io::ErrorKind::TimedOut, "nothing yet"));
            }
            let take = self.piece.min(buffer.len()).min(self.bytes.len());
            buffer[..take].copy_from_slice(&self.bytes[..take]);
            self.bytes = &self.bytes[take..];
            self.timeouts = 1;
            Ok(take)
        }
    }

    #[test]
    fn a_frame_trickling_in_across_timeouts_is_not_lost() {
        let first = sample();
        let second = Frame::new(FrameKind::Event, 0, b"{}".to_vec(), Vec::new());
        let mut bytes = first.encode().unwrap();
        bytes.extend(second.encode().unwrap());
        let mut frames = FrameReader::new(Trickle {
            bytes: &bytes,
            piece: 3,
            timeouts: 0,
        });
        let mut seen = Vec::new();
        let mut quiet = 0;
        while seen.len() < 2 {
            match frames.read_frame().unwrap() {
                Some(frame) => {
                    seen.push(frame);
                    quiet = 0;
                }
                None => {
                    assert!(!frames.at_end(), "the stream has not ended yet");
                    quiet += 1;
                    assert!(quiet < 200, "the frame never completed");
                }
            }
        }
        assert_eq!(seen, vec![first, second]);
        assert_eq!(frames.pending(), 0);
        assert!(frames.read_frame().unwrap().is_none());
        assert!(frames.at_end());
    }

    #[test]
    fn a_quiet_stream_is_not_an_end_but_a_cut_one_is_an_error() {
        struct Quiet;
        impl Read for Quiet {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::TimedOut, "quiet"))
            }
        }
        let mut quiet = FrameReader::new(Quiet);
        assert!(quiet.read_frame().unwrap().is_none());
        assert!(!quiet.at_end());
        assert_eq!(quiet.pending(), 0);

        let bytes = sample().encode().unwrap();
        let mut cut = FrameReader::new(&bytes[..bytes.len() - 1]);
        let error = cut.read_frame().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(cut.at_end());
    }
}
