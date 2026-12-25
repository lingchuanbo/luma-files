//! The Windows side of the Total Commander backend: starting the bridge
//! process, talking to it over its pipe, and keeping count of its crashes.
//!
//! Two threads belong to each bridge. The caller's own thread writes a request
//! and waits for its answer. A reader thread reads whatever the bridge sends
//! and hands each answer to the call waiting for it; when nothing has come
//! from the bridge for longer than it is allowed to stay silent, it ends the
//! bridge (§5.4); and when the pipe ends, it fails every waiting call and
//! books the crash.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use nohrs_tcbridge_proto::pipe::{PipeReader, PipeWriter, pipe_end};
use nohrs_tcbridge_proto::{
    Answer, Event, Frame, FrameKind, FrameReader, FsContentValue, FsExecuteResult, FsField,
    HANDSHAKE_ID, Payload, Request, read_frame, write_frame,
};
use std::os::windows::process::CommandExt;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use super::logic::{
    CrashLog, DISABLED, RETIRING, admit_hello, bridge_executable, field_def, field_result,
    new_token, path_text, pipe_name_for, refused,
};
use super::win;
use super::{CRASH_LIMIT, FsProgressEvent, Kind, TcOptions, ViewerEvent, ViewerWindowSetup};
use crate::content::{ContentState, FieldDef, FieldResult, SortOrder};
use crate::{PluginError, PluginState};

/// Where the logs of this module go.
const TARGET: &str = "lumafiles::plugin";

/// How long the reader thread reads before it looks at the clock. A bridge
/// that has gone silent is noticed that much later than it might have been.
const TICK: Duration = Duration::from_secs(1);

/// A lock another thread panicked while holding is still a lock: what it
/// guards may be half-updated, but the program has worse problems then, and
/// a second panic over it would only hide the first.
pub(super) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn io_error(error: io::Error) -> PluginError {
    PluginError::Io(error.to_string())
}

/// The path handed to a viewer plugin's `ListLoadW`. Total Commander hands a
/// folder to a viewer with the trailing separator still on it, and at least
/// one real plugin (DirSizeCalcCharts) checks for it: without it `ListLoadW`
/// refuses the folder. A file never ends that way, so only folders are touched.
fn viewer_request_path(file: &Path) -> Result<String, PluginError> {
    let mut file = path_text(file)?;
    if !(file.ends_with('\\') || file.ends_with('/')) && std::path::Path::new(&file).is_dir() {
        file.push('\\');
    }
    Ok(file)
}

/// One plugin's bridge, over as many restarts as it takes.
pub(super) struct Inner {
    dll: PathBuf,
    options: TcOptions,
    /// What the plugin is to this side: a content plugin or a viewer.
    kind: Kind,
    life: Arc<Mutex<Life>>,
    /// Where viewer-window events go once a viewer listener subscribed (one
    /// listener; the next subscription replaces it).
    events: Arc<Mutex<Option<Sender<ViewerEvent>>>>,
    /// Where file system transfer-progress events go once a listener
    /// subscribed (one listener; the next subscription replaces it).
    fs_progress: Arc<Mutex<Option<Sender<FsProgressEvent>>>>,
}

/// What is true of the plugin right now.
#[derive(Default)]
struct Life {
    /// The bridge that was started last, running or just ended.
    running: Option<Arc<Running>>,
    crashes: CrashLog,
    disabled: bool,
    /// What the plugin answered `ContentGetDetectString`, once it is loaded.
    detect: Option<String>,
    /// Viewer only: whether the plugin exports `ListGetPreviewBitmapW`.
    preview_bitmap: bool,
    /// File system only: the root name the plugin suggested
    /// (`FsGetDefRootName`), or its DLL's stem.
    fs_root: Option<String>,
    /// File system only: the `FsGetBackgroundFlags` bits (`BG_*`).
    fs_background_flags: u32,
    /// The plugin's fields, asked for once per bridge.
    fields: Option<Arc<[FieldDef]>>,
    last_exit: Option<ExitStatus>,
}

/// One bridge process and the pipe to it.
struct Running {
    child: Arc<Mutex<Child>>,
    writer: Mutex<PipeWriter>,
    /// The calls waiting for an answer, by request id.
    pending: Arc<Mutex<HashMap<u64, Pending>>>,
    live: Arc<Live>,
    next_id: AtomicU64,
    /// The viewer event listener the bridge's events are handed to, shared
    /// with the [`Inner`] that started it.
    events: Arc<Mutex<Option<Sender<ViewerEvent>>>>,
    /// The file system progress listener, shared like `events`.
    fs_progress: Arc<Mutex<Option<Sender<FsProgressEvent>>>>,
}

struct Pending {
    answer: Sender<io::Result<Answer>>,
    /// Whether an answer comes from the thread that runs plugin calls; only
    /// those prove that thread is not stuck.
    from_call_thread: bool,
}

/// What the caller's thread and the reader thread share about whether the
/// bridge is still there.
struct Live {
    alive: AtomicBool,
    /// Set once the end of the bridge has been booked, or deliberately not.
    retired: AtomicBool,
    /// Set by whoever books the crash, so one end is counted once even when
    /// both the reader thread and the starting call see it.
    booked: AtomicBool,
    /// Set before the bridge is made to end on purpose, so that it is not
    /// booked as a crash.
    stopping: AtomicBool,
    /// Set before the bridge is made to end on purpose and booked all the
    /// same, so that its end is not announced as news.
    forced: AtomicBool,
    /// When the thread that runs plugin calls last showed signs of life.
    last_seen: Mutex<Instant>,
}

impl Live {
    fn new() -> Self {
        Self {
            alive: AtomicBool::new(true),
            retired: AtomicBool::new(false),
            booked: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            forced: AtomicBool::new(false),
            last_seen: Mutex::new(Instant::now()),
        }
    }

    /// The thread that runs plugin calls has shown signs of life.
    fn touch(&self) {
        *locked(&self.last_seen) = Instant::now();
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Inner {
    pub(super) fn new(dll: PathBuf, options: TcOptions, kind: Kind) -> Self {
        Self {
            dll,
            options,
            kind,
            life: Arc::new(Mutex::new(Life::default())),
            events: Arc::new(Mutex::new(None)),
            fs_progress: Arc::new(Mutex::new(None)),
        }
    }

    pub(super) fn dll(&self) -> &Path {
        &self.dll
    }

    pub(super) fn plugin_state(&self) -> PluginState {
        // A bridge that just ended may not be booked yet; the answer should
        // be about what came of it, so that is waited for.
        let unbooked = locked(&self.life)
            .running
            .as_ref()
            .filter(|running| !running.live.is_alive())
            .filter(|running| !running.live.retired.load(Ordering::SeqCst))
            .cloned();
        if let Some(unbooked) = unbooked {
            wait_for_retired(&unbooked.live);
        }
        let life = locked(&self.life);
        if life
            .running
            .as_ref()
            .is_some_and(|running| running.live.is_alive())
        {
            return PluginState::Ready;
        }
        if life.disabled {
            return PluginState::Disabled;
        }
        if life.crashes.is_empty() {
            return PluginState::Starting;
        }
        PluginState::Crashed {
            count: u32::try_from(life.crashes.count()).unwrap_or(u32::MAX),
            last: life.crashes.last(),
        }
    }

    pub(super) fn exit_status(&self) -> Option<ExitStatus> {
        locked(&self.life).last_exit
    }

    pub(super) fn re_enable(&self) {
        let mut life = locked(&self.life);
        life.crashes.clear();
        life.disabled = false;
    }

    pub(super) fn pid(&self) -> Option<u32> {
        self.running().map(|running| running.pid())
    }

    pub(super) fn ping(&self) -> Result<Duration, PluginError> {
        let started = Instant::now();
        let running = self.ensure_running()?;
        match running.call(&Request::Ping, "Ping", self.options.timeouts.call, false)? {
            Payload::Pong => Ok(started.elapsed()),
            _ => Err(PluginError::Other(
                "the bridge answered a ping with something else".into(),
            )),
        }
    }

    pub(super) fn shutdown(&self) -> Option<ExitStatus> {
        let running = locked(&self.life).running.take()?;
        if !running.live.is_alive() {
            return locked(&self.life).last_exit;
        }
        running.live.stopping.store(true, Ordering::SeqCst);
        if let Err(error) = running.call(
            &Request::Unload,
            "ContentPluginUnloading",
            self.options.timeouts.unload,
            true,
        ) {
            tracing::debug!(target: TARGET, "unload: {error}");
        }
        running
            .wait_for_exit(self.options.timeouts.unload)
            .inspect(|status| {
                let mut life = locked(&self.life);
                life.detect = None;
                life.fields = None;
                life.last_exit = Some(*status);
            })
    }

    /// Ends the bridge the way a crash does — without asking it to unload,
    /// without warning — and returns how it ended, once that has been booked.
    ///
    /// It is the reader thread that notices the end and books it; that is
    /// waited for, so that whatever is asked of the plugin next is answered
    /// about what came of it.
    pub(super) fn kill_bridge(&self) -> Option<ExitStatus> {
        let running = self.running()?;
        running.live.forced.store(true, Ordering::SeqCst);
        let mut child = locked(&running.child);
        if let Err(error) = child.kill() {
            // One that ended by itself a moment earlier is as good as ended.
            tracing::debug!(target: TARGET, "ending the bridge: {error}");
        }
        drop(child);
        wait_for_retired(&running.live);
        locked(&self.life).last_exit
    }

    pub(super) fn detect_string(&self) -> Option<String> {
        if let Some(detect) = locked(&self.life).detect.clone() {
            return Some(detect);
        }
        // Loading is what asks the plugin; the error has nowhere to go here,
        // but it is worth a line in the log rather than vanishing.
        if let Err(error) = self.ensure_running() {
            tracing::debug!(target: TARGET, "asking the plugin for its detect string: {error}");
            return None;
        }
        locked(&self.life).detect.clone()
    }

    pub(super) fn fields(&self) -> Result<Arc<[FieldDef]>, PluginError> {
        if let Some(fields) = locked(&self.life).fields.clone() {
            return Ok(fields);
        }
        let running = self.ensure_running()?;
        match running.call(
            &Request::ContentFields,
            "ContentGetSupportedField",
            self.options.timeouts.call,
            true,
        )? {
            Payload::Fields(fields) => {
                let fields: Arc<[FieldDef]> = fields.iter().map(field_def).collect();
                let mut life = locked(&self.life);
                // Only while this bridge is still the current one: whatever
                // came after it asks the plugin again.
                if life
                    .running
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &running))
                {
                    life.fields = Some(Arc::clone(&fields));
                }
                Ok(fields)
            }
            _ => Err(PluginError::Other(
                "the bridge answered a request for fields with something else".into(),
            )),
        }
    }

    pub(super) fn value(
        &self,
        file: &Path,
        field: u16,
        unit: u16,
        allow_slow: bool,
    ) -> FieldResult {
        let Ok(file) = path_text(file) else {
            return FieldResult::Err(PluginError::Other(format!(
                "{} cannot be sent to the plugin",
                file.display()
            )));
        };
        let request = Request::ContentValue {
            file,
            field: i32::from(field),
            unit: i32::from(unit),
            allow_slow,
        };
        let timeout = if allow_slow {
            self.options.timeouts.slow_value
        } else {
            self.options.timeouts.fast_value
        };
        let running = match self.ensure_running() {
            Ok(running) => running,
            Err(error) => return FieldResult::Err(error),
        };
        let answer = running.call(&request, "ContentGetValue", timeout, true);
        match answer {
            Ok(Payload::Value(value)) => field_result(value),
            Ok(_) => FieldResult::Err(PluginError::Other(
                "the bridge answered a value call with something else".into(),
            )),
            // A quick call that took too long is what the plugin asked to be
            // asked again with time (§5.4). A timeout while starting or
            // handshaking is a failure to start, not a slow field.
            Err(PluginError::Timeout { call, .. }) if !allow_slow && call == "ContentGetValue" => {
                FieldResult::Delayed
            }
            Err(error) => FieldResult::Err(error),
        }
    }

    /// Opens a viewer window for `file`: the bridge makes the top-level window
    /// and has the plugin draw in it (`ListLoadW`). Answers the window's
    /// handle and the title it was given; `owner` is the window that owns it,
    /// when there is one.
    pub(super) fn open_viewer_window(
        &self,
        file: &Path,
        owner: Option<u64>,
        show_flags: i32,
        setup: ViewerWindowSetup,
    ) -> Result<(u64, String), PluginError> {
        let file = viewer_request_path(file)?;
        let running = self.ensure_running()?;
        let answer = running.call(
            &Request::ViewerOpen {
                file,
                owner,
                show_flags,
                frame: setup.frame,
                icon: match setup.icon.as_deref() {
                    Some(path) => Some(path_text(path)?),
                    None => None,
                },
                plugins: setup.plugins,
                labels: setup.labels.map(Box::new),
            },
            "ListLoadW",
            self.options.timeouts.slow_value,
            true,
        );
        match answer {
            Ok(Payload::ViewerOpened { window, title }) => Ok((window, title)),
            Ok(_) => Err(PluginError::Other(
                "the bridge answered a window request with something else".into(),
            )),
            // A plugin stuck in `ListLoadW` holds the bridge's viewer thread,
            // not this program: the UI thread never waits on it. When the
            // watchdog gives up, only the bridge is ended, so the next
            // attempt (another plugin, the built-in preview) starts clean.
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the viewer plugin did not open its window in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Opens a borderless viewer popup for `file` at `rect` (screen pixels):
    /// the bridge makes the popup and has the plugin draw in it (`ListLoadW`).
    /// Answers the popup's handle and the title it was given; `owner` is the
    /// window that owns it (the host's preview panel sits under it).
    pub(super) fn open_viewer_popup(
        &self,
        file: &Path,
        owner: Option<u64>,
        show_flags: i32,
        rect: super::ViewerPopupRect,
    ) -> Result<(u64, String), PluginError> {
        let file = viewer_request_path(file)?;
        let running = self.ensure_running()?;
        let answer = running.call(
            &Request::ViewerPopup {
                file,
                owner,
                show_flags,
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            },
            "ListLoadW",
            self.options.timeouts.slow_value,
            true,
        );
        match answer {
            Ok(Payload::ViewerOpened { window, title }) => Ok((window, title)),
            Ok(_) => Err(PluginError::Other(
                "the bridge answered a window request with something else".into(),
            )),
            // A plugin stuck in `ListLoadW` holds the bridge's viewer thread,
            // not this program: the UI thread never waits on it. When the
            // watchdog gives up, only the bridge is ended, so the next
            // attempt (another plugin, the built-in preview) starts clean.
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the viewer plugin did not open its preview in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// One file system call on the call thread: starts the bridge if needed,
    /// waits up to the slow timeout and ends only the bridge when the plugin
    /// hangs. Every file system request below goes through here.
    fn fs_call(&self, request: Request, call: &'static str) -> Result<Payload, PluginError> {
        let running = self.ensure_running()?;
        match running.call(&request, call, self.options.timeouts.slow_value, true) {
            Ok(payload) => Ok(payload),
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the file system plugin did not answer {call} in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// `FsGetBackgroundFlags`: 0 when the plugin has no such export.
    pub(super) fn fs_background_flags(&self) -> Result<u32, PluginError> {
        self.ensure_running()?;
        Ok(locked(&self.life).fs_background_flags)
    }

    /// `FsGetFileW`: the plugin's raw `FS_FILE_*` result code.
    pub(super) fn fs_get_file(
        &self,
        remote: &str,
        local: &Path,
        flags: i32,
    ) -> Result<i32, PluginError> {
        let local = path_text(local)?;
        match self.fs_call(
            Request::FsGetFile {
                remote: remote.to_owned(),
                local,
                flags,
            },
            "FsGetFileW",
        )? {
            Payload::FsTransfer { code } => Ok(code),
            _ => Err(PluginError::Other(
                "the bridge answered a download with something else".into(),
            )),
        }
    }

    /// `FsPutFileW`: the plugin's raw `FS_FILE_*` result code.
    pub(super) fn fs_put_file(
        &self,
        local: &Path,
        remote: &str,
        flags: i32,
    ) -> Result<i32, PluginError> {
        let local = path_text(local)?;
        match self.fs_call(
            Request::FsPutFile {
                local,
                remote: remote.to_owned(),
                flags,
            },
            "FsPutFileW",
        )? {
            Payload::FsTransfer { code } => Ok(code),
            _ => Err(PluginError::Other(
                "the bridge answered an upload with something else".into(),
            )),
        }
    }

    /// `FsRenMovFileW`: the plugin's raw `FS_FILE_*` result code.
    pub(super) fn fs_ren_mov(
        &self,
        old: &str,
        new: &str,
        move_it: bool,
        overwrite: bool,
    ) -> Result<i32, PluginError> {
        match self.fs_call(
            Request::FsRenMov {
                old: old.to_owned(),
                new: new.to_owned(),
                move_it,
                overwrite,
            },
            "FsRenMovFileW",
        )? {
            Payload::FsTransfer { code } => Ok(code),
            _ => Err(PluginError::Other(
                "the bridge answered a rename with something else".into(),
            )),
        }
    }

    /// The boolean file system calls below answer `FsOk { ok }`; a false is
    /// handed back to the caller rather than turned into a generic error, so
    /// it can say which operation failed.
    fn fs_bool(&self, request: Request, call: &'static str) -> Result<bool, PluginError> {
        match self.fs_call(request, call)? {
            Payload::FsOk { ok } => Ok(ok),
            _ => Err(PluginError::Other(format!(
                "the bridge answered {call} with something else"
            ))),
        }
    }

    /// `FsMkDirW`.
    pub(super) fn fs_mkdir(&self, path: &str) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsMkDir {
                path: path.to_owned(),
            },
            "FsMkDirW",
        )
    }

    /// `FsDeleteFileW`.
    pub(super) fn fs_delete_file(&self, path: &str) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsDeleteFile {
                path: path.to_owned(),
            },
            "FsDeleteFileW",
        )
    }

    /// `FsRemoveDirW`.
    pub(super) fn fs_remove_dir(&self, path: &str) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsRemoveDir {
                path: path.to_owned(),
            },
            "FsRemoveDirW",
        )
    }

    /// `FsExecuteFileW`.
    pub(super) fn fs_execute(
        &self,
        path: &str,
        verb: &str,
    ) -> Result<FsExecuteResult, PluginError> {
        match self.fs_call(
            Request::FsExecute {
                path: path.to_owned(),
                verb: verb.to_owned(),
            },
            "FsExecuteFileW",
        )? {
            Payload::FsExecute { result } => Ok(result),
            _ => Err(PluginError::Other(
                "the bridge answered execute with something else".into(),
            )),
        }
    }

    /// `FsGetPreviewBitmapW`: `Ok(None)` when the plugin has no picture for
    /// this entry; `NotSupported` when it does not export the function.
    pub(super) fn fs_preview_bitmap(
        &self,
        path: &str,
        width: i32,
        height: i32,
    ) -> Result<Option<super::TcThumbnail>, PluginError> {
        let answer = self.fs_call(
            Request::FsPreviewBitmap {
                path: path.to_owned(),
                width,
                height,
            },
            "FsGetPreviewBitmapW",
        );
        let payload = match answer {
            Ok(payload) => payload,
            Err(PluginError::NotSupported) => return Ok(None),
            Err(error) => return Err(error),
        };
        match payload {
            Payload::Thumbnail {
                width,
                height,
                bgra,
            } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(bgra)
                    .map_err(|error| {
                        PluginError::Other(format!("the preview bitmap was not base64: {error}"))
                    })?;
                let expected = width as usize * height as usize * 4;
                if bytes.len() != expected {
                    return Err(PluginError::Other(format!(
                        "the preview bitmap is {} bytes, expected {expected}",
                        bytes.len()
                    )));
                }
                Ok(Some(super::TcThumbnail {
                    width,
                    height,
                    bgra: bytes,
                }))
            }
            _ => Err(PluginError::Other(
                "the bridge answered a preview bitmap with something else".into(),
            )),
        }
    }

    /// `FsExtractCustomIconW`: `Ok(None)` when the plugin has no icon for this
    /// entry or does not export the function.
    pub(super) fn fs_extract_icon(
        &self,
        path: &str,
        small: bool,
    ) -> Result<Option<super::TcThumbnail>, PluginError> {
        let answer = self.fs_call(
            Request::FsExtractIcon {
                path: path.to_owned(),
                small,
            },
            "FsExtractCustomIconW",
        );
        let payload = match answer {
            Ok(payload) => payload,
            Err(PluginError::NotSupported) => return Ok(None),
            Err(error) => return Err(error),
        };
        match payload {
            Payload::Thumbnail {
                width,
                height,
                bgra,
            } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(bgra)
                    .map_err(|error| {
                        PluginError::Other(format!("the custom icon was not base64: {error}"))
                    })?;
                let expected = width as usize * height as usize * 4;
                if bytes.len() != expected {
                    return Err(PluginError::Other(format!(
                        "the custom icon is {} bytes, expected {expected}",
                        bytes.len()
                    )));
                }
                Ok(Some(super::TcThumbnail {
                    width,
                    height,
                    bgra: bytes,
                }))
            }
            _ => Err(PluginError::Other(
                "the bridge answered a custom icon with something else".into(),
            )),
        }
    }

    /// `FsContentGetSupportedField`: the plugin's content columns.
    pub(super) fn fs_content_fields(&self) -> Result<Vec<FsField>, PluginError> {
        match self.fs_call(Request::FsContentFields, "FsContentGetSupportedField")? {
            Payload::FsFields(fields) => Ok(fields),
            _ => Err(PluginError::Other(
                "the bridge answered a field list with something else".into(),
            )),
        }
    }

    /// `FsContentGetValueW`: one content column for one plugin file.
    pub(super) fn fs_content_value(
        &self,
        path: &str,
        field: i32,
        unit: i32,
    ) -> Result<Option<FsContentValue>, PluginError> {
        match self.fs_call(
            Request::FsContentValue {
                path: path.to_owned(),
                field,
                unit,
            },
            "FsContentGetValueW",
        )? {
            Payload::FsValue(value) => Ok(value),
            _ => Err(PluginError::Other(
                "the bridge answered a field value with something else".into(),
            )),
        }
    }

    /// `FsStatusInfoW`: a start/end notification for a batch.
    pub(super) fn fs_status(
        &self,
        path: &str,
        start: bool,
        operation: i32,
    ) -> Result<(), PluginError> {
        self.fs_bool(
            Request::FsStatus {
                path: path.to_owned(),
                start,
                operation,
            },
            "FsStatusInfoW",
        )
        .map(|_| ())
    }

    /// `FsDisconnectW`.
    pub(super) fn fs_disconnect(&self, root: &str) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsDisconnect {
                root: root.to_owned(),
            },
            "FsDisconnectW",
        )
    }

    /// `FsSetAttrW`.
    pub(super) fn fs_set_attr(&self, path: &str, attributes: i32) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsSetAttr {
                path: path.to_owned(),
                attributes,
            },
            "FsSetAttrW",
        )
    }

    /// `FsSetTimeW`.
    pub(super) fn fs_set_time(
        &self,
        path: &str,
        creation: Option<u64>,
        access: Option<u64>,
        write: Option<u64>,
    ) -> Result<bool, PluginError> {
        self.fs_bool(
            Request::FsSetTime {
                path: path.to_owned(),
                creation,
                access,
                write,
            },
            "FsSetTimeW",
        )
    }

    /// Closes the viewer window (`ListCloseWindow`). A window the user has
    /// already closed is not an error.
    pub(super) fn close_viewer_window(&self) -> Result<(), PluginError> {
        let running = self.ensure_running()?;
        let answer = running.call(
            &Request::ViewerClose,
            "ListCloseWindow",
            self.options.timeouts.call,
            true,
        );
        match answer {
            Ok(Payload::Done) => Ok(()),
            Ok(_) => Err(PluginError::Other(
                "the bridge answered a window request with something else".into(),
            )),
            // A plugin that hangs while closing its window is as stuck as
            // one that hangs while opening it; end the bridge, not the app.
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the viewer plugin did not close its window in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether the loaded viewer plugin exports `ListGetPreviewBitmapW` (so
    /// [`Self::viewer_thumbnail`] can be asked for a picture). Loads the
    /// plugin when that has not happened yet.
    pub(super) fn preview_bitmap_supported(&self) -> bool {
        match self.ensure_running() {
            Ok(_) => locked(&self.life).preview_bitmap,
            Err(error) => {
                tracing::debug!(target: TARGET, "asking the viewer for its thumbnail support: {error}");
                false
            }
        }
    }

    /// The root name a loaded file system plugin suggests
    /// (`FsGetDefRootName`); an empty string when it has none.
    pub(super) fn fs_root_name(&self) -> Result<String, PluginError> {
        self.ensure_running()?;
        Ok(locked(&self.life).fs_root.clone().unwrap_or_default())
    }

    /// Lists one directory of the loaded file system plugin
    /// (`FsFindFirstW` / `FsFindNextW` / `FsFindClose`). `path` is the
    /// plugin's own path: `\` for the root, `\Sub` below it. A plugin that
    /// hangs while listing loses only its bridge.
    pub(super) fn fs_list(
        &self,
        path: &str,
    ) -> Result<Vec<nohrs_tcbridge_proto::FsEntry>, PluginError> {
        if !path.starts_with('\\') {
            return Err(PluginError::Other(format!(
                "a file system plugin path has to start with a backslash, not {path:?}"
            )));
        }
        let running = self.ensure_running()?;
        let answer = running.call(
            &Request::FsList {
                path: path.to_owned(),
            },
            "FsFindFirstW",
            self.options.timeouts.slow_value,
            true,
        );
        match answer {
            Ok(Payload::FsEntries(entries)) => Ok(entries),
            Ok(_) => Err(PluginError::Other(
                "the bridge answered a directory listing with something else".into(),
            )),
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the file system plugin did not list {path} in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// `ListGetPreviewBitmapW` for `file`: the plugin's own thumbnail, when it
    /// exports the function and makes a picture for this file.
    ///
    /// `Ok(None)` is "no picture for this file" (the plugin is not broken).
    /// A watchdog timeout ends only the bridge, as with a hung `ListLoadW`.
    pub(super) fn viewer_thumbnail(
        &self,
        file: &Path,
        width: i32,
        height: i32,
    ) -> Result<Option<super::TcThumbnail>, PluginError> {
        let file = path_text(file)?;
        let running = self.ensure_running()?;
        let answer = running.call(
            &Request::ViewerThumbnail {
                file,
                width,
                height,
            },
            "ListGetPreviewBitmapW",
            self.options.timeouts.slow_value,
            true,
        );
        match answer {
            Ok(Payload::Thumbnail {
                width,
                height,
                bgra,
            }) => {
                let pixels = base64::engine::general_purpose::STANDARD
                    .decode(bgra.as_bytes())
                    .map_err(|error| {
                        PluginError::Other(format!(
                            "the plugin's thumbnail could not be read: {error}"
                        ))
                    })?;
                if width == 0
                    || height == 0
                    || width > 2048
                    || height > 2048
                    || pixels.len() != width as usize * height as usize * 4
                {
                    return Err(PluginError::Other(
                        "the plugin's thumbnail has a size that does not fit its pixels".into(),
                    ));
                }
                Ok(Some(super::TcThumbnail {
                    width,
                    height,
                    bgra: pixels,
                }))
            }
            Ok(_) => Err(PluginError::Other(
                "the bridge answered a thumbnail request with something else".into(),
            )),
            Err(PluginError::NotSupported) => Ok(None),
            Err(error @ PluginError::Timeout { .. }) => {
                tracing::warn!(
                    target: TARGET,
                    "the viewer plugin did not make its thumbnail in time; ending its bridge"
                );
                self.kill_bridge();
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Where the viewer window's commands and frames go from now on. The
    /// receiver ends when the bridge and its reader thread do.
    pub(super) fn subscribe_viewer_events(&self) -> Receiver<ViewerEvent> {
        let (sender, receiver) = mpsc::channel();
        *locked(&self.events) = Some(sender);
        receiver
    }

    /// Where file system transfer-progress events go from now on.
    pub(super) fn subscribe_fs_progress(&self) -> Receiver<FsProgressEvent> {
        let (sender, receiver) = mpsc::channel();
        *locked(&self.fs_progress) = Some(sender);
        receiver
    }

    pub(super) fn stop(&self, file: &Path) {
        // Nothing running means nothing computing a value.
        let Some(running) = self.running() else {
            return;
        };
        let Ok(file) = path_text(file) else {
            return;
        };
        if let Err(error) = running.call(
            &Request::ContentStop { file },
            "ContentStopGetValue",
            self.options.timeouts.call,
            false,
        ) {
            tracing::debug!(target: TARGET, "could not stop a value call: {error}");
        }
    }

    pub(super) fn send_state(&self, event: ContentState, path: &Path) {
        let state = match event {
            ContentState::ReadNewDir => nohrs_tcbridge_proto::ContentState::ReadNewDir,
            ContentState::RefreshPressed => nohrs_tcbridge_proto::ContentState::RefreshPressed,
            ContentState::ShowHint => nohrs_tcbridge_proto::ContentState::ShowHint,
        };
        let Ok(path) = path_text(path) else {
            return;
        };
        let request = Request::ContentState { state, path };
        let sent = self.ensure_running().and_then(|running| {
            running.call(
                &request,
                "ContentSendStateInformation",
                self.options.timeouts.call,
                true,
            )
        });
        if let Err(error) = sent {
            tracing::debug!(target: TARGET, "could not tell the plugin the state: {error}");
        }
    }

    pub(super) fn default_sort(&self, field: u16) -> SortOrder {
        locked(&self.life)
            .fields
            .as_ref()
            .and_then(|fields| fields.get(usize::from(field)))
            .map_or(SortOrder::Ascending, |definition| definition.sort_order)
    }

    /// The bridge that is running now, if one is.
    fn running(&self) -> Option<Arc<Running>> {
        locked(&self.life)
            .running
            .as_ref()
            .filter(|running| running.live.is_alive())
            .cloned()
    }

    /// The bridge that is running now, started if it has to be.
    fn ensure_running(&self) -> Result<Arc<Running>, PluginError> {
        loop {
            let mut life = locked(&self.life);
            if let Some(running) = life
                .running
                .as_ref()
                .filter(|running| running.live.is_alive())
            {
                return Ok(Arc::clone(running));
            }
            if let Some(ended) = life.running.take()
                && !ended.live.retired.load(Ordering::SeqCst)
            {
                // Its reader thread books the crash under this same lock, so
                // the lock is let go until that has happened: otherwise the
                // third crash could go uncounted.
                drop(life);
                wait_for_retired(&ended.live);
                continue;
            }
            if life.disabled {
                return Err(PluginError::Other(DISABLED.into()));
            }
            return self.start(&mut life);
        }
    }

    /// Starts a bridge, brings it through the handshake, and has it load the
    /// plugin.
    fn start(&self, life: &mut Life) -> Result<Arc<Running>, PluginError> {
        // A missing bridge program is not held against the plugin; a bridge
        // that ran and then ended, or never answered, is.
        let running = match self.launch() {
            Ok(running) => running,
            Err(error @ (PluginError::Crashed | PluginError::Timeout { .. })) => {
                life.book_crash();
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let load = match (path_text(&self.dll), path_text(&self.options.ini_name)) {
            (Ok(dll), Ok(ini_name)) => match self.kind {
                Kind::Content => Request::LoadContent { dll, ini_name },
                Kind::Viewer => Request::LoadViewer { dll, ini_name },
                Kind::Fs => Request::LoadFs { dll, ini_name },
            },
            (Err(error), _) | (_, Err(error)) => {
                running.stop();
                return Err(error);
            }
        };
        let load_call = match self.kind {
            Kind::Content => "ContentSetDefaultParams",
            Kind::Viewer => "ListSetDefaultParams",
            Kind::Fs => "FsInitW",
        };
        match running.call(&load, load_call, self.options.timeouts.call, true) {
            Ok(Payload::Loaded {
                detect,
                preview_bitmap,
            }) => {
                life.detect = detect;
                life.preview_bitmap = preview_bitmap;
                life.fields = None;
                life.running = Some(Arc::clone(&running));
                Ok(running)
            }
            Ok(Payload::FsLoaded {
                root_name,
                background_flags,
            }) => {
                life.fs_root = Some(root_name);
                life.fs_background_flags = background_flags;
                life.fields = None;
                life.running = Some(Arc::clone(&running));
                Ok(running)
            }
            Ok(_) => {
                running.stop();
                life.detect = None;
                Err(PluginError::Other(
                    "the bridge answered the loading with something else".into(),
                ))
            }
            Err(error @ (PluginError::Crashed | PluginError::Timeout { .. })) => {
                running.stop();
                // The reader thread may have booked this same end already;
                // whoever gets `booked` first counts it, the other leaves it.
                if !running.live.booked.swap(true, Ordering::SeqCst) {
                    life.book_crash();
                }
                if let Some(status) = exit_status(&running.child) {
                    life.last_exit = Some(status);
                }
                Err(error)
            }
            Err(error) => {
                // The plugin was refused outright — not a content plugin, or
                // not one that can be called. That is not a crash.
                running.stop();
                Err(error)
            }
        }
    }

    /// Starts the bridge program and brings the connection through the
    /// handshake (§5.2).
    fn launch(&self) -> Result<Arc<Running>, PluginError> {
        let bridge = bridge_executable(self.options.bridge.as_deref()).map_err(io_error)?;
        let name = pipe_name_for(&self.dll);
        let token = new_token();
        let server = win::create_pipe_server(&name).map_err(io_error)?;
        let mut command = Command::new(&bridge);
        command
            .arg("--pipe")
            .arg(&name)
            .arg("--token")
            .arg(&token)
            // Plugins look for their settings through these two (§5.6).
            .env("COMMANDER_INI", &self.options.ini_name);
        if let Some(folder) = self.options.ini_name.parent() {
            command.env("COMMANDER_PATH", folder);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            // The bridge is a console program; without this a console window
            // would flash up each time one starts.
            .creation_flags(CREATE_NO_WINDOW.0);
        let mut spawned = command.spawn().map_err(|error| {
            PluginError::Io(format!("could not start {}: {error}", bridge.display()))
        })?;
        let stderr = spawned.stderr.take();
        let child = Arc::new(Mutex::new(spawned));
        let pid = locked(&child).id();
        if let Some(stderr) = stderr {
            // Only a log is lost if the thread cannot be started.
            if let Err(error) = thread::Builder::new()
                .name("plugin-bridge-log".into())
                .spawn(move || forward(stderr))
            {
                tracing::debug!(target: TARGET, "could not follow the bridge's output: {error}");
            }
        }
        let connected = win::job()
            .map_err(|error| PluginError::Io(error.to_string()))
            .and_then(|job| job.assign(&locked(&child)).map_err(io_error))
            .and_then(|()| {
                win::accept(&server, Arc::clone(&child), self.options.timeouts.handshake).map_err(
                    |error| match error {
                        win::Unconnected::TimedOut => PluginError::Timeout {
                            call: "connect",
                            after: self.options.timeouts.handshake,
                        },
                        win::Unconnected::Left(status) => {
                            tracing::debug!(target: TARGET, "the bridge left before it connected: {status}");
                            PluginError::Crashed
                        }
                        win::Unconnected::Io(error) => io_error(error),
                    },
                )
            });
        if let Err(error) = connected {
            end(&child);
            return Err(error);
        }
        let (mut reader, writer) = match pipe_end(server) {
            Ok(halves) => halves,
            Err(error) => {
                end(&child);
                return Err(io_error(error));
            }
        };
        let running = Arc::new(Running {
            child: Arc::clone(&child),
            writer: Mutex::new(writer),
            pending: Arc::new(Mutex::new(HashMap::new())),
            live: Arc::new(Live::new()),
            next_id: AtomicU64::new(1),
            events: Arc::clone(&self.events),
            fs_progress: Arc::clone(&self.fs_progress),
        });
        let admitted = match handshake(&mut reader, self.options.timeouts.handshake) {
            Ok(hello) => admit_hello(&hello, &token, pid),
            Err(error) => Err(error),
        };
        if let Err(error) = admitted {
            running.stop();
            return Err(error);
        }
        let welcome = Frame::from_json(
            FrameKind::Response,
            HANDSHAKE_ID,
            &Answer::Ok {
                value: Payload::Welcome,
            },
        )
        .map_err(|error| {
            running.stop();
            io_error(error)
        })?;
        if let Err(error) = running.write(&welcome) {
            tracing::debug!(target: TARGET, "welcoming the bridge: {error}");
            running.stop();
            return Err(PluginError::Crashed);
        }
        running.live.touch();
        // From here on a read may wait for as long as the bridge lives; the
        // reader thread keeps its own clock.
        reader.wait_at_most(Some(TICK));
        // The reader thread keeps a partly arrived frame across its ticks, so
        // a frame that arrives in pieces is still read whole.
        let frames = FrameReader::new(reader);
        let reading = thread::Builder::new()
            .name("plugin-bridge-reader".into())
            .spawn({
                let running = Arc::clone(&running);
                let life = Arc::clone(&self.life);
                let dll = self.dll.clone();
                let stall = self.options.timeouts.stall;
                move || read_answers(frames, running, life, dll, stall)
            });
        if let Err(error) = reading {
            running.stop();
            return Err(io_error(error));
        }
        Ok(running)
    }
}

/// Reads the bridge's first frame within `timeout`, and says what it was.
fn handshake(reader: &mut PipeReader, timeout: Duration) -> Result<Event, PluginError> {
    reader.wait_at_most(Some(timeout));
    match read_frame(reader) {
        Ok(Some(frame)) if frame.kind == FrameKind::Event => frame
            .body::<Event>()
            .map_err(|error| PluginError::Other(format!("bad greeting: {error}"))),
        Ok(Some(_)) => Err(PluginError::Other(
            "the bridge's first frame was not a greeting".into(),
        )),
        Ok(None) => Err(PluginError::Crashed),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(PluginError::Timeout {
            call: "handshake",
            after: timeout,
        }),
        Err(_) => Err(PluginError::Crashed),
    }
}

impl Life {
    /// Another end of the bridge that nobody asked for.
    fn book_crash(&mut self) {
        self.crashes.record();
        self.detect = None;
        self.fields = None;
        if self.crashes.count() >= CRASH_LIMIT {
            self.disabled = true;
        }
    }
}

impl Running {
    fn pid(&self) -> u32 {
        locked(&self.child).id()
    }

    fn write(&self, frame: &Frame) -> io::Result<()> {
        let mut writer = locked(&self.writer);
        write_frame(&mut *writer, frame)
    }

    /// Sends `request` and waits `timeout` for its answer.
    fn call(
        &self,
        request: &Request,
        name: &'static str,
        timeout: Duration,
        from_call_thread: bool,
    ) -> Result<Payload, PluginError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (answer, answers) = mpsc::channel();
        let frame = Frame::from_json(FrameKind::Request, id, request).map_err(io_error)?;
        locked(&self.pending).insert(
            id,
            Pending {
                answer,
                from_call_thread,
            },
        );
        // A write that fails means the pipe is gone, and with it the bridge.
        if self.write(&frame).is_err() {
            locked(&self.pending).remove(&id);
            return Err(PluginError::Crashed);
        }
        match answers.recv_timeout(timeout) {
            Ok(Ok(Answer::Ok { value })) => Ok(value),
            Ok(Ok(Answer::Err { error })) => Err(refused(error)),
            // The reader thread ends every waiting call this way once the
            // pipe is gone.
            Ok(Err(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
                Err(PluginError::Crashed)
            }
            Ok(Err(_)) => Err(PluginError::Other(
                "the bridge sent an answer that cannot be read".into(),
            )),
            Err(RecvTimeoutError::Timeout) => Err(PluginError::Timeout {
                call: name,
                after: timeout,
            }),
            Err(RecvTimeoutError::Disconnected) => Err(PluginError::Crashed),
        }
    }

    /// Ends the bridge without asking, and reaps it.
    fn stop(&self) {
        self.live.stopping.store(true, Ordering::SeqCst);
        let mut child = locked(&self.child);
        if let Err(error) = child.kill() {
            tracing::debug!(target: TARGET, "ending the bridge: {error}");
        }
        drop(child.wait());
    }

    /// Waits for the bridge to leave by itself, and ends it if it does not.
    fn wait_for_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut child = locked(&self.child);
            match child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < deadline => {}
                Ok(None) => {
                    tracing::warn!(
                        target: TARGET,
                        "the bridge did not leave when asked; ending it"
                    );
                    if let Err(error) = child.kill() {
                        tracing::warn!(target: TARGET, "ending the bridge: {error}");
                        return None;
                    }
                    return child.wait().ok();
                }
                Err(error) => {
                    tracing::warn!(target: TARGET, "waiting for the bridge: {error}");
                    return None;
                }
            }
            drop(child);
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Ends a bridge that has not got as far as being one of [`Running`] yet, and
/// reaps it.
fn end(child: &Mutex<Child>) {
    let mut child = locked(child);
    if let Err(error) = child.kill() {
        tracing::debug!(target: TARGET, "ending the bridge: {error}");
    }
    drop(child.wait());
}

/// Waits for the reader thread to be done with a bridge that has ended.
fn wait_for_retired(live: &Live) {
    let deadline = Instant::now() + RETIRING;
    while !live.retired.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

/// The reader thread: hands out answers until the pipe ends or the bridge has
/// been silent too long, then books what it came to.
fn read_answers(
    mut frames: FrameReader<PipeReader>,
    running: Arc<Running>,
    life: Arc<Mutex<Life>>,
    dll: PathBuf,
    stall: Duration,
) {
    loop {
        match frames.read_frame() {
            Ok(Some(frame)) => dispatch(&running, frame),
            Ok(None) if frames.at_end() => break,
            Ok(None) => {
                let quiet = locked(&running.live.last_seen).elapsed();
                if quiet < stall {
                    continue;
                }
                // Nothing from the thread that runs plugin calls for this
                // long means it is stuck in one. The pipe is over once the
                // process is, and the next read books it as a crash.
                tracing::warn!(target: TARGET, "the bridge stopped answering; ending it");
                let mut child = locked(&running.child);
                if let Err(error) = child.kill() {
                    tracing::debug!(target: TARGET, "ending the bridge: {error}");
                }
                drop(child);
            }
            Err(error) => {
                // The stream is not one this side can follow any more: a
                // malformed or over-long frame, or a pipe that broke inside
                // one. The bridge is no use after that, and left alone it
                // would sit there unowned while the next call starts another.
                tracing::warn!(
                    target: TARGET,
                    "{}: ending the bridge after a broken frame: {error}",
                    dll.display()
                );
                let mut child = locked(&running.child);
                if let Err(error) = child.kill() {
                    tracing::debug!(target: TARGET, "ending the bridge: {error}");
                }
                drop(child);
                break;
            }
        }
    }
    retire(&running, &life, &dll);
}

/// Hands one frame from the bridge to whoever is waiting for it.
fn dispatch(running: &Running, frame: Frame) {
    match frame.kind {
        FrameKind::Response => {
            let entry = locked(&running.pending).remove(&frame.id);
            // No entry: the call gave up before the answer came.
            let Some(entry) = entry else {
                return;
            };
            if entry.from_call_thread {
                running.live.touch();
            }
            // A receiver that gave up has dropped its end, which is what
            // giving up means.
            drop(entry.answer.send(frame.body()));
        }
        FrameKind::Event => match frame.body::<Event>() {
            Ok(Event::Heartbeat) => running.live.touch(),
            Ok(Event::Log { level, message }) => {
                tracing::debug!(target: TARGET, "bridge ({level:?}): {message}");
            }
            Ok(Event::ViewerCommand { command }) => {
                if let Some(sender) = locked(&running.events).as_ref() {
                    let _ = sender.send(ViewerEvent::Command(command));
                }
            }
            Ok(Event::ViewerBounds { frame }) => {
                if let Some(sender) = locked(&running.events).as_ref() {
                    let _ = sender.send(ViewerEvent::Bounds(frame));
                }
            }
            Ok(Event::FsProgress {
                source,
                target,
                percent,
            }) => {
                if let Some(sender) = locked(&running.fs_progress).as_ref() {
                    let _ = sender.send(FsProgressEvent {
                        source,
                        target,
                        percent,
                    });
                }
            }
            Ok(Event::Hello { .. }) | Err(_) => {}
        },
        _ => {}
    }
}

/// The bridge is gone: tell every waiting call, and book it.
fn retire(running: &Running, life: &Mutex<Life>, dll: &Path) {
    let live = &running.live;
    live.alive.store(false, Ordering::SeqCst);
    let gone = || io::Error::new(io::ErrorKind::BrokenPipe, "the bridge is gone");
    let waiting: Vec<Pending> = locked(&running.pending)
        .drain()
        .map(|(_, pending)| pending)
        .collect();
    for pending in waiting {
        drop(pending.answer.send(Err(gone())));
    }
    // A bridge that was made to end is not a crash, and there is nothing to
    // learn from how it ended. One that ended on its own is counted once,
    // even when the starting call also saw it go.
    if !live.stopping.load(Ordering::SeqCst) {
        let exit = exit_status(&running.child);
        let first = !live.booked.swap(true, Ordering::SeqCst);
        let mut life = locked(life);
        if first {
            life.book_crash();
        }
        life.last_exit = exit;
        let how = exit.map_or_else(|| "status unknown".to_owned(), |status| status.to_string());
        if live.forced.load(Ordering::SeqCst) {
            tracing::debug!(
                target: TARGET,
                "{}: the bridge process was ended on purpose ({how})",
                dll.display()
            );
        } else {
            tracing::warn!(
                target: TARGET,
                "{}: the bridge process ended unexpectedly ({how})",
                dll.display()
            );
        }
    }
    live.retired.store(true, Ordering::SeqCst);
}

/// The process's exit status, or `None` if it is not known within a moment.
fn exit_status(child: &Mutex<Child>) -> Option<ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut child = locked(child);
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {}
            _ => return None,
        }
        drop(child);
        thread::sleep(Duration::from_millis(10));
    }
}

/// Passes what the bridge writes to its error output on to the log.
fn forward(stderr: std::process::ChildStderr) -> io::Result<()> {
    for line in BufReader::new(stderr).lines() {
        let line = line?;
        tracing::debug!(target: TARGET, "bridge: {line}");
    }
    Ok(())
}
