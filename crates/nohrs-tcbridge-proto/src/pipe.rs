//! One end of a named pipe, opened for overlapped I/O.
//!
//! Both ends of the pipe read and write at once. The main program writes one
//! request while still waiting for the answer to the one before, and the
//! bridge takes a stop request while its other thread sits inside the plugin.
//! A synchronous pipe handle cannot do that: Windows lets a synchronous file
//! object carry one operation at a time, so a read left waiting holds every
//! write behind it — which is how a handshake waits forever for an answer
//! that is itself waiting to be written. So the handle has to be opened with
//! `FILE_FLAG_OVERLAPPED` wherever it is made, and every read and write here
//! waits on an event of its own.
//!
//! This is the one place in the crate with `unsafe`, and it is for Windows
//! only; elsewhere the crate is the frames and the messages and nothing else.
#![allow(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::{HRESULT, PCWSTR};

/// The reading half of a pipe's end. It belongs on the one thread that reads;
/// how long a read may wait is set with [`PipeReader::wait_at_most`].
pub struct PipeReader {
    pipe: Arc<Pipe>,
    operation: Operation,
    timeout: Option<Duration>,
}

/// The writing half of a pipe's end, for the thread that writes.
pub struct PipeWriter {
    pipe: Arc<Pipe>,
    operation: Operation,
}

/// The handle both halves share. It is closed when both are gone.
struct Pipe(OwnedHandle);

/// An operation in flight or just finished, and the event the system signals
/// when it is.
struct Operation {
    overlapped: OVERLAPPED,
    event: OwnedHandle,
}

// SAFETY: an operation structure is only ever touched by the thread that holds
// its half, and the system is through with it by the time each call returns.
unsafe impl Send for PipeReader {}
// SAFETY: as above.
unsafe impl Send for PipeWriter {}

/// Splits a pipe handle, opened for overlapped I/O, into its two halves.
pub fn pipe_end(handle: OwnedHandle) -> io::Result<(PipeReader, PipeWriter)> {
    let pipe = Arc::new(Pipe(handle));
    Ok((
        PipeReader {
            pipe: Arc::clone(&pipe),
            operation: Operation::new()?,
            timeout: None,
        },
        PipeWriter {
            pipe,
            operation: Operation::new()?,
        },
    ))
}

impl PipeReader {
    /// How long a read may wait for something to arrive; `None` is for as long
    /// as it takes. A read that gives up fails with
    /// [`io::ErrorKind::TimedOut`].
    pub fn wait_at_most(&mut self, timeout: Option<Duration>) {
        self.timeout = timeout;
    }
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.operation.reset()?;
        // SAFETY: `buffer` stays alive until the operation is over — it has
        // either finished already, or is waited for below and, on giving up,
        // cancelled and waited out — and the operation structure is used by
        // this thread alone.
        let started = unsafe {
            ReadFile(
                self.pipe.raw(),
                Some(buffer),
                None,
                Some(&mut self.operation.overlapped),
            )
        };
        match self.operation.finish(&self.pipe, started, self.timeout) {
            // The other end is gone. For a reader that is the end of the
            // file, which is what `read_frame` needs to say "cleanly closed".
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE.0 as i32) => Ok(0),
            other => other,
        }
    }
}

impl Write for PipeWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        self.operation.reset()?;
        // SAFETY: as for reading, with `buffer` only read.
        let started = unsafe {
            WriteFile(
                self.pipe.raw(),
                Some(buffer),
                None,
                Some(&mut self.operation.overlapped),
            )
        };
        self.operation.finish(&self.pipe, started, None)
    }

    fn flush(&mut self) -> io::Result<()> {
        // Nothing is held back: every write is complete when it returns.
        Ok(())
    }
}

impl Pipe {
    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
}

impl Operation {
    fn new() -> io::Result<Self> {
        // SAFETY: an unnamed event of this process's own, reset by hand and
        // not signaled to begin with; on `Ok` the handle is valid and ours.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(io_error)?;
        // SAFETY: the handle is valid, and nothing else owns it.
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        Ok(Self {
            overlapped: OVERLAPPED {
                hEvent: HANDLE(event.as_raw_handle()),
                ..OVERLAPPED::default()
            },
            event,
        })
    }

    fn raw_event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }

    /// The event is signaled when an operation finishes, and stays so until
    /// cleared: this is what makes the wait below mean "this operation".
    fn reset(&mut self) -> io::Result<()> {
        // SAFETY: the event handle is valid for as long as this structure.
        unsafe { ResetEvent(self.raw_event()) }.map_err(io_error)
    }

    /// Waits for the operation `started` began, up to `timeout`, and says how
    /// many bytes it moved. On giving up, the operation is cancelled and its
    /// cancellation waited for, so that the buffer is the caller's again.
    fn finish(
        &mut self,
        pipe: &Pipe,
        started: windows::core::Result<()>,
        timeout: Option<Duration>,
    ) -> io::Result<usize> {
        let pending = match &started {
            Ok(()) => false,
            Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
            Err(error) => return Err(io_error(error.clone())),
        };
        if pending {
            // SAFETY: waits on this operation's own event, for at most `timeout`.
            let waited = unsafe { WaitForSingleObject(self.raw_event(), millis(timeout)) };
            if waited != WAIT_OBJECT_0 {
                // SAFETY: cancels this operation alone. Failing here means it
                // finished in the meantime, which the next call sorts out.
                drop(unsafe { CancelIoEx(pipe.raw(), Some(&self.overlapped)) });
                let mut moved = 0u32;
                // SAFETY: waits until the operation is done, one way or the
                // other, so that the caller's buffer is no longer in use.
                let finished =
                    unsafe { GetOverlappedResult(pipe.raw(), &self.overlapped, &mut moved, true) };
                return match finished {
                    Ok(()) => Ok(moved as usize),
                    Err(_) => Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "nothing came over the pipe in time",
                    )),
                };
            }
        }
        let mut moved = 0u32;
        // SAFETY: the operation has finished, so this only reads its result.
        unsafe { GetOverlappedResult(pipe.raw(), &self.overlapped, &mut moved, true) }
            .map(|()| moved as usize)
            .map_err(io_error)
    }
}

/// `error` as an I/O error, with a Win32 failure carrying its own code, so
/// that the end of a pipe can be told from a read that gave up.
fn io_error(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    match code & 0xFFFF_0000 {
        0x8007_0000 => io::Error::from_raw_os_error((code & 0xFFFF) as i32),
        _ => io::Error::other(error.to_string()),
    }
}

/// `None` is no limit, which for `WaitForSingleObject` is all ones.
fn millis(timeout: Option<Duration>) -> u32 {
    timeout
        .and_then(|timeout| u32::try_from(timeout.as_millis()).ok())
        .unwrap_or(u32::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[allow(unsafe_code)]
mod tests {
    use std::os::windows::io::FromRawHandle;
    use std::time::Instant;

    use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::core::PCWSTR;

    use super::*;
    use crate::{Frame, FrameKind, FrameReader, read_frame, write_frame};

    /// A pipe whose two ends are both here, both opened for overlapped I/O.
    fn pair() -> ((PipeReader, PipeWriter), (PipeReader, PipeWriter)) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let name = format!(
            r"\\.\pipe\nohrs-tcbridge-proto-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `wide` is zero-ended; the handle is valid unless invalid.
        let server = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                None,
            )
        };
        assert!(!server.is_invalid(), "{}", io::Error::last_os_error());
        // SAFETY: as above; opens the instance just made.
        let client = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
                None,
            )
        }
        .unwrap();
        // SAFETY: a connected server handle; the client is already there, so
        // this has nothing left to wait for.
        match unsafe { ConnectNamedPipe(server, None) } {
            Ok(()) => {}
            Err(error) => assert_eq!(
                error.code(),
                HRESULT::from_win32(ERROR_PIPE_CONNECTED.0),
                "{error}"
            ),
        }
        // SAFETY: both handles came from the calls above and are owned by the halves from here on.
        unsafe {
            (
                pipe_end(OwnedHandle::from_raw_handle(server.0)).unwrap(),
                pipe_end(OwnedHandle::from_raw_handle(client.0)).unwrap(),
            )
        }
    }

    #[test]
    fn both_directions_carry_whole_frames_at_the_same_time() {
        let (mut here, mut there) = pair();

        /// Writes as many frames as it reads, one after the other.
        fn round_trip(reader: &mut PipeReader, writer: &mut PipeWriter) {
            for round in 0..200u64 {
                write_frame(
                    writer,
                    &Frame::new(
                        FrameKind::Request,
                        round,
                        b"{}".to_vec(),
                        vec![round as u8; 1000],
                    ),
                )
                .unwrap();
                let got = read_frame(reader).unwrap().unwrap();
                assert_eq!(got.id, round);
                assert_eq!(got.kind, FrameKind::Request);
            }
        }

        // Each side writes while the other is reading, and reads while the
        // other is writing: what a synchronous handle could not do.
        let other = std::thread::spawn(move || round_trip(&mut there.0, &mut there.1));
        round_trip(&mut here.0, &mut here.1);
        other.join().unwrap();
    }

    #[test]
    fn a_read_gives_up_when_nothing_comes() {
        let (mut here, _there) = pair();
        here.0.wait_at_most(Some(Duration::from_millis(50)));
        let started = Instant::now();
        let mut byte = [0u8; 1];
        assert_eq!(
            here.0.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(started.elapsed() >= Duration::from_millis(40));
        // Having given up once changes nothing for the next read.
        here.0.wait_at_most(None);
        let mut greeting = vec![0u8; 5];
        std::thread::spawn(move || {
            let mut there = _there;
            there.1.write_all(b"hello").unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        here.0.read_exact(&mut greeting).unwrap();
        assert_eq!(&greeting, b"hello");
    }

    #[test]
    fn the_far_end_leaving_is_a_clean_end_and_no_longer_a_pipe() {
        let (mut here, there) = pair();
        drop(there);
        let mut byte = [0u8; 1];
        assert_eq!(here.0.read(&mut byte).unwrap(), 0);
        assert!(here.1.write_all(b"late").is_err());
    }

    #[test]
    fn a_frame_that_trickles_in_across_ticks_is_read_whole() {
        let (mut here, mut there) = pair();
        here.0.wait_at_most(Some(Duration::from_millis(80)));
        // The frame is bigger than one pipe buffer and is written in pieces,
        // with more than a tick between them: a reader that starts over on
        // every timeout would lose its place at the first pause.
        let frame = Frame::new(
            FrameKind::Response,
            7,
            br#"{"result":"ok"}"#.to_vec(),
            vec![9u8; 200_000],
        );
        let bytes = frame.encode().unwrap();
        let writer = std::thread::spawn(move || {
            let (head, tail) = bytes.split_at(600);
            there.1.write_all(head).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            there.1.write_all(tail).unwrap();
            drop(there);
        });

        let mut frames = FrameReader::new(here.0);
        let started = Instant::now();
        let mut read = None;
        while read.is_none() {
            if started.elapsed() > Duration::from_secs(10) {
                panic!("the frame never completed");
            }
            read = frames.read_frame().unwrap();
        }
        assert_eq!(read.unwrap(), frame);
        assert!(!frames.at_end());
        while !frames.at_end() {
            assert!(frames.read_frame().unwrap().is_none());
        }
        writer.join().unwrap();
    }
}
