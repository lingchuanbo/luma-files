//! The bridge's side of the pipe.
//!
//! Two threads (design document §5.4). The call thread runs every plugin call,
//! strictly one at a time, because Total Commander plugins are not written to
//! be called from several threads. The one exception is `ContentStopGetValueW`,
//! which the SDK says is called while a value call is still running, so the
//! reader thread makes that call itself. Between calls the call thread sends a
//! heartbeat, which lets the main program tell a bridge that is merely busy
//! from one that is stuck inside the plugin.

use std::ffi::OsString;
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use nohrs_tcbridge_proto::pipe::{PipeReader, PipeWriter, pipe_end};
use nohrs_tcbridge_proto::{
    Answer, BridgeError, Event, Frame, FrameKind, HANDSHAKE_ID, PROTO_VERSION, Payload, Request,
    read_frame, write_frame,
};
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, OPEN_EXISTING,
};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows::core::{HRESULT, PCWSTR};

use crate::fs::FsPlugin;
use crate::plugin::{Plugin, Stopper};
use crate::viewer::ViewerSession;

/// How long to keep trying the pipe when its only instance is still taken.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for the main program to accept the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the call thread says it is idle. The main program gives up on a
/// bridge after a minute of silence, so four of these fit in that.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// How long the reader thread gives the call thread to end the process itself
/// once the main program is gone, before ending it for it.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// The call thread's stack. Plugins are often written for a thread with more
/// room than Rust gives its main thread, and large buffers on the stack are
/// common in them.
const CALL_STACK: usize = 8 << 20;

/// What the main program started this bridge with.
struct Options {
    /// The pipe to connect to.
    pipe: String,
    /// The one-time token that proves this is the bridge that was started.
    token: String,
}

/// What the reader thread hands the call thread.
enum FromReader {
    /// The answer to the handshake.
    Welcome(Frame),
    /// A request to carry out, as it arrived.
    Request(Frame),
    /// The pipe is gone.
    Closed,
}

/// The bridge program: connects, shakes hands, and answers until it is
/// unloaded or the main program goes away.
pub(crate) fn main() -> ExitCode {
    let options = match Options::parse(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("luma-tcbridge: {message}");
            return ExitCode::from(2);
        }
    };
    // SAFETY: only this process's error mode is set, so that a plugin crashing
    // ends the process at once instead of behind a system dialog.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let calls = thread::Builder::new()
        .name("luma-tcbridge-calls".into())
        .stack_size(CALL_STACK)
        .spawn(move || run(&options));
    let outcome = match calls {
        Err(error) => Err(error.to_string()),
        Ok(calls) => match calls.join() {
            Ok(outcome) => outcome,
            Err(_) => Err("the call thread panicked".into()),
        },
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("luma-tcbridge: {message}");
            ExitCode::FAILURE
        }
    }
}

impl Options {
    /// `--pipe <name> --token <token>`, each also accepted as `--flag=value`.
    fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut rest = arguments
            .into_iter()
            .map(|argument| argument.to_string_lossy().into_owned());
        let mut pipe = None;
        let mut token = None;
        while let Some(argument) = rest.next() {
            let (flag, value) = match argument.split_once('=') {
                Some((flag, value)) => (flag.to_owned(), value.to_owned()),
                None => match rest.next() {
                    Some(value) => (argument, value),
                    None => return Err(format!("{argument} needs a value")),
                },
            };
            match flag.as_str() {
                "--pipe" => pipe = Some(value),
                "--token" => token = Some(value),
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(Self {
            pipe: pipe.ok_or("--pipe is required")?,
            token: token.ok_or("--token is required")?,
        })
    }
}

/// The call thread: connects, starts the reader thread, and serves.
fn run(options: &Options) -> Result<(), String> {
    let (reader, writer) =
        connect(&options.pipe).map_err(|error| format!("could not connect: {error}"))?;
    let writer = Arc::new(Mutex::new(writer));
    let stopper = Arc::new(RwLock::new(Stopper::default()));
    let (to_calls, calls) = mpsc::channel::<FromReader>();
    thread::Builder::new()
        .name("luma-tcbridge-reader".into())
        .spawn({
            let writer = Arc::clone(&writer);
            let stopper = Arc::clone(&stopper);
            let to_calls = to_calls.clone();
            move || {
                // The main program going away is an ordinary end; anything else
                // is a bridge that failed, and it should not be reported as a
                // clean exit when the call thread has to be ended for it.
                let mut code = 0;
                if let Err(reason) = read_requests(reader, &writer, &stopper, &to_calls) {
                    eprintln!("luma-tcbridge: {reason}");
                    if !reason.starts_with("the main program closed") {
                        code = 1;
                    }
                }
                // A closed channel only means the call thread is already gone.
                drop(to_calls.send(FromReader::Closed));
                // The call thread may be inside the plugin and unable to see
                // that. Without the main program there is nothing left to do,
                // so after a moment the process is ended for it.
                thread::sleep(EXIT_GRACE);
                std::process::exit(code);
            }
        })
        .map_err(|error| format!("could not start the reader thread: {error}"))?;
    // The reader thread ends the process when it is done, so its handle is
    // not waited for here.
    serve(&calls, &writer, &stopper, &options.token)
}

fn connect(name: &str) -> io::Result<(PipeReader, PipeWriter)> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        // SAFETY: `wide` is zero-ended. The handle is opened for overlapped
        // I/O, as it has to be for the two threads to read and write at once.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
                None,
            )
        };
        match handle {
            Ok(handle) => {
                // SAFETY: `CreateFileW` returned a valid handle that nothing else owns.
                let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
                return pipe_end(handle);
            }
            // The pipe has one instance, and it may be between two connections.
            Err(error)
                if error.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(io::Error::from(error)),
        }
    }
}

/// The reader thread: reads requests until the pipe ends, answering itself the
/// two that must not wait behind a plugin call.
fn read_requests(
    mut reader: PipeReader,
    writer: &Mutex<PipeWriter>,
    stopper: &RwLock<Stopper>,
    to_calls: &Sender<FromReader>,
) -> Result<(), String> {
    loop {
        let frame = match read_frame(&mut reader) {
            Ok(Some(frame)) => frame,
            Ok(None) => return Err("the main program closed the pipe".into()),
            Err(error) => return Err(format!("the pipe broke: {error}")),
        };
        if frame.kind == FrameKind::Response && frame.id == HANDSHAKE_ID {
            if to_calls.send(FromReader::Welcome(frame)).is_err() {
                return Err("the call thread is gone".into());
            }
        } else if frame.kind == FrameKind::Request {
            one_request(frame, writer, stopper, to_calls)?;
        }
        // Anything else is not part of what the main program sends.
    }
}

fn one_request(
    frame: Frame,
    writer: &Mutex<PipeWriter>,
    stopper: &RwLock<Stopper>,
    to_calls: &Sender<FromReader>,
) -> Result<(), String> {
    let request: Request = match frame.body() {
        Ok(request) => request,
        Err(error) => {
            return reply(
                writer,
                frame.id,
                Answer::Err {
                    error: BridgeError::BadRequest(error.to_string()),
                },
            );
        }
    };
    match request {
        // Both are answered here so that they get through while the call
        // thread sits inside the plugin.
        Request::Ping => reply(
            writer,
            frame.id,
            Answer::Ok {
                value: Payload::Pong,
            },
        ),
        Request::ContentStop { file } => {
            // A poisoned lock only means the call thread is on its way out; the
            // function behind it is still valid, or still absent.
            let stopper = stopper.read().unwrap_or_else(PoisonError::into_inner);
            stopper.stop(&file);
            reply(writer, frame.id, done())
        }
        _ => {
            if to_calls.send(FromReader::Request(frame)).is_err() {
                return Err("the call thread is gone".into());
            }
            Ok(())
        }
    }
}

/// The call thread: proves who it is, then carries requests out one at a time
/// until it is unloaded or the pipe goes.
fn serve(
    calls: &Receiver<FromReader>,
    writer: &Arc<Mutex<PipeWriter>>,
    stopper: &RwLock<Stopper>,
    token: &str,
) -> Result<(), String> {
    let hello = Frame::from_json(
        FrameKind::Event,
        HANDSHAKE_ID,
        &Event::Hello {
            proto_version: PROTO_VERSION,
            token: token.to_owned(),
            pid: std::process::id(),
        },
    )
    .map_err(|error| format!("could not write the greeting: {error}"))?;
    write_frame_to(writer, &hello).map_err(|error| format!("the pipe broke: {error}"))?;
    match calls.recv_timeout(HANDSHAKE_TIMEOUT) {
        Ok(FromReader::Welcome(frame)) => match frame.body::<Answer>() {
            Ok(Answer::Ok {
                value: Payload::Welcome,
            }) => {}
            Ok(other) => return Err(format!("the main program refused the handshake: {other:?}")),
            Err(error) => return Err(format!("bad handshake answer: {error}")),
        },
        Ok(FromReader::Request(_)) => {
            return Err("the main program sent a request before the handshake".into());
        }
        Ok(FromReader::Closed) => return Ok(()),
        Err(RecvTimeoutError::Timeout) => {
            return Err("the main program did not answer the handshake".into());
        }
        Err(RecvTimeoutError::Disconnected) => {
            return Err("the pipe closed before the handshake".into());
        }
    }
    let mut plugin: Option<Plugin> = None;
    let mut viewer: Option<ViewerSession> = None;
    let mut fs: Option<FsPlugin> = None;
    loop {
        let frame = match calls.recv_timeout(HEARTBEAT_INTERVAL) {
            Ok(FromReader::Request(frame)) => frame,
            Ok(FromReader::Welcome(_)) => continue,
            Ok(FromReader::Closed) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                let heartbeat = Frame::from_json(FrameKind::Event, 0, &Event::Heartbeat)
                    .map_err(|error| format!("could not write a heartbeat: {error}"))?;
                write_frame_to(writer, &heartbeat)
                    .map_err(|error| format!("the pipe broke: {error}"))?;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return Err("the reader thread is gone".into()),
        };
        match frame.body::<Request>() {
            Err(error) => reply(
                writer,
                frame.id,
                Answer::Err {
                    error: BridgeError::BadRequest(error.to_string()),
                },
            )
            .map_err(|error| format!("the pipe broke: {error}"))?,
            Ok(Request::Unload) => {
                // Take the stop function away first: the reader thread must not
                // be inside it when the DLL goes.
                *stopper.write().unwrap_or_else(PoisonError::into_inner) = Stopper::default();
                // A viewer's window and plugin come down before the bridge
                // answers, so the main program's unload really ended them.
                drop(viewer.take());
                // A file system plugin goes the same way: the module is let go
                // before the bridge answers its unload.
                drop(fs.take());
                if let Some(unloading) = plugin.take() {
                    unloading.unload();
                }
                reply(writer, frame.id, done())
                    .map_err(|error| format!("the pipe broke: {error}"))?;
                return Ok(());
            }
            Ok(request) => {
                let answer = carry_out(request, &mut plugin, &mut viewer, &mut fs, stopper, writer);
                reply(writer, frame.id, answer)
                    .map_err(|error| format!("the pipe broke: {error}"))?;
            }
        }
    }
}

/// Carries one request out and says what it came to.
fn carry_out(
    request: Request,
    plugin: &mut Option<Plugin>,
    viewer: &mut Option<ViewerSession>,
    fs: &mut Option<FsPlugin>,
    stopper: &RwLock<Stopper>,
    writer: &Arc<Mutex<PipeWriter>>,
) -> Answer {
    let payload = match request {
        Request::LoadViewer { dll, ini_name } => {
            if viewer.is_some() {
                return Answer::Err {
                    error: BridgeError::BadRequest(
                        "a viewer plugin is already loaded in this bridge".into(),
                    ),
                };
            }
            match ViewerSession::start(&dll, &ini_name, Arc::clone(writer)) {
                Ok((session, ready)) => {
                    *viewer = Some(session);
                    Payload::Loaded {
                        detect: ready.detect,
                        preview_bitmap: ready.preview_bitmap,
                    }
                }
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ViewerOpen {
            file,
            owner,
            show_flags,
            frame,
            icon,
            plugins,
            labels,
        } => {
            let opened = viewer
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|session| {
                    session.open(crate::viewer::OpenRequest {
                        file,
                        owner,
                        show_flags,
                        frame,
                        icon,
                        plugins,
                        labels,
                        placement: crate::viewer::Placement::Lister,
                    })
                });
            match opened {
                Ok(opened) => Payload::ViewerOpened {
                    window: opened.window,
                    title: opened.title,
                },
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ViewerPopup {
            file,
            owner,
            show_flags,
            x,
            y,
            width,
            height,
        } => {
            let opened = viewer
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|session| {
                    session.open(crate::viewer::OpenRequest {
                        file,
                        owner,
                        show_flags,
                        frame: None,
                        icon: None,
                        plugins: Vec::new(),
                        labels: None,
                        placement: crate::viewer::Placement::Popup {
                            x,
                            y,
                            width,
                            height,
                        },
                    })
                });
            match opened {
                Ok(opened) => Payload::ViewerOpened {
                    window: opened.window,
                    title: opened.title,
                },
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ViewerClose => {
            let closed = viewer
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|session| session.close());
            match closed {
                Ok(()) => Payload::Done,
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ViewerThumbnail {
            file,
            width,
            height,
        } => {
            let made = viewer
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|session| session.thumbnail(file, width, height));
            match made {
                Ok(Some(shot)) => Payload::Thumbnail {
                    width: shot.width,
                    height: shot.height,
                    bgra: base64::engine::general_purpose::STANDARD.encode(&shot.bgra),
                },
                Ok(None) => {
                    return Answer::Err {
                        error: BridgeError::NoThumbnail,
                    };
                }
                Err(error) => return Answer::Err { error },
            }
        }
        Request::LoadFs { dll, ini_name } => {
            if fs.is_some() {
                return Answer::Err {
                    error: BridgeError::BadRequest(
                        "a file system plugin is already loaded in this bridge".into(),
                    ),
                };
            }
            match FsPlugin::load(&dll, &ini_name) {
                Ok(loaded) => {
                    crate::fs::set_progress_sink(Some(Arc::clone(writer)));
                    let root_name = loaded.root_name().to_owned();
                    let background_flags = loaded.background_flags();
                    *fs = Some(loaded);
                    Payload::FsLoaded {
                        root_name,
                        background_flags,
                    }
                }
                Err(error) => return Answer::Err { error },
            }
        }
        Request::FsList { path } => {
            let listed = fs
                .as_ref()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|loaded| loaded.list(&path));
            match listed {
                Ok(entries) => Payload::FsEntries(entries),
                Err(error) => return Answer::Err { error },
            }
        }
        Request::FsGetFile {
            remote,
            local,
            flags,
        } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.get_file(&remote, &local, flags))
        {
            Ok(code) => Payload::FsTransfer { code },
            Err(error) => return Answer::Err { error },
        },
        Request::FsPutFile {
            local,
            remote,
            flags,
        } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.put_file(&local, &remote, flags))
        {
            Ok(code) => Payload::FsTransfer { code },
            Err(error) => return Answer::Err { error },
        },
        Request::FsRenMov {
            old,
            new,
            move_it,
            overwrite,
        } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.ren_mov(&old, &new, move_it, overwrite))
        {
            Ok(code) => Payload::FsTransfer { code },
            Err(error) => return Answer::Err { error },
        },
        Request::FsDeleteFile { path } => {
            match fs
                .as_ref()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|loaded| loaded.delete_file(&path))
            {
                Ok(ok) => Payload::FsOk { ok },
                Err(error) => return Answer::Err { error },
            }
        }
        Request::FsRemoveDir { path } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.remove_dir(&path))
        {
            Ok(ok) => Payload::FsOk { ok },
            Err(error) => return Answer::Err { error },
        },
        Request::FsMkDir { path } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.mkdir(&path))
        {
            Ok(ok) => Payload::FsOk { ok },
            Err(error) => return Answer::Err { error },
        },
        Request::FsExecute { path, verb } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.execute(&path, &verb))
        {
            Ok(result) => Payload::FsExecute { result },
            Err(error) => return Answer::Err { error },
        },
        Request::FsPreviewBitmap {
            path,
            width,
            height,
        } => {
            let made = fs
                .as_ref()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|loaded| loaded.preview_bitmap(&path, width, height));
            match made {
                Ok(Some((width, height, bgra))) => Payload::Thumbnail {
                    width,
                    height,
                    bgra: base64::engine::general_purpose::STANDARD.encode(&bgra),
                },
                Ok(None) => {
                    return Answer::Err {
                        error: BridgeError::NoThumbnail,
                    };
                }
                Err(error) => return Answer::Err { error },
            }
        }
        Request::FsExtractIcon { path, small } => {
            let made = fs
                .as_ref()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|loaded| loaded.extract_icon(&path, small));
            match made {
                Ok(Some((width, height, bgra))) => Payload::Thumbnail {
                    width,
                    height,
                    bgra: base64::engine::general_purpose::STANDARD.encode(&bgra),
                },
                Ok(None) => {
                    return Answer::Err {
                        error: BridgeError::NoThumbnail,
                    };
                }
                Err(error) => return Answer::Err { error },
            }
        }
        Request::FsContentFields => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.content_fields())
        {
            Ok(fields) => Payload::FsFields(fields),
            Err(error) => return Answer::Err { error },
        },
        Request::FsContentValue { path, field, unit } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.content_value(&path, field, unit))
        {
            Ok(value) => Payload::FsValue(value),
            Err(error) => return Answer::Err { error },
        },
        Request::FsStatus {
            path,
            start,
            operation,
        } => {
            if let Some(loaded) = fs.as_ref() {
                loaded.status(&path, start, operation);
            }
            Payload::FsOk { ok: true }
        }
        Request::FsDisconnect { root } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.disconnect(&root))
        {
            Ok(ok) => Payload::FsOk { ok },
            Err(error) => return Answer::Err { error },
        },
        Request::FsSetAttr { path, attributes } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.set_attr(&path, attributes))
        {
            Ok(ok) => Payload::FsOk { ok },
            Err(error) => return Answer::Err { error },
        },
        Request::FsSetTime {
            path,
            creation,
            access,
            write,
        } => match fs
            .as_ref()
            .ok_or(BridgeError::NotLoaded)
            .and_then(|loaded| loaded.set_time(&path, creation, access, write))
        {
            Ok(ok) => Payload::FsOk { ok },
            Err(error) => return Answer::Err { error },
        },
        Request::LoadContent { dll, ini_name } => match Plugin::load(&dll, &ini_name) {
            Ok(loaded) => {
                let detect = loaded.detect_string().map(str::to_owned);
                *stopper.write().unwrap_or_else(PoisonError::into_inner) = loaded.stopper();
                // Kept from here on: the plugin stays loaded until it is
                // unloaded, and dropping it would let the DLL go at once.
                *plugin = Some(loaded);
                Payload::Loaded {
                    detect,
                    preview_bitmap: false,
                }
            }
            Err(error) => return Answer::Err { error },
        },
        Request::ContentFields => {
            match plugin
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(Plugin::fields)
            {
                Ok(fields) => Payload::Fields(fields),
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ContentValue {
            file,
            field,
            unit,
            allow_slow,
        } => {
            let value = plugin
                .as_mut()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|plugin| plugin.value(&file, field, unit, allow_slow));
            match value {
                Ok(value) => Payload::Value(value),
                Err(error) => return Answer::Err { error },
            }
        }
        Request::ContentState { state, path } => {
            let sent = plugin
                .as_ref()
                .ok_or(BridgeError::NotLoaded)
                .and_then(|plugin| plugin.send_state(state, &path));
            match sent {
                Ok(()) => Payload::Done,
                Err(error) => return Answer::Err { error },
            }
        }
        // The reader thread answers these itself; one that still lands here
        // has nothing left to do.
        Request::Ping | Request::ContentStop { .. } | Request::Unload => Payload::Done,
    };
    Answer::Ok { value: payload }
}

fn done() -> Answer {
    Answer::Ok {
        value: Payload::Done,
    }
}

fn reply(writer: &Mutex<PipeWriter>, id: u64, answer: Answer) -> Result<(), String> {
    let frame = Frame::from_json(FrameKind::Response, id, &answer)
        .map_err(|error| format!("could not write an answer: {error}"))?;
    write_frame_to(writer, &frame).map_err(|error| format!("the pipe broke: {error}"))
}

fn write_frame_to(writer: &Mutex<PipeWriter>, frame: &Frame) -> io::Result<()> {
    let mut writer = writer
        .lock()
        .map_err(|_| io::Error::other("the pipe writer is poisoned"))?;
    write_frame(&mut *writer, frame)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parse(parts: &[&str]) -> Result<Options, String> {
        Options::parse(parts.iter().map(OsString::from))
    }

    #[test]
    fn the_two_arguments_are_read_in_either_spelling() {
        let options = parse(&["--pipe", r"\\.\pipe\a", "--token=tok"]).unwrap();
        assert_eq!(options.pipe, r"\\.\pipe\a");
        assert_eq!(options.token, "tok");

        let options = parse(&["--pipe=a=b", "--token", "t"]).unwrap();
        assert_eq!(options.pipe, "a=b");
        assert_eq!(options.token, "t");
    }

    #[test]
    fn missing_and_unknown_arguments_are_refused() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--pipe", "a"]).is_err());
        assert!(parse(&["--token", "t"]).is_err());
        assert!(parse(&["--pipe"]).is_err());
        assert!(parse(&["--pipe", "a", "--token", "t", "--extra", "x"]).is_err());
    }
}
