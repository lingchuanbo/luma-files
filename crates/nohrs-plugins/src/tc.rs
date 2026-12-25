//! The Total Commander backend (design document §5).
//!
//! A Total Commander plugin is a plain DLL, written for one particular program
//! and never meant to be safe to load anywhere else. So it is not loaded here.
//! Each plugin gets a `luma-tcbridge` process of its own, which loads it and
//! answers this program over a named pipe. A plugin that crashes takes its
//! bridge down and nothing else; the next call starts a new one, until the
//! plugin has crashed three times in ten minutes and is left alone.
//!
//! What the engine needs that is not Windows itself is in [`logic`], and
//! tested everywhere; the process and pipe management is in [`engine`] and
//! [`win`], for Windows only.

use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use crate::content::{ContentProvider, ContentState, FieldDef, FieldResult, SortOrder};
use crate::pe;
use crate::viewer::ViewOptions;
use crate::{PluginError, PluginState};

pub use nohrs_tcbridge_proto::{
    FsContentValue, FsEntry, FsExecuteResult, FsField, FsFieldKind, ViewerCommand, ViewerFrame,
    ViewerLabels, ViewerMenuEntry,
};

#[cfg(windows)]
mod engine;
#[cfg(any(windows, test))]
mod logic;
#[cfg(windows)]
mod win;

/// The name of the bridge program, as it is installed beside the main program.
pub const BRIDGE_EXE: &str = "luma-tcbridge.exe";

/// The environment variable that names the bridge program instead, for a
/// development build that has it somewhere else.
pub const BRIDGE_VARIABLE: &str = "LUMAFILES_TC_BRIDGE";

/// Crashes further apart than this are counted separately (§5.1).
pub const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);

/// This many crashes inside [`CRASH_WINDOW`] leave the plugin disabled (§5.1).
pub const CRASH_LIMIT: usize = 3;

/// How long the host waits for the bridge (§5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// A value call that asked to be answered quickly.
    pub fast_value: Duration,
    /// A value call that was allowed to take long.
    pub slow_value: Duration,
    /// Everything else the plugin is asked.
    pub call: Duration,
    /// For the bridge to connect and prove who it is.
    pub handshake: Duration,
    /// Without a word from the bridge — not even a heartbeat — it is taken
    /// for stuck and ended.
    pub stall: Duration,
    /// For the bridge to unload the plugin and leave when asked.
    pub unload: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            fast_value: Duration::from_millis(500),
            slow_value: Duration::from_secs(30),
            call: Duration::from_secs(30),
            handshake: Duration::from_secs(10),
            stall: Duration::from_secs(60),
            unload: Duration::from_secs(5),
        }
    }
}

/// Where a plugin's bridge program and its settings are.
#[derive(Debug, Clone)]
pub struct TcOptions {
    /// The settings file the plugin is pointed at: `{config}\plugins\tc\wincmd.ini`
    /// (§5.6). It is not created; plugins only take its folder for their own.
    pub ini_name: PathBuf,
    /// The bridge program, when it is not the one installed beside the main
    /// program.
    pub bridge: Option<PathBuf>,
    /// How long to wait for the bridge.
    pub timeouts: Timeouts,
}

impl TcOptions {
    /// Options with everything but the settings file left at its default.
    pub fn new(ini_name: impl Into<PathBuf>) -> Self {
        Self {
            ini_name: ini_name.into(),
            bridge: None,
            timeouts: Timeouts::default(),
        }
    }
}

/// A Total Commander content plugin, running in a bridge process of its own.
///
/// Nothing is started when it is opened; the bridge comes up on the first
/// call, and again after every crash. All methods block and belong on a
/// background thread. Dropping it asks the bridge to unload the plugin and
/// leave.
pub struct TcContentPlugin {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for TcContentPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The state is left out: asking for it can mean waiting, and a
        // `Debug` rendering should never do that.
        f.debug_struct("TcContentPlugin")
            .field("dll", &self.dll())
            .finish()
    }
}

#[cfg(windows)]
use engine::Inner;

/// The stand-in on platforms that have no Total Commander plugins: it answers
/// the same questions, and says no to all of them.
#[cfg(not(windows))]
struct Inner {
    dll: PathBuf,
}

impl TcContentPlugin {
    /// Opens the content plugin at `dll`. Only the file's header is read, to
    /// learn what it was built for: 32-bit plugins are refused here (§5.1),
    /// and so is anything that is not an x64 DLL.
    pub fn open(dll: impl Into<PathBuf>, options: TcOptions) -> Result<Self, PluginError> {
        Ok(Self {
            inner: open_inner(dll.into(), options, Kind::Content)?,
        })
    }

    /// The plugin's file.
    pub fn dll(&self) -> &Path {
        self.inner.dll()
    }

    /// Where the plugin stands. Not called `state` because
    /// [`ContentProvider::state`] already answers to that name.
    pub fn plugin_state(&self) -> PluginState {
        self.inner.plugin_state()
    }

    /// Lifts the disabled state after the plugin crashed too often. The next
    /// call starts its bridge again.
    pub fn re_enable(&self) {
        self.inner.re_enable();
    }

    /// The bridge process's id, when one is running: the proof that a restart
    /// really is a new process.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid()
    }

    /// Asks the bridge whether it is up, and how long that took.
    pub fn ping(&self) -> Result<Duration, PluginError> {
        self.inner.ping()
    }

    /// Ends the bridge process the way a crash does: the plugin is not
    /// unloaded, and nothing is asked first. Returns how it ended; `None`
    /// when there was no bridge to end.
    ///
    /// The end is booked like any other nobody asked for — three in ten
    /// minutes leave the plugin disabled — and the next call starts a new
    /// bridge. It is there to see that that is what happens.
    pub fn kill_bridge(&self) -> Option<ExitStatus> {
        self.inner.kill_bridge()
    }

    /// Asks the bridge to unload the plugin and leave, waits for it to go,
    /// and returns how it ended. `None` when no bridge was running, or when it
    /// had to be killed.
    pub fn shutdown(&self) -> Option<ExitStatus> {
        self.inner.shutdown()
    }

    /// How the last bridge process ended, when it has: by itself, by
    /// crashing, or because it was ended.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.inner.exit_status()
    }
}

impl Drop for TcContentPlugin {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

/// Which kind of plugin a bridge is started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A content plugin, asked for its fields and values.
    Content,
    /// A viewer plugin, asked to show files in a window the bridge owns.
    Viewer,
    /// A file system plugin, asked to list directories of its own file system.
    Fs,
}

/// Reads the file's header to learn what it was built for and makes the
/// engine side of a plugin: 32-bit plugins are refused here (§5.1), and so is
/// anything that is not an x64 DLL. Both paths go to another process, which
/// has a working directory of its own, so only a full path means the same
/// thing there.
fn open_inner(dll: PathBuf, options: TcOptions, kind: Kind) -> Result<Arc<Inner>, PluginError> {
    let dll = absolute(&dll)?;
    let options = TcOptions {
        ini_name: absolute(&options.ini_name)?,
        ..options
    };
    let machine = pe::machine(&dll).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => PluginError::NotFound,
        _ => PluginError::Other(format!(
            "{} cannot be read as a plugin: {error}",
            dll.display()
        )),
    })?;
    if !machine.is_x64() {
        return Err(PluginError::NotSupported);
    }
    Ok(Arc::new(Inner::new(dll, options, kind)))
}

/// A viewer window the bridge opened for a viewer plugin (design §9.1): a
/// top-level window of the bridge process, with the plugin's own window as a
/// child of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcViewerWindow {
    /// The window's handle (`HWND`) in the bridge process, as an integer.
    pub window: u64,
    /// The title the window was given.
    pub title: String,
}

/// A thumbnail a viewer plugin made with `ListGetPreviewBitmapW`: top-down
/// 32-bit BGRA pixels (`width * height * 4` bytes), the same form the
/// thumbnail pipeline reads a Windows bitmap into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcThumbnail {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// `width * height * 4` bytes, top-down BGRA.
    pub bgra: Vec<u8>,
}

/// Where a viewer popup goes on screen, in physical pixels: the top-left
/// corner and the size. Used for a viewer plugin shown in the host's preview
/// panel (`open_popup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerPopupRect {
    /// Left edge, screen pixels.
    pub x: i32,
    /// Top edge, screen pixels.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

/// Something the viewer window tells the host after it opened: a command the
/// user picked in its menu or by key that is the host's to carry out, or the
/// window's frame so the next F3 can put its successor back there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEvent {
    /// A command for the host: next/previous file, reload, switch plugin, or
    /// the built-in preview.
    Command(ViewerCommand),
    /// The window moved, was resized, or is closing; its last frame.
    Bounds(ViewerFrame),
}

/// Progress a file system plugin reported from inside a transfer through its
/// `tProgressProcW` callback. `percent` is for the one file being copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsProgressEvent {
    /// The source the plugin named.
    pub source: String,
    /// The target the plugin named.
    pub target: String,
    /// `PercentDone` as the plugin passed it (0–100 for the current file).
    pub percent: i32,
}

/// How a viewer window is to be opened beyond its file and show flags.
#[derive(Debug, Clone, Default)]
pub struct ViewerWindowSetup {
    /// The frame the bridge reported last time, when it should be reused;
    /// `None` centres a default-sized window over its owner.
    pub frame: Option<ViewerFrame>,
    /// The program whose icon the window wears.
    pub icon: Option<PathBuf>,
    /// The enabled viewer plugins, in priority order, for the 插件 menu; the
    /// plugin being opened is marked `current`.
    pub plugins: Vec<ViewerMenuEntry>,
    /// The menu and help labels in the user's language; `None` leaves the
    /// bridge's English defaults.
    pub labels: Option<ViewerLabels>,
}

/// A Total Commander viewer plugin (WLX) running in a bridge process of its
/// own, with its viewer window owned by that process (design §9.1).
///
/// Nothing is started when it is opened; the bridge comes up on the first
/// call. All methods block and belong on a background thread, never on the UI
/// thread. Dropping it asks the bridge to close the window, unload the plugin
/// and leave.
pub struct TcViewerPlugin {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for TcViewerPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcViewerPlugin")
            .field("dll", &self.dll())
            .finish()
    }
}

impl TcViewerPlugin {
    /// Opens the viewer plugin at `dll`. Only the file's header is read here;
    /// 32-bit plugins and non-x64 files are refused, as for content plugins.
    pub fn open(dll: impl Into<PathBuf>, options: TcOptions) -> Result<Self, PluginError> {
        Ok(Self {
            inner: open_inner(dll.into(), options, Kind::Viewer)?,
        })
    }

    /// The plugin's file.
    pub fn dll(&self) -> &Path {
        self.inner.dll()
    }

    /// The plugin's own detect string (`ListGetDetectString`), when it
    /// exports one. Loading the plugin is what asks for it.
    pub fn detect_string(&self) -> Option<String> {
        self.inner.detect_string()
    }

    /// Has the bridge open a viewer window for `file` and the plugin draw in
    /// it (`ListLoadW`). `owner` is the window that owns the viewer, when
    /// there is one (an `HWND` of the main program, which may belong to
    /// another process).
    pub fn open_window(
        &self,
        file: &Path,
        options: ViewOptions,
        owner: Option<isize>,
        setup: ViewerWindowSetup,
    ) -> Result<TcViewerWindow, PluginError> {
        let owner = owner.map(|handle| handle as u64);
        self.inner
            .open_viewer_window(file, owner, options.show_flags(), setup)
            .map(|(window, title)| TcViewerWindow { window, title })
    }

    /// Opens a borderless viewer popup for `file` at `rect` (screen pixels),
    /// owned by `owner` (an `HWND`), with no title bar and no menu, so the
    /// host can lay it over its preview panel. Blocking: a background thread
    /// only, never the UI thread.
    pub fn open_popup(
        &self,
        file: &Path,
        rect: ViewerPopupRect,
        owner: Option<isize>,
        options: ViewOptions,
    ) -> Result<TcViewerWindow, PluginError> {
        let owner = owner.map(|handle| handle as u64);
        self.inner
            .open_viewer_popup(file, owner, options.show_flags(), rect)
            .map(|(window, title)| TcViewerWindow { window, title })
    }

    /// Closes the viewer window (`ListCloseWindow`). A window the user has
    /// already closed is not an error.
    pub fn close_window(&self) -> Result<(), PluginError> {
        self.inner.close_viewer_window()
    }

    /// Whether the viewer plugin exports `ListGetPreviewBitmapW`, so
    /// [`Self::thumbnail`] can be asked for its own preview picture. Loads the
    /// plugin (and its bridge) when that has not happened yet.
    pub fn preview_bitmap_supported(&self) -> bool {
        self.inner.preview_bitmap_supported()
    }

    /// Asks the plugin for its thumbnail of `file` (`ListGetPreviewBitmapW`),
    /// no larger than `width` by `height` pixels. `Ok(None)` when the plugin
    /// exports the function but has no picture for this file. Blocking and
    /// for a background thread only.
    pub fn thumbnail(
        &self,
        file: &Path,
        width: i32,
        height: i32,
    ) -> Result<Option<TcThumbnail>, PluginError> {
        self.inner.viewer_thumbnail(file, width, height)
    }

    /// Commands and frames the viewer window sends after it opened. Call it
    /// before [`Self::open_window`] so nothing is missed; each call replaces
    /// the previous listener. The receiver ends when the bridge does.
    pub fn subscribe_events(&self) -> Receiver<ViewerEvent> {
        self.inner.subscribe_viewer_events()
    }

    /// Where the plugin stands.
    pub fn plugin_state(&self) -> PluginState {
        self.inner.plugin_state()
    }

    /// Lifts the disabled state after the plugin crashed too often.
    pub fn re_enable(&self) {
        self.inner.re_enable();
    }

    /// The bridge process's id, when one is running.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid()
    }

    /// Asks the bridge whether it is up, and how long that took.
    pub fn ping(&self) -> Result<Duration, PluginError> {
        self.inner.ping()
    }

    /// Ends the bridge process the way a crash does. Returns how it ended;
    /// `None` when there was no bridge to end.
    pub fn kill_bridge(&self) -> Option<ExitStatus> {
        self.inner.kill_bridge()
    }

    /// Asks the bridge to close its window, unload the plugin and leave, and
    /// returns how it ended. `None` when no bridge was running.
    pub fn shutdown(&self) -> Option<ExitStatus> {
        self.inner.shutdown()
    }

    /// How the last bridge process ended, when it has.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.inner.exit_status()
    }
}

impl Drop for TcViewerPlugin {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

/// A Total Commander file system plugin (WFX) running in a bridge process of
/// its own (design §8, P3-a). This is the read side: loading the plugin,
/// asking for its root name and listing directories. Nothing is started when
/// it is opened; the bridge comes up on the first call. All methods block and
/// belong on a background thread, never on the UI thread. Dropping it asks the
/// bridge to unload the plugin and leave.
pub struct TcFsPlugin {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for TcFsPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcFsPlugin")
            .field("dll", &self.dll())
            .finish()
    }
}

impl TcFsPlugin {
    /// Opens the file system plugin at `dll`. Only the file's header is read
    /// here; 32-bit plugins and non-x64 files are refused, as for the other
    /// plugin kinds.
    pub fn open(dll: impl Into<PathBuf>, options: TcOptions) -> Result<Self, PluginError> {
        Ok(Self {
            inner: open_inner(dll.into(), options, Kind::Fs)?,
        })
    }

    /// The plugin's file.
    pub fn dll(&self) -> &Path {
        self.inner.dll()
    }

    /// The root name the plugin suggests (`FsGetDefRootName`), or its DLL's
    /// stem when it exports none. Starting the bridge and loading the plugin
    /// happens on this call.
    pub fn root_name(&self) -> Result<String, PluginError> {
        self.inner.fs_root_name()
    }

    /// Lists one directory of the plugin: `\` for its root, `\Sub` for a
    /// subdirectory below it (the root name is not part of the path). An empty
    /// directory is an empty list, not an error.
    pub fn list(&self, path: &str) -> Result<Vec<FsEntry>, PluginError> {
        self.inner.fs_list(path)
    }

    /// `FsGetBackgroundFlags`: the SDK's `BG_*` bits; 0 when the plugin has
    /// no such export.
    pub fn background_flags(&self) -> Result<u32, PluginError> {
        self.inner.fs_background_flags()
    }

    /// `FsGetFileW`: downloads a plugin file to `local` (an absolute local
    /// path). `overwrite` sets `FS_COPYFLAGS_OVERWRITE`; without it an
    /// existing target comes back as [`PluginError::Exists`].
    pub fn download(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), PluginError> {
        let flags = if overwrite { 1 } else { 0 };
        let code = self.inner.fs_get_file(remote, local, flags)?;
        fs_transfer_result(code, "download")
    }

    /// `FsPutFileW`: uploads `local` into the plugin at `remote`.
    pub fn upload(&self, local: &Path, remote: &str, overwrite: bool) -> Result<(), PluginError> {
        let flags = if overwrite { 1 } else { 0 };
        let code = self.inner.fs_put_file(local, remote, flags)?;
        fs_transfer_result(code, "upload")
    }

    /// `FsRenMovFileW`: renames or moves a file or folder inside the plugin.
    pub fn rename(&self, old: &str, new: &str, overwrite: bool) -> Result<(), PluginError> {
        let code = self.inner.fs_ren_mov(old, new, true, overwrite)?;
        fs_transfer_result(code, "rename")
    }

    /// `FsRenMovFileW` with `Move = false`: copies a file or folder inside
    /// the plugin.
    pub fn copy_within(&self, old: &str, new: &str, overwrite: bool) -> Result<(), PluginError> {
        let code = self.inner.fs_ren_mov(old, new, false, overwrite)?;
        fs_transfer_result(code, "copy")
    }

    /// `FsMkDirW`: creates one folder.
    pub fn mkdir(&self, path: &str) -> Result<(), PluginError> {
        if self.inner.fs_mkdir(path)? {
            Ok(())
        } else {
            Err(PluginError::Other(format!(
                "the plugin could not create the folder {path:?}"
            )))
        }
    }

    /// `FsDeleteFileW`: deletes one file.
    pub fn delete_file(&self, path: &str) -> Result<(), PluginError> {
        if self.inner.fs_delete_file(path)? {
            Ok(())
        } else {
            Err(PluginError::Other(format!(
                "the plugin could not delete the file {path:?}"
            )))
        }
    }

    /// `FsRemoveDirW`: removes one empty folder.
    pub fn remove_dir(&self, path: &str) -> Result<(), PluginError> {
        if self.inner.fs_remove_dir(path)? {
            Ok(())
        } else {
            Err(PluginError::Other(format!(
                "the plugin could not remove the folder {path:?}"
            )))
        }
    }

    /// `FsExecuteFileW`: asks the plugin to open a file or handle a verb.
    pub fn execute(&self, path: &str, verb: &str) -> Result<FsExecuteResult, PluginError> {
        self.inner.fs_execute(path, verb)
    }

    /// `FsGetPreviewBitmapW`: the plugin's preview bitmap, when it makes one.
    /// `Ok(None)` when it has no picture (or does not export the function).
    pub fn preview_bitmap(
        &self,
        path: &str,
        width: i32,
        height: i32,
    ) -> Result<Option<TcThumbnail>, PluginError> {
        self.inner.fs_preview_bitmap(path, width, height)
    }

    /// `FsExtractCustomIconW`: the plugin's own icon for an entry, when it
    /// makes one. `Ok(None)` when the plugin has no icon for it or does not
    /// export the function.
    pub fn custom_icon(&self, path: &str, small: bool) -> Result<Option<TcThumbnail>, PluginError> {
        self.inner.fs_extract_icon(path, small)
    }

    /// Where the plugin's transfer-progress callbacks go from now on. The
    /// receiver ends when the bridge and its reader thread do; the next
    /// subscription replaces the previous one.
    pub fn subscribe_progress(&self) -> Receiver<FsProgressEvent> {
        self.inner.subscribe_fs_progress()
    }

    /// `FsContentGetSupportedField`: the content columns the plugin offers.
    pub fn content_fields(&self) -> Result<Vec<FsField>, PluginError> {
        self.inner.fs_content_fields()
    }

    /// `FsContentGetValueW`: one content column of one plugin file.
    pub fn content_value(
        &self,
        path: &str,
        field: i32,
        unit: i32,
    ) -> Result<Option<FsContentValue>, PluginError> {
        self.inner.fs_content_value(path, field, unit)
    }

    /// `FsStatusInfoW`: tells the plugin a batch starts or ends.
    pub fn status(&self, path: &str, start: bool, operation: i32) -> Result<(), PluginError> {
        self.inner.fs_status(path, start, operation)
    }

    /// `FsDisconnectW`: closes the plugin's connection to `root`.
    pub fn disconnect(&self, root: &str) -> Result<bool, PluginError> {
        self.inner.fs_disconnect(root)
    }

    /// `FsSetAttrW`: sets a file's attributes word.
    pub fn set_attr(&self, path: &str, attributes: i32) -> Result<bool, PluginError> {
        self.inner.fs_set_attr(path, attributes)
    }

    /// `FsSetTimeW`: sets creation, access and/or write times (Windows
    /// file-time ticks; `None` leaves that time alone).
    pub fn set_time(
        &self,
        path: &str,
        creation: Option<u64>,
        access: Option<u64>,
        write: Option<u64>,
    ) -> Result<bool, PluginError> {
        self.inner.fs_set_time(path, creation, access, write)
    }

    /// Where the plugin stands.
    pub fn plugin_state(&self) -> PluginState {
        self.inner.plugin_state()
    }

    /// Lifts the disabled state after the plugin crashed too often.
    pub fn re_enable(&self) {
        self.inner.re_enable();
    }

    /// The bridge process's id, when one is running.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid()
    }

    /// Asks the bridge whether it is up, and how long that took.
    pub fn ping(&self) -> Result<Duration, PluginError> {
        self.inner.ping()
    }

    /// Ends the bridge process the way a crash does.
    pub fn kill_bridge(&self) -> Option<ExitStatus> {
        self.inner.kill_bridge()
    }

    /// Asks the bridge to unload the plugin and leave.
    pub fn shutdown(&self) -> Option<ExitStatus> {
        self.inner.shutdown()
    }

    /// How the last bridge process ended, when it has.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.inner.exit_status()
    }
}

impl Drop for TcFsPlugin {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

/// Turns the SDK's `FS_FILE_*` result code into a `PluginError` (or success).
fn fs_transfer_result(code: i32, action: &str) -> Result<(), PluginError> {
    match code {
        0 => Ok(()),
        1 | 7 => Err(PluginError::Exists),
        2 => Err(PluginError::NotFound),
        3 | 4 => Err(PluginError::Io(format!(
            "the plugin could not {action} the file (code {code})"
        ))),
        5 => Err(PluginError::Aborted),
        6 => Err(PluginError::NotSupported),
        other => Err(PluginError::Other(format!(
            "the file system plugin answered {other} to {action}"
        ))),
    }
}

impl ContentProvider for TcContentPlugin {
    fn detect_string(&self) -> Option<String> {
        self.inner.detect_string()
    }

    fn fields(&self) -> Result<Arc<[FieldDef]>, PluginError> {
        self.inner.fields()
    }

    fn value(&self, file: &Path, field: u16, unit: u16, allow_slow: bool) -> FieldResult {
        self.inner.value(file, field, unit, allow_slow)
    }

    fn stop(&self, file: &Path) {
        self.inner.stop(file);
    }

    fn state(&self, event: ContentState, path: &Path) {
        self.inner.send_state(event, path);
    }

    fn default_sort(&self, field: u16) -> SortOrder {
        self.inner.default_sort(field)
    }
}

/// The non-Windows answers.
#[cfg(not(windows))]
impl Inner {
    fn new(dll: PathBuf, _options: TcOptions, _kind: Kind) -> Self {
        Self { dll }
    }

    fn dll(&self) -> &Path {
        &self.dll
    }

    fn plugin_state(&self) -> PluginState {
        PluginState::Disabled
    }

    fn re_enable(&self) {}

    fn pid(&self) -> Option<u32> {
        None
    }

    fn ping(&self) -> Result<Duration, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn kill_bridge(&self) -> Option<ExitStatus> {
        None
    }

    fn shutdown(&self) -> Option<ExitStatus> {
        None
    }

    fn exit_status(&self) -> Option<ExitStatus> {
        None
    }

    fn detect_string(&self) -> Option<String> {
        None
    }

    fn fields(&self) -> Result<Arc<[FieldDef]>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn value(&self, _file: &Path, _field: u16, _unit: u16, _allow_slow: bool) -> FieldResult {
        FieldResult::Err(PluginError::NotSupported)
    }

    fn stop(&self, _file: &Path) {}

    fn send_state(&self, _event: ContentState, _path: &Path) {}

    fn default_sort(&self, _field: u16) -> SortOrder {
        SortOrder::Ascending
    }

    fn open_viewer_window(
        &self,
        _file: &Path,
        _owner: Option<u64>,
        _show_flags: i32,
        _setup: ViewerWindowSetup,
    ) -> Result<(u64, String), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn close_viewer_window(&self) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn subscribe_viewer_events(&self) -> Receiver<ViewerEvent> {
        let (_sender, receiver) = std::sync::mpsc::channel();
        receiver
    }

    fn preview_bitmap_supported(&self) -> bool {
        false
    }

    fn viewer_thumbnail(
        &self,
        _file: &Path,
        _width: i32,
        _height: i32,
    ) -> Result<Option<TcThumbnail>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_root_name(&self) -> Result<String, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_list(&self, _path: &str) -> Result<Vec<FsEntry>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_background_flags(&self) -> Result<u32, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_get_file(&self, _remote: &str, _local: &Path, _flags: i32) -> Result<i32, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_put_file(&self, _local: &Path, _remote: &str, _flags: i32) -> Result<i32, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_ren_mov(
        &self,
        _old: &str,
        _new: &str,
        _move_it: bool,
        _overwrite: bool,
    ) -> Result<i32, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_mkdir(&self, _path: &str) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_delete_file(&self, _path: &str) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_remove_dir(&self, _path: &str) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_execute(&self, _path: &str, _verb: &str) -> Result<FsExecuteResult, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_preview_bitmap(
        &self,
        _path: &str,
        _width: i32,
        _height: i32,
    ) -> Result<Option<TcThumbnail>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_extract_icon(
        &self,
        _path: &str,
        _small: bool,
    ) -> Result<Option<TcThumbnail>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn subscribe_fs_progress(&self) -> Receiver<FsProgressEvent> {
        let (_sender, receiver) = std::sync::mpsc::channel();
        receiver
    }

    fn fs_content_fields(&self) -> Result<Vec<FsField>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_content_value(
        &self,
        _path: &str,
        _field: i32,
        _unit: i32,
    ) -> Result<Option<FsContentValue>, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_status(&self, _path: &str, _start: bool, _operation: i32) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_disconnect(&self, _root: &str) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_set_attr(&self, _path: &str, _attributes: i32) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn fs_set_time(
        &self,
        _path: &str,
        _creation: Option<u64>,
        _access: Option<u64>,
        _write: Option<u64>,
    ) -> Result<bool, PluginError> {
        Err(PluginError::NotSupported)
    }
}

/// `path` as a full path, counted from where this process stands.
fn absolute(path: &Path) -> Result<PathBuf, PluginError> {
    std::path::absolute(path).map_err(|error| {
        PluginError::Other(format!(
            "{} cannot be made a full path: {error}",
            path.display()
        ))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_is_made_full_from_where_this_process_stands() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            absolute(Path::new("plugin.wdx64")).unwrap(),
            here.join("plugin.wdx64")
        );
        // A full path is left as it is.
        let full = here.join("plugins").join("plugin.wdx64");
        assert_eq!(absolute(&full).unwrap(), full);
    }
}
