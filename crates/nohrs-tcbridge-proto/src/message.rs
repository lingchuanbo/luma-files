//! The messages: what the main program asks for and what the bridge answers.
//!
//! The types carry meaning, not Total Commander's numbers: the bridge translates
//! the SDK's constants into them on the way out, and the main program never
//! needs the header file. That keeps the one translation of `contplug.h` in the
//! bridge, where it can be checked against the original.

use serde::{Deserialize, Serialize};

/// A request from the main program: the JSON body of a `Request` frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", content = "args", rename_all = "snake_case")]
pub enum Request {
    /// Asks whether the bridge is up; answered with [`Payload::Pong`].
    Ping,
    /// Loads the content plugin at `dll` and tells it its settings belong beside
    /// `ini_name`. Answered with [`Payload::Loaded`].
    LoadContent {
        /// The plugin, an absolute path.
        dll: String,
        /// The settings file the plugin is pointed at.
        ini_name: String,
    },
    /// The plugin's fields, in the plugin's own order. Answered with
    /// [`Payload::Fields`].
    ContentFields,
    /// One value of one field of `file`. Answered with [`Payload::Value`].
    ContentValue {
        /// The file, an absolute path.
        file: String,
        /// The field, by its index in the answer to [`Request::ContentFields`].
        field: i32,
        /// The unit, an index into the field's units; for a full-text field, the
        /// byte offset to read from.
        unit: i32,
        /// Whether the call may take long. A plugin asked for a value quickly
        /// answers "delayed" for whatever is slow to compute.
        allow_slow: bool,
    },
    /// Asks the plugin to give up on a value it is still computing for `file`.
    /// Carried out at once, beside a value call still running.
    ContentStop {
        /// The file the running call is about.
        file: String,
    },
    /// Tells the plugin what the user just did. Answered with [`Payload::Done`].
    ContentState {
        /// What happened.
        state: ContentState,
        /// The current directory, or for a hint the file it is about.
        path: String,
    },
    /// Loads the viewer plugin at `dll` in the bridge's viewer window and
    /// tells it its settings belong beside `ini_name`. Answered with
    /// [`Payload::Loaded`]: the plugin's own detect string, when it exports
    /// one (an empty string means "every file").
    LoadViewer {
        /// The plugin, an absolute path.
        dll: String,
        /// The settings file the plugin is pointed at.
        ini_name: String,
    },
    /// Opens a top-level viewer window owned by the bridge and has the loaded
    /// viewer plugin show `file` in it (`ListLoadW`). Answered with
    /// [`Payload::ViewerOpened`] once the plugin has a window of its own.
    ViewerOpen {
        /// The file or folder to show, an absolute path.
        file: String,
        /// The window that owns the viewer, when there is one: the viewer then
        /// stays above it and is minimized with it.
        owner: Option<u64>,
        /// A combination of the SDK's `lcp_*` show flags.
        show_flags: i32,
        /// Where the viewer window should go, when there was one before (the
        /// bridge's own coordinates, as it last reported them); `None` centres
        /// a default-sized window over its owner.
        #[serde(default)]
        frame: Option<ViewerFrame>,
        /// The program whose icon the viewer window wears, when known.
        #[serde(default)]
        icon: Option<String>,
        /// The enabled viewer plugins, in priority order, for the window's
        /// 插件 menu; the open one is marked `current`.
        #[serde(default)]
        plugins: Vec<ViewerMenuEntry>,
        /// The labels the window's menu bar and help show, already in the
        /// user's language; `None` uses the bridge's English defaults. Boxed
        /// because it is the one large optional piece of this request.
        #[serde(default)]
        labels: Option<Box<ViewerLabels>>,
    },
    /// Opens a borderless viewer window owned by the host, at exactly the
    /// given screen rectangle, for the host's preview panel. Unlike
    /// [`Request::ViewerOpen`] there is no title bar and no menu: the host
    /// places and shows the window over the panel it belongs to. Answered
    /// with [`Payload::ViewerOpened`].
    ViewerPopup {
        /// The file or folder to show, an absolute path.
        file: String,
        /// The window that owns the popup (usually the main LumaFiles window):
        /// the popup stays above it and is minimized with it.
        owner: Option<u64>,
        /// A combination of the SDK's `lcp_*` show flags.
        show_flags: i32,
        /// Left edge of the popup, in screen pixels.
        x: i32,
        /// Top edge of the popup, in screen pixels.
        y: i32,
        /// Width of the popup, in pixels.
        width: i32,
        /// Height of the popup, in pixels.
        height: i32,
    },
    /// Closes the viewer window [`Request::ViewerOpen`] opened. Answered with
    /// [`Payload::Done`]; a window that is already closed is not an error.
    ViewerClose,
    /// Asks the loaded viewer plugin for a thumbnail of `file`
    /// (`ListGetPreviewBitmapW`). Answered with [`Payload::Thumbnail`], or
    /// [`BridgeError::NoPreviewBitmap`] when the plugin does not export it,
    /// [`BridgeError::NoThumbnail`] when it exports it but returned none.
    ViewerThumbnail {
        /// The file to make a thumbnail of, an absolute path.
        file: String,
        /// The largest width of the bitmap wanted, in pixels.
        width: i32,
        /// The largest height of the bitmap wanted, in pixels.
        height: i32,
    },
    /// Loads the file system plugin (WFX) at `dll`, calls its `FsInitW` with
    /// the bridge's callbacks and tells it its settings belong beside
    /// `ini_name`. Answered with [`Payload::FsLoaded`].
    LoadFs {
        /// The plugin, an absolute path.
        dll: String,
        /// The settings file the plugin is pointed at.
        ini_name: String,
    },
    /// Lists one directory of the loaded file system plugin
    /// (`FsFindFirstW` / `FsFindNextW` / `FsFindClose`). Answered with
    /// [`Payload::FsEntries`]. An empty directory is an empty list, not an
    /// error.
    FsList {
        /// The directory as the plugin names it: `\` for the root, `\Sub` for
        /// a subdirectory. The plugin's root name is not part of it.
        path: String,
    },
    /// `FsGetFileW`: copies a file out of the plugin's file system to
    /// `local`. `flags` are the SDK's `FS_COPYFLAGS_*` (1 overwrite, 2 resume,
    /// 4 move). Answered with [`Payload::FsTransfer`].
    FsGetFile {
        /// The file inside the plugin, with full plugin path (`\Sub\name`).
        remote: String,
        /// Where to write it, an absolute local path.
        local: String,
        /// `FS_COPYFLAGS_*`.
        flags: i32,
    },
    /// `FsPutFileW`: copies `local` into the plugin at `remote`. Answered with
    /// [`Payload::FsTransfer`].
    FsPutFile {
        /// The local file to upload, an absolute path.
        local: String,
        /// The destination inside the plugin, with full plugin path.
        remote: String,
        /// `FS_COPYFLAGS_*` (1 overwrite, 2 resume).
        flags: i32,
    },
    /// `FsRenMovFileW`: copies or moves a file or directory inside the
    /// plugin. Answered with [`Payload::FsTransfer`].
    FsRenMov {
        /// Source, with full plugin path.
        old: String,
        /// Destination, with full plugin path.
        new: String,
        /// `Move` (true) or copy (false).
        move_it: bool,
        /// `OverWrite`.
        overwrite: bool,
    },
    /// `FsDeleteFileW`. Answered with [`Payload::FsOk`].
    FsDeleteFile {
        /// The file, with full plugin path.
        path: String,
    },
    /// `FsRemoveDirW` (an empty directory). Answered with [`Payload::FsOk`].
    FsRemoveDir {
        /// The directory, with full plugin path.
        path: String,
    },
    /// `FsMkDirW`. Answered with [`Payload::FsOk`].
    FsMkDir {
        /// The new directory, with full plugin path.
        path: String,
    },
    /// `FsExecuteFileW`: asks the plugin to open a file or handle a verb.
    /// Answered with [`Payload::FsExecute`].
    FsExecute {
        /// The file (or `\` for the root), with full plugin path.
        path: String,
        /// The SDK verb: `open`, `properties`, `quote …`, `chmod …`.
        verb: String,
    },
    /// `FsGetPreviewBitmapW`: a bitmap the plugin draws for a file. Answered
    /// with [`Payload::Thumbnail`] or [`BridgeError::NoThumbnail`].
    FsPreviewBitmap {
        /// The file, with full plugin path.
        path: String,
        /// Largest width wanted.
        width: i32,
        /// Largest height wanted.
        height: i32,
    },
    /// `FsExtractCustomIconW`: an icon the plugin draws for a file or folder.
    /// Answered with [`Payload::Thumbnail`] (the icon's pixels), or
    /// [`BridgeError::NoThumbnail`] when the plugin has no icon for it
    /// (`FS_ICON_USEDEFAULT` / `FS_ICON_DELAYED`).
    FsExtractIcon {
        /// The file or folder, with full plugin path.
        path: String,
        /// Ask for the small (16×16) variant (`FS_ICONFLAG_SMALL`).
        small: bool,
    },
    /// `FsContentGetSupportedField`: the columns the plugin offers.
    FsContentFields,
    /// `FsContentGetValueW`: one field of one file. Answered with
    /// [`Payload::FsValue`] (no value when the field is empty or unknown).
    FsContentValue {
        /// The file, with full plugin path.
        path: String,
        /// Field index as [`FsField::index`] gave it.
        field: i32,
        /// Unit index (0 for the field's default unit).
        unit: i32,
    },
    /// `FsStatusInfoW`: tells the plugin a batch starts or ends.
    FsStatus {
        /// The directory the operation is about.
        path: String,
        /// `true` = `FS_STATUS_START`, `false` = `FS_STATUS_END`.
        start: bool,
        /// One of the SDK's `FS_STATUS_OP_*` numbers.
        operation: i32,
    },
    /// `FsDisconnectW`: closes the plugin's connection to `root`.
    FsDisconnect {
        /// The root to disconnect (`\`, or `\Server`).
        root: String,
    },
    /// `FsSetAttrW`. Answered with [`Payload::FsOk`].
    FsSetAttr {
        /// The file, with full plugin path.
        path: String,
        /// The new attributes word.
        attributes: i32,
    },
    /// `FsSetTimeW`: sets the times of a file. `None` leaves that time alone.
    FsSetTime {
        /// The file, with full plugin path.
        path: String,
        /// Creation time, in Windows file-time ticks.
        creation: Option<u64>,
        /// Last access time, in Windows file-time ticks.
        access: Option<u64>,
        /// Last write time, in Windows file-time ticks.
        write: Option<u64>,
    },
    /// Lets the plugin unload cleanly, then ends the bridge. Answered with
    /// [`Payload::Done`].
    Unload,
}

/// What the user did, as far as a content plugin is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentState {
    /// A directory was entered, or re-read after a refresh.
    ReadNewDir,
    /// The user asked for a refresh.
    RefreshPressed,
    /// A tooltip is being shown for the file.
    ShowHint,
}

/// What the bridge answers a request: the JSON body of a `Response` frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Answer {
    /// The call went through.
    Ok {
        /// What it returned.
        value: Payload,
    },
    /// The call could not be carried out.
    Err {
        /// Why.
        error: BridgeError,
    },
}

/// The outcome of a call that went through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Payload {
    /// Answer to [`Request::Ping`].
    Pong,
    /// Answer to [`Event::Hello`]: the token matched and both speak the same
    /// [`PROTO_VERSION`](crate::PROTO_VERSION).
    Welcome,
    /// Answer to [`Request::LoadContent`]: the plugin's own detect string, when
    /// it exports one. An empty string means "every file".
    /// (The viewer's answer to [`Request::LoadViewer`] carries the same
    /// fields, plus whether it exports the thumbnail function.)
    Loaded {
        /// `None` when the plugin has no `ContentGetDetectString`.
        detect: Option<String>,
        /// Viewer only: the plugin exports `ListGetPreviewBitmapW`, so it can
        /// make thumbnails ([`Request::ViewerThumbnail`]). Always `false` for
        /// content plugins.
        #[serde(default)]
        preview_bitmap: bool,
    },
    /// Answer to [`Request::ContentFields`].
    Fields(Vec<Field>),
    /// Answer to [`Request::ContentValue`].
    Value(ContentValue),
    /// Answer to [`Request::ViewerOpen`]: the bridge-owned top-level window
    /// (its handle, `HWND` as an integer) and the title it was given.
    ViewerOpened {
        /// The viewer window's handle.
        window: u64,
        /// The title the window was created with.
        title: String,
    },
    /// Answer to [`Request::ViewerThumbnail`]: the thumbnail the plugin made
    /// (`ListGetPreviewBitmapW`), as top-down 32-bit BGRA pixels in base64
    /// (standard alphabet, with padding). `width * height * 4` bytes.
    Thumbnail {
        /// Pixel width of the bitmap.
        width: u32,
        /// Pixel height of the bitmap.
        height: u32,
        /// The pixels: `width * height * 4` bytes, top-down BGRA, base64.
        bgra: String,
    },
    /// Answer to [`Request::LoadFs`]: the root name the plugin suggests
    /// (`FsGetDefRootName`), or the DLL's stem when it has none.
    FsLoaded {
        /// What the plugin wants its root called in the list of plugins.
        root_name: String,
        /// `FsGetBackgroundFlags`: a combination of the SDK's `BG_*` bits
        /// (1 download, 2 upload, 4 ask the user first); 0 when the plugin
        /// exports no such function.
        background_flags: u32,
    },
    /// Answer to [`Request::FsList`]: one entry per object in the directory.
    FsEntries(Vec<FsEntry>),
    /// Answer to [`Request::FsGetFile`], [`Request::FsPutFile`] and
    /// [`Request::FsRenMov`]: the plugin's result code, one of the SDK's
    /// `FS_FILE_*` numbers (0 OK, 1 exists, 2 not found, 3 read error,
    /// 4 write error, 5 aborted, 6 not supported, 7 exists and resume is
    /// allowed).
    FsTransfer {
        /// The plugin's `FS_FILE_*` result.
        code: i32,
    },
    /// Answer to the boolean file system calls (`FsMkDirW`, `FsDeleteFileW`,
    /// `FsRemoveDirW`, `FsSetAttrW`, `FsSetTimeW`, `FsDisconnectW`).
    FsOk {
        /// What the plugin answered.
        ok: bool,
    },
    /// Answer to [`Request::FsExecute`].
    FsExecute {
        /// What the host should do next.
        result: FsExecuteResult,
    },
    /// Answer to [`Request::FsContentFields`].
    FsFields(Vec<FsField>),
    /// Answer to [`Request::FsContentValue`]; `None` when the plugin has no
    /// value for the field (empty, unknown field, file error, or on demand).
    FsValue(Option<FsContentValue>),
    /// Answer to a call that has nothing to return.
    Done,
}

/// A viewer window's outer frame, in the bridge's own screen coordinates.
///
/// The bridge runs DPI-unaware, so the host treats these numbers as opaque:
/// it stores what the bridge reported and hands it back on the next F3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerFrame {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Outer width.
    pub width: i32,
    /// Outer height.
    pub height: i32,
}

/// One entry of the viewer window's 插件 menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerMenuEntry {
    /// The plugin's id in `plugins.toml`.
    pub id: String,
    /// What the menu shows for it.
    pub label: String,
    /// Whether this is the plugin whose window is open now.
    pub current: bool,
}

/// What the viewer window asks the host to do when the command is not the
/// plugin's to carry out (the next file, another plugin, the built-in preview).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ViewerCommand {
    /// The next file of the listing (`N`, Space, 文件 › 下一个文件).
    NextFile,
    /// The previous file of the listing (`P`, Backspace, 文件 › 上一个文件).
    PrevFile,
    /// Reload the current file (`F2`, 文件 › 重新加载文件).
    Reload,
    /// The next viewer plugin in the configured order (`4`).
    CyclePlugin,
    /// Switch to the viewer plugin called `id` (插件 menu).
    SwitchPlugin {
        /// The plugin's id in `plugins.toml`.
        id: String,
    },
    /// Leave the plugin window and open the built-in preview (`1`, other
    /// mode digits, 编码 menu, 插件 › 内部查看器).
    UseBuiltin,
}

/// The viewer window's menu and help labels, in the user's language, built by
/// the host from its translations. The bridge has no translations of its own
/// (it may not depend on `nohrs-core`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerLabels {
    /// Top-level: 文件.
    pub file: String,
    /// Top-level: 编辑.
    pub edit: String,
    /// Top-level: 选项.
    pub options: String,
    /// Top-level: 插件.
    pub plugins: String,
    /// Top-level: 编码.
    pub encoding: String,
    /// Top-level: 帮助.
    pub help: String,
    /// 文件 › 下一个文件.
    pub next_file: String,
    /// 文件 › 上一个文件.
    pub prev_file: String,
    /// 文件 › 重新加载文件.
    pub reload: String,
    /// 文件 › 关闭.
    pub close: String,
    /// 编辑 › 复制为文本.
    pub copy: String,
    /// 编辑 › 全选.
    pub select_all: String,
    /// 编辑 › 查找.
    pub find: String,
    /// 选项 › 自动换行.
    pub wrap: String,
    /// 选项 › 适应窗口.
    pub fit: String,
    /// 插件 › 内部查看器（不使用插件）.
    pub builtin: String,
    /// 编码 › ANSI.
    pub encoding_ansi: String,
    /// 编码 › ASCII.
    pub encoding_ascii: String,
    /// 编码 › Unicode.
    pub encoding_unicode: String,
    /// 编码 › UTF-8.
    pub encoding_utf8: String,
    /// 帮助 › 关于.
    pub about: String,
}

/// Why a call could not be carried out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum BridgeError {
    /// The plugin file could not be loaded; the detail is the system's reason.
    NotFound(String),
    /// The file does not export what a content plugin must export.
    NotAContentPlugin,
    /// The file only exports the ANSI value function; only the Unicode one is called.
    AnsiOnly,
    /// The file does not export what a viewer plugin must export.
    NotAViewerPlugin,
    /// The file only exports the ANSI `ListLoad`; only the Unicode `ListLoadW` is called.
    ViewerAnsiOnly,
    /// The loaded viewer plugin does not export `ListGetPreviewBitmapW`.
    NoPreviewBitmap,
    /// The plugin exports the thumbnail function but returned no bitmap for
    /// this file (it may not know how to draw a preview of it).
    NoThumbnail,
    /// The file does not export what a file system plugin must export
    /// (`FsInitW`, `FsFindFirstW`, `FsFindNextW`, `FsFindClose`).
    NotAFileSystemPlugin,
    /// The file exports only the ANSI `FsInit` / `FsFindFirst`; only the
    /// Unicode functions are called.
    FileSystemAnsiOnly,
    /// The plugin does not export the file system function this call needs.
    FileSystemFunctionMissing(String),
    /// A plugin call arrived before [`Request::LoadContent`].
    NotLoaded,
    /// The request itself does not make sense, such as a state this bridge does not know.
    BadRequest(String),
    /// Reading or writing failed.
    Io(String),
    /// The plugin answered with something the bridge cannot interpret.
    Failed(String),
}

/// One entry returned by a file system plugin's `FsFindFirstW` /
/// `FsFindNextW`: the fields of the Windows `WIN32_FIND_DATAW` this side uses,
/// named as the SDK names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsEntry {
    /// `cFileName`: the object's name inside the plugin's directory.
    pub name: String,
    /// `dwFileAttributes`: `FILE_ATTRIBUTE_DIRECTORY` (0x10) marks a folder;
    /// the high bit `0x80000000` may carry Unix permissions (SDK notes).
    pub attributes: u32,
    /// `nFileSizeHigh` and `nFileSizeLow` joined into one size in bytes.
    pub size: u64,
    /// `ftLastWriteTime` as Windows file-time ticks (100 ns since 1601-01-01
    /// UTC), when the plugin reported one.
    pub last_write: Option<u64>,
}

/// The kinds of value a file system content field (`FsContent*`) holds, as
/// the SDK's `ft_*` constants name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsFieldKind {
    /// `ft_numeric_32`: a 32-bit signed integer.
    Numeric32,
    /// `ft_numeric_64`: a 64-bit signed integer.
    Numeric64,
    /// `ft_numeric_floating`: a double.
    Floating,
    /// `ft_date`: a local calendar day.
    Date,
    /// `ft_time`: a local time of day.
    Time,
    /// `ft_boolean`: true or false.
    Boolean,
    /// `ft_multiplechoice`: one of `FsField::choices`.
    MultipleChoice,
    /// `ft_string`: a line of text.
    Text,
    /// `ft_fulltext`: interpreted text (not offered in file system plugins by
    /// the SDK, kept for completeness).
    FullText,
    /// `ft_datetime`: a Windows file time.
    DateTime,
    /// `ft_stringw`: a Unicode line of text.
    StringW,
}

/// One content column a file system plugin offers
/// (`FsContentGetSupportedField`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsField {
    /// The field index later calls name it by.
    pub index: i32,
    /// Its name, as the plugin gives it.
    pub name: String,
    /// What kind of value it holds.
    pub kind: FsFieldKind,
    /// The units it can be asked in, split at `|` (empty when it has none).
    pub units: Vec<String>,
    /// For a choice field, the answers there are (split at `|`).
    pub choices: Vec<String>,
}

/// One value a file system content field gave
/// (`FsContentGetValueW`), already turned into text for a column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsContentValue {
    /// What the column shows.
    pub text: String,
    /// The number behind it, when it is one, for numeric sorting.
    pub numeric: Option<f64>,
}

/// What a file system plugin's `FsExecuteFileW` asks the host to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsExecuteResult {
    /// The plugin handled the verb itself (`FS_EXEC_OK`).
    Done,
    /// The host should download the file and open it locally
    /// (`FS_EXEC_YOURSELF`).
    OpenLocally,
    /// The plugin points at another place (`FS_EXEC_SYMLINK`); the host goes
    /// there. The string is what the plugin wrote back: a local path, a UNC
    /// path, or another plugin path.
    Navigate(String),
}

/// One field a content plugin offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    /// The field's index, which later calls name it by.
    pub index: i32,
    /// Its name, as the plugin reports it.
    pub name: String,
    /// What kind of value it holds.
    pub kind: FieldKind,
    /// The units, or for a multiple-choice field its choices, separated by `|`
    /// as the plugin lists them. Empty when there are none.
    pub units: String,
    /// The plugin's flags for the field; `None` when it reports none.
    pub flags: Option<FieldFlags>,
    /// The order the plugin wants the field sorted in by default; `None` when it
    /// has no preference, which means ascending.
    pub sort_order: Option<SortOrder>,
}

/// The kinds of value a content plugin can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    /// A 32-bit signed integer.
    Numeric32,
    /// A 64-bit signed integer.
    Numeric64,
    /// A double.
    Floating,
    /// A calendar day.
    Date,
    /// A time of day.
    Time,
    /// True or false.
    Boolean,
    /// One of a fixed list of answers.
    MultipleChoice,
    /// A line of text.
    Text,
    /// Interpreted text to search in, not shown in columns.
    FullText,
    /// A timestamp.
    DateTime,
    /// A line of text the plugin returns as UTF-16.
    TextWide,
    /// Interpreted text to search in, returned as UTF-16.
    FullTextWide,
}

/// What a field's flags let the host do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FieldFlags {
    /// The plugin can change the field's value.
    pub edit: bool,
    /// The plugin has a dialog of its own for changing the value.
    pub field_edit: bool,
    /// The plugin takes the search text itself instead of being asked for values.
    pub field_search: bool,
    /// The field belongs in the search window only, not in columns or renaming.
    pub search_page_only: bool,
    /// What stands in for the field where the plugin cannot read the file, such
    /// as on an FTP server.
    pub substitute: Option<Substitute>,
}

/// What stands in for a field the plugin cannot compute for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Substitute {
    /// The file's size.
    Size,
    /// The file's size, handed to the plugin so it formats it itself.
    SizePassThrough,
    /// The file's date and time.
    DateTime,
    /// The file's date.
    Date,
    /// The file's time.
    Time,
    /// The file's attributes, as a number.
    Attributes,
    /// The file's attributes, spelled out as in a directory listing.
    AttributesText,
}

/// The order to sort a field in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    /// Smallest first, a to z.
    Ascending,
    /// Largest first, z to a.
    Descending,
}

/// What one call for one value came to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum ContentValue {
    /// The plugin answered with a value.
    Value {
        /// The value, with the type the plugin actually returned, which need not
        /// be the one the field was declared with.
        value: ValueData,
    },
    /// The field is valid for the plugin but this file has nothing in it.
    Empty,
    /// Computing this takes long; ask again allowing it to be slow. The plugin
    /// may have supplied a text to show meanwhile.
    Delayed {
        /// What to show until the real value arrives.
        placeholder: Option<String>,
    },
    /// Computing this takes very long; ask again only when the user asks for it.
    OnDemand {
        /// What to show until then.
        placeholder: Option<String>,
    },
    /// No field has that index.
    NoSuchField,
    /// The file could not be read.
    FileError,
    /// The plugin cannot give values at all.
    NotSupported,
}

/// A value with the type its plugin returned it in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ValueData {
    /// A 32-bit signed integer.
    Int32(i32),
    /// A 64-bit signed integer.
    Int64(i64),
    /// A double, with the text the plugin wants shown in its place when it has
    /// one.
    Float {
        /// The number, for sorting and searching.
        value: f64,
        /// How the plugin would spell it; sorted by `value` either way.
        text: Option<String>,
    },
    /// A calendar day.
    Date {
        /// The year.
        year: u16,
        /// The month, 1 to 12.
        month: u16,
        /// The day, 1 to 31.
        day: u16,
    },
    /// A time of day.
    Time {
        /// 0 to 23.
        hour: u16,
        /// 0 to 59.
        minute: u16,
        /// 0 to 59.
        second: u16,
    },
    /// True or false.
    Bool(bool),
    /// A Windows file time: 100-nanosecond ticks since 1601-01-01, UTC.
    DateTime(u64),
    /// A line of text, or one of a multiple-choice field's choices.
    Text(String),
    /// A block of interpreted text, for searching.
    FullText(String),
}

/// A notice the bridge sends on its own: the JSON body of an `Event` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The first frame of a connection: who the bridge is and the one-time
    /// token it was started with.
    Hello {
        /// The protocol this bridge speaks.
        proto_version: u16,
        /// The token passed on the bridge's command line.
        token: String,
        /// The bridge's process id.
        pid: u32,
    },
    /// Sent between calls by the thread that runs them, so a bridge stuck inside
    /// a plugin stops sending it.
    Heartbeat,
    /// Something the bridge wants written to the log.
    Log {
        /// How serious.
        level: Level,
        /// The line.
        message: String,
    },
    /// The viewer window asks the host for something that is the host's to
    /// do: move to the next or previous file, reload, switch plugin, or open
    /// the built-in preview.
    ViewerCommand {
        /// What the user chose.
        command: ViewerCommand,
    },
    /// The viewer window's frame, sent when the user finished moving or
    /// resizing it and just before it closes, so the host can put the next
    /// one back there.
    ViewerBounds {
        /// The frame in the bridge's own screen coordinates.
        frame: ViewerFrame,
    },
    /// A file system plugin reported progress from inside a transfer through
    /// the `tProgressProcW` callback it got in `FsInitW`. `percent` is the
    /// progress of the one file being copied (0–100), not of the whole batch.
    FsProgress {
        /// The source the plugin named (remote path for a download, local path
        /// for an upload).
        source: String,
        /// The target the plugin named.
        target: String,
        /// `PercentDone` as the plugin passed it.
        percent: i32,
    },
}

/// How serious a logged line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// For the record.
    Info,
    /// Something went wrong that the call survived.
    Warn,
    /// Something failed.
    Error,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{Frame, FrameKind};

    fn wire<T: Serialize>(value: &T) -> String {
        String::from_utf8(Frame::from_json(FrameKind::Request, 1, value).unwrap().json).unwrap()
    }

    #[test]
    fn the_wire_format_is_tagged_and_snake_case() {
        assert_eq!(
            wire(&Request::ContentValue {
                file: "C:\\a.txt".into(),
                field: 3,
                unit: 0,
                allow_slow: false,
            }),
            r#"{"call":"content_value","args":{"file":"C:\\a.txt","field":3,"unit":0,"allow_slow":false}}"#
        );
        assert_eq!(
            wire(&Answer::Err {
                error: BridgeError::AnsiOnly
            }),
            r#"{"result":"err","error":{"reason":"ansi_only"}}"#
        );
        assert_eq!(
            wire(&Event::Hello {
                proto_version: 1,
                token: "abc".into(),
                pid: 42
            }),
            r#"{"event":"hello","proto_version":1,"token":"abc","pid":42}"#
        );
    }

    #[test]
    fn every_request_goes_through_the_frame_body() {
        let requests = [
            Request::Ping,
            Request::LoadContent {
                dll: "C:\\p\\a.wdx64".into(),
                ini_name: "C:\\cfg\\wincmd.ini".into(),
            },
            Request::ContentFields,
            Request::ContentValue {
                file: "f".into(),
                field: 0,
                unit: -1,
                allow_slow: true,
            },
            Request::ContentStop { file: "f".into() },
            Request::ContentState {
                state: ContentState::ShowHint,
                path: "C:\\dir".into(),
            },
            Request::LoadViewer {
                dll: "C:\\p\\a.wlx64".into(),
                ini_name: "C:\\cfg\\wincmd.ini".into(),
            },
            Request::ViewerOpen {
                file: "C:\\dir".into(),
                owner: Some(42),
                show_flags: 2 | 32 | 64,
                frame: Some(ViewerFrame {
                    x: 10,
                    y: 20,
                    width: 900,
                    height: 620,
                }),
                icon: Some("C:\\Luma\\LumaFiles.exe".into()),
                plugins: vec![ViewerMenuEntry {
                    id: "slister".into(),
                    label: "slister".into(),
                    current: true,
                }],
                labels: None,
            },
            Request::ViewerClose,
            Request::ViewerThumbnail {
                file: "C:\\dir\\a.pdf".into(),
                width: 256,
                height: 256,
            },
            Request::LoadFs {
                dll: "C:\\p\\a.wfx64".into(),
                ini_name: "C:\\cfg\\wincmd.ini".into(),
            },
            Request::FsList { path: "\\".into() },
            Request::FsGetFile {
                remote: "\\a.txt".into(),
                local: "C:\\tmp\\a.txt".into(),
                flags: 1,
            },
            Request::FsPutFile {
                local: "C:\\tmp\\a.txt".into(),
                remote: "\\a.txt".into(),
                flags: 0,
            },
            Request::FsRenMov {
                old: "\\a.txt".into(),
                new: "\\b.txt".into(),
                move_it: true,
                overwrite: false,
            },
            Request::FsDeleteFile {
                path: "\\a.txt".into(),
            },
            Request::FsRemoveDir {
                path: "\\Empty".into(),
            },
            Request::FsMkDir {
                path: "\\New".into(),
            },
            Request::FsExecute {
                path: "\\a.txt".into(),
                verb: "open".into(),
            },
            Request::FsPreviewBitmap {
                path: "\\a.txt".into(),
                width: 96,
                height: 64,
            },
            Request::FsExtractIcon {
                path: "\\a.txt".into(),
                small: true,
            },
            Request::FsContentFields,
            Request::FsContentValue {
                path: "\\a.txt".into(),
                field: 0,
                unit: 0,
            },
            Request::FsStatus {
                path: "\\".into(),
                start: true,
                operation: 8,
            },
            Request::FsDisconnect { root: "\\".into() },
            Request::FsSetAttr {
                path: "\\a.txt".into(),
                attributes: 0x20,
            },
            Request::FsSetTime {
                path: "\\a.txt".into(),
                creation: None,
                access: None,
                write: Some(132_000_000_000_000_000),
            },
            Request::Unload,
        ];
        for request in requests {
            let frame = Frame::from_json(FrameKind::Request, 5, &request).unwrap();
            assert_eq!(frame.id, 5);
            assert_eq!(frame.kind, FrameKind::Request);
            let back: Request = frame.body().unwrap();
            assert_eq!(back, request);
        }
    }

    #[test]
    fn a_value_travels_with_its_type() {
        let values = [
            ValueData::Int32(-5),
            ValueData::Int64(i64::MIN),
            ValueData::Float {
                value: 0.5,
                text: Some("1/2".into()),
            },
            ValueData::Date {
                year: 2020,
                month: 1,
                day: 2,
            },
            ValueData::Time {
                hour: 3,
                minute: 4,
                second: 5,
            },
            ValueData::Bool(true),
            ValueData::DateTime(132_000_000_000_000_000),
            ValueData::Text("名称".into()),
            ValueData::FullText(String::new()),
        ];
        for value in values {
            let message = Payload::Value(ContentValue::Value {
                value: value.clone(),
            });
            let frame =
                Frame::from_json(FrameKind::Response, 1, &Answer::Ok { value: message }).unwrap();
            assert_eq!(
                frame.body::<Answer>().unwrap(),
                Answer::Ok {
                    value: Payload::Value(ContentValue::Value { value })
                }
            );
        }
        assert_eq!(
            wire(&ContentValue::Delayed {
                placeholder: Some("…".into())
            }),
            r#"{"state":"delayed","detail":{"placeholder":"…"}}"#
        );
        assert_eq!(wire(&ContentValue::Empty), r#"{"state":"empty"}"#);
    }

    #[test]
    fn a_thumbnail_travels_as_base64_pixels_and_loaded_says_if_the_viewer_makes_them() {
        let payload = Payload::Thumbnail {
            width: 2,
            height: 1,
            bgra: "AAAA/w==".into(),
        };
        let frame = Frame::from_json(
            FrameKind::Response,
            1,
            &Answer::Ok {
                value: payload.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            frame.body::<Answer>().unwrap(),
            Answer::Ok { value: payload }
        );
        assert_eq!(
            wire(&Payload::Loaded {
                detect: Some("EXT=\"PDF\"".into()),
                preview_bitmap: true,
            }),
            r#"{"kind":"loaded","data":{"detect":"EXT=\"PDF\"","preview_bitmap":true}}"#
        );
        assert_eq!(
            wire(&BridgeError::NoPreviewBitmap),
            r#"{"reason":"no_preview_bitmap"}"#
        );
        assert_eq!(
            wire(&BridgeError::NoThumbnail),
            r#"{"reason":"no_thumbnail"}"#
        );
    }

    #[test]
    fn file_system_entries_travel_with_their_attributes_and_size() {
        let entries = Payload::FsEntries(vec![FsEntry {
            name: "readme.txt".into(),
            attributes: 0x20,
            size: 4_294_967_297,
            last_write: Some(132_000_000_000_000_000),
        }]);
        let frame = Frame::from_json(
            FrameKind::Response,
            1,
            &Answer::Ok {
                value: entries.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            frame.body::<Answer>().unwrap(),
            Answer::Ok { value: entries }
        );
        assert_eq!(
            wire(&Payload::FsLoaded {
                root_name: "WebDAV".into(),
                background_flags: 3,
            }),
            r#"{"kind":"fs_loaded","data":{"root_name":"WebDAV","background_flags":3}}"#
        );
        assert_eq!(
            wire(&Payload::FsExecute {
                result: FsExecuteResult::Navigate("\\Sub".into()),
            }),
            r#"{"kind":"fs_execute","data":{"result":{"navigate":"\\Sub"}}}"#
        );
        assert_eq!(wire(&FsFieldKind::DateTime), r#""date_time""#);
        assert_eq!(
            wire(&BridgeError::FileSystemFunctionMissing("FsPutFileW".into())),
            r#"{"reason":"file_system_function_missing","detail":"FsPutFileW"}"#
        );
        assert_eq!(
            wire(&BridgeError::NotAFileSystemPlugin),
            r#"{"reason":"not_a_file_system_plugin"}"#
        );
        assert_eq!(
            wire(&BridgeError::FileSystemAnsiOnly),
            r#"{"reason":"file_system_ansi_only"}"#
        );
    }

    #[test]
    fn a_field_carries_its_flags_and_sort_order() {
        let field = Field {
            index: 4,
            name: "Comment".into(),
            kind: FieldKind::Text,
            units: String::new(),
            flags: Some(FieldFlags {
                edit: true,
                field_edit: true,
                field_search: false,
                search_page_only: false,
                substitute: Some(Substitute::SizePassThrough),
            }),
            sort_order: Some(SortOrder::Descending),
        };
        assert_eq!(
            wire(&field),
            r#"{"index":4,"name":"Comment","kind":"text","units":"","flags":{"edit":true,"field_edit":true,"field_search":false,"search_page_only":false,"substitute":"size_pass_through"},"sort_order":"descending"}"#
        );
    }

    #[test]
    fn a_state_this_build_does_not_know_is_refused_rather_than_guessed() {
        let unknown = r#"{"call":"content_state","args":{"state":"something_new","path":"C:\\"}}"#;
        assert!(serde_json::from_str::<Request>(unknown).is_err());
        assert!(serde_json::from_str::<Event>(r#"{"event":"exiting"}"#).is_err());
    }
}
