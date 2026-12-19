//! The Win32 calls the Total Commander backend needs.
//!
//! The rest of the main program does without `unsafe` altogether; these few
//! calls are the exception, because nothing safe wraps them: a job object
//! that takes the bridge processes down with the main program, a pipe only
//! this user may open, and finding out which process connected to it. Each
//! says why it is sound.
//!
//! The carrying of frames over the pipe is not here: it is
//! [`nohrs_tcbridge_proto::pipe`], which the bridge uses as well.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::core::{HRESULT, HSTRING, PCWSTR};

use super::engine::locked;

/// Where the logs of this module go.
const TARGET: &str = "lumafiles::plugin";

/// Room either way in the pipe. Values are small; the size was chosen to keep
/// a whole answer in one write.
const PIPE_BUFFER: u32 = 64 * 1024;

/// How often the wait for the bridge to connect looks at whether it is still
/// there.
const WATCHING: Duration = Duration::from_millis(20);

/// Every bridge process belongs to this job, which ends them all when the
/// main program ends.
///
/// The handle is kept as a plain number: a `HANDLE` is a pointer, and this
/// has to sit in a static.
pub(super) struct Job(isize);

static JOB: OnceLock<io::Result<Job>> = OnceLock::new();

/// The job every bridge process is put in, made on first use. It is never
/// closed, which is the point: closing it would end the processes in it, and
/// it closes when the main program does.
pub(super) fn job() -> Result<&'static Job, &'static io::Error> {
    JOB.get_or_init(create_job).as_ref()
}

fn create_job() -> io::Result<Job> {
    // SAFETY: an unnamed job with default security, which only this process
    // can find. On `Ok` the handle is valid and ours to keep.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(io::Error::from)?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `limits` is the structure the class asks for, and its size
    // travels with it.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(io::Error::from)?;
    Ok(Job(job.0 as isize))
}

impl Job {
    /// Puts `child` in the job, so that it ends with the main program and
    /// cannot outlive it.
    pub(super) fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are valid while the borrow and the static
        // last, and this only changes which job the process belongs to.
        unsafe {
            AssignProcessToJobObject(HANDLE(self.0 as *mut c_void), HANDLE(child.as_raw_handle()))
        }
        .map_err(io::Error::from)
    }
}

/// The server end of a pipe called `name` that only this user, the system and
/// administrators can open (§5.2), opened for overlapped I/O as every pipe
/// handle between the main program and a bridge has to be.
pub(super) fn create_pipe_server(name: &str) -> io::Result<OwnedHandle> {
    let sid = current_user_sid()?;
    // "P" for protected, so nothing is inherited; then who may do what.
    let sddl = HSTRING::from(format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})"));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: reads `sddl`, which is a string in the format the call parses;
    // on `Ok` it has allocated `descriptor`, which is freed below either way.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &sddl,
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(io::Error::from)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    let wide = HSTRING::from(name);
    // SAFETY: `wide` is zero-ended and the attributes refer to a descriptor
    // that is alive for the call. One instance, and only this call may make
    // it: FIRST_PIPE_INSTANCE has creation fail if the name is already taken.
    let pipe = unsafe {
        CreateNamedPipeW(
            &wide,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            Some(&attributes),
        )
    };
    let made = !pipe.is_invalid();
    // SAFETY: `descriptor` was allocated by the call above, which documented
    // that it is to be released with `LocalFree`; the pipe has its own copy.
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    if !made {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `CreateNamedPipeW` returned a valid handle that nothing else
    // owns; closing it closes the pipe instance.
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe.0) })
}

/// The security identifier of the user the main program runs as, in text
/// form, such as `S-1-5-21-…-1001`.
fn current_user_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: the current process's pseudo-handle is valid, and `token` receives a handle on `Ok`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(io::Error::from)?;
    let mut size = 0u32;
    // The first call only says how much room the answer needs, and always
    // fails, with "the data area is too small": that is how it is meant to be
    // used, so its answer is not one to act on.
    // SAFETY: no buffer is given, so nothing is written; `size` is told.
    drop(unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut size) });
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` has the `size` bytes announced by the call before.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )
    }
    .map(|()| buffer);
    // SAFETY: `token` was obtained above and is closed here, once.
    if let Err(error) = unsafe { CloseHandle(token) } {
        tracing::debug!(target: TARGET, "closing the token: {error}");
    }
    let buffer = read?;
    if buffer.len() < size_of::<TOKEN_USER>() {
        return Err(io::Error::other("short token information"));
    }
    // SAFETY: `buffer` is at least as long as a `TOKEN_USER`, which the
    // call wrote into it; `read_unaligned` asks nothing of its address.
    let user = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut text = windows::core::PWSTR::null();
    // SAFETY: the SID comes from the token information just read, and `text`
    // receives a string the call allocates, freed below.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) }.map_err(io::Error::from)?;
    // SAFETY: `text` is either null or a zero-ended string the call wrote.
    let sid = unsafe { text.to_string() }.map_err(|error| io::Error::other(error.to_string()));
    // SAFETY: as documented for the string the call above allocates.
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    sid
}

/// Which process is on the other end of the pipe.
fn client_pid(pipe: &OwnedHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: `pipe` is a valid, connected server handle and `pid` is writable.
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }
        .map_err(io::Error::from)?;
    Ok(pid)
}

/// Why the bridge never got as far as being connected.
#[derive(Debug)]
pub(super) enum Unconnected {
    /// It did not connect within the time given.
    TimedOut,
    /// Its process ended first: the status says how.
    Left(ExitStatus),
    /// The pipe itself could not be dealt with.
    Io(io::Error),
}

/// Waits up to `timeout` for the bridge to connect to the pipe.
pub(super) fn accept(
    pipe: &OwnedHandle,
    child: Arc<Mutex<Child>>,
    timeout: Duration,
) -> Result<(), Unconnected> {
    // The pipe handle is overlapped, so the connection is an operation that
    // has to be waited on like any other — which is also what lets this give
    // up, or notice that there is nothing left to wait for.
    // SAFETY: an unnamed manual-reset event, not signaled to begin with; on
    // `Ok` the handle is valid and owned here.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(io::Error::from)
        .map_err(Unconnected::Io)?;
    // SAFETY: the handle is valid, and nothing else owns it.
    let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    let mut operation = OVERLAPPED {
        hEvent: HANDLE(event.as_raw_handle()),
        ..OVERLAPPED::default()
    };
    // SAFETY: `pipe` is a valid server handle, and the operation structure
    // and its event live until the connection is over, one way or another.
    let started = unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), Some(&mut operation)) };
    let pending = match &started {
        Ok(()) => false,
        // A bridge that connected before this asked.
        Err(error) if error.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => false,
        Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
        Err(error) => return Err(Unconnected::Io(io::Error::from(error.clone()))),
    };
    let deadline = Instant::now() + timeout;
    if pending {
        loop {
            let watched = u32::try_from(WATCHING.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: waits on the connection's own event, briefly.
            let waited = unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), watched) };
            if waited == WAIT_OBJECT_0 {
                break;
            }
            // A process whose status cannot be read is as good as gone.
            let gone = locked(&child).try_wait().unwrap_or_default();
            if gone.is_none() && Instant::now() < deadline {
                continue;
            }
            // SAFETY: cancels the pending connection. Failing here means it
            // completed in the meantime, which the next call reports.
            drop(unsafe { CancelIoEx(HANDLE(pipe.as_raw_handle()), Some(&operation)) });
            let mut moved = 0u32;
            // SAFETY: waits until the operation is over, so that nothing
            // refers to the operation structure or its event afterwards.
            let finished = unsafe {
                GetOverlappedResult(HANDLE(pipe.as_raw_handle()), &operation, &mut moved, true)
            };
            if finished.is_ok() {
                break;
            }
            return Err(match gone {
                Some(status) => Unconnected::Left(status),
                None => Unconnected::TimedOut,
            });
        }
    }
    let client = client_pid(pipe).map_err(Unconnected::Io)?;
    if client == locked(&child).id() {
        return Ok(());
    }
    match locked(&child).try_wait() {
        Ok(Some(status)) => Err(Unconnected::Left(status)),
        _ => Err(Unconnected::TimedOut),
    }
}
