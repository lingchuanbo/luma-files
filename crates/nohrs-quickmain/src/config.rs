//! The QuickMain menu tree and its own configuration file.
//!
//! docs/QuickMain-设计文档.md §6: QuickMain keeps `quickmain.toml` separate from
//! `config.toml` and from `quicklaunch.toml`. The file is read when the menu is
//! summoned, so a hand edit takes effect on the next press of the hotkey, and it
//! is written back with a temporary file and an atomic rename so a crash during
//! a save cannot leave a truncated menu behind.
//!
//! The reads and writes here are synchronous on purpose: the file sits beside
//! `config.toml` and is a few kilobytes, and the menu is being opened anyway —
//! a background round trip would only make the panel appear in two steps.

#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::Keystroke;
use serde::{Deserialize, Serialize};

/// The schema version this build writes.
pub const CURRENT_VERSION: u32 = 1;

/// Where the pop-up lands when the menu is summoned (§10).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PopupPosition {
    /// At the pointer.
    #[default]
    Cursor,
    /// Centred on the display the pointer is on.
    Fixed,
}

/// Where the summon chord is listened for (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyScope {
    /// Registered with the operating system, so the chord works anywhere.
    Global,
    /// Only while a LumaFiles window has focus; nothing is registered with
    /// the operating system. The default: a chord held by the whole desktop is
    /// the surprising one, and it is also the one other programs can take.
    #[default]
    App,
}

/// How much of a window a command gets (§6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    /// An ordinary window.
    #[default]
    Normal,
    /// No console window at all.
    Hidden,
    /// The platform's default window, requested minimised.
    Minimized,
}

/// Which selection a command accepts (§6.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Files only.
    File,
    /// Folders only.
    Folder,
    /// Either.
    #[default]
    Any,
}

/// What a command does when more than one item is selected (§4.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MultiSelect {
    /// The command is greyed out for a multiple selection.
    #[default]
    Disabled,
    /// One invocation, with every selected path in the expanded arguments.
    Joined,
    /// One invocation per selected item.
    Foreach,
}

/// Whether a node groups other nodes or does something itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    /// A category: a submenu, and nothing to run.
    Category,
    /// A command: a program and its arguments.
    Command,
}

/// One node of the menu tree (§6.3).
///
/// A single struct covers both kinds, as the document's field list does: the
/// kind decides which fields are read, and an unused one is simply absent from
/// the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuNode {
    /// Stable identity, used by the editor and by imports.
    #[serde(default)]
    pub id: String,
    /// Category or command.
    #[serde(rename = "type")]
    pub kind: NodeKind,
    /// The label the menu shows.
    #[serde(default)]
    pub name: String,
    /// A built-in icon name, or a path to an image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Ordering weight among siblings; ties keep file order.
    #[serde(default)]
    pub sort_order: i32,
    /// A one-character key that runs this node while the menu is open (§3.6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey_local: Option<String>,
    /// A chord that opens the menu at this node, for a second (or third) group.
    ///
    /// Only a category can carry one: what the chord does is show that
    /// category's children as the menu's root, which a command has none of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    /// A category's children.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<MenuNode>,

    /// The program or script a command runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// The command line template, with `%P`/`%S`-style placeholders (§4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    /// The working directory; absent means the program's own folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// How much of a window the command gets.
    #[serde(default)]
    pub run_mode: RunMode,
    /// Whether the command asks for elevation.
    #[serde(default)]
    pub elevated: bool,
    /// Which selection the command accepts.
    #[serde(default)]
    pub scope: Scope,
    /// File extensions the command accepts, with or without the dot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    /// What a multiple selection means for this command.
    #[serde(default)]
    pub multi_select: MultiSelect,
}

impl MenuNode {
    /// A category with `name` and no children.
    #[must_use]
    pub fn category(name: impl Into<String>) -> Self {
        Self::empty(NodeKind::Category, name)
    }

    /// A command with `name`, `program` and `args`.
    #[must_use]
    pub fn command(
        name: impl Into<String>,
        program: impl Into<String>,
        args: impl Into<String>,
    ) -> Self {
        let mut node = Self::empty(NodeKind::Command, name);
        node.program = Some(program.into());
        node.args = Some(args.into());
        node
    }

    fn empty(kind: NodeKind, name: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            kind,
            name: name.into(),
            icon: None,
            sort_order: 0,
            hotkey_local: None,
            hotkey: None,
            children: Vec::new(),
            program: None,
            args: None,
            cwd: None,
            run_mode: RunMode::Normal,
            elevated: false,
            scope: Scope::Any,
            extensions: None,
            multi_select: MultiSelect::Disabled,
        }
    }

    /// The node's children as a slice, empty for a command.
    #[must_use]
    pub fn children(&self) -> &[MenuNode] {
        &self.children
    }

    /// The single character that runs this node while the menu is open.
    ///
    /// The field is user text, so more than one character is not a key: it is
    /// ignored (and reported by [`validate`]) rather than silently matching the
    /// first character of it.
    #[must_use]
    pub fn local_key(&self) -> Option<char> {
        let text = self.hotkey_local.as_deref()?.trim();
        let mut characters = text.chars();
        match (characters.next(), characters.next()) {
            (Some(key), None) => Some(key.to_ascii_lowercase()),
            _ => None,
        }
    }
}

/// The whole of `quickmain.toml` (§6.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickMainConfig {
    /// The schema version, used by the migration chain (§6.5).
    #[serde(default)]
    pub version: u32,
    /// The chord that summons the menu, in `global-hotkey` syntax.
    #[serde(default = "default_hotkey")]
    pub global_hotkey: String,
    /// Whether the chord is held by the operating system or only inside this
    /// application (§3.1).
    #[serde(default)]
    pub hotkey_scope: HotkeyScope,
    /// Programs that keep the global chord quiet while they are in front.
    ///
    /// Only the global scope reads this list: an in-app chord only exists while
    /// LumaFiles is the front application anyway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_programs: Vec<String>,
    /// Where the menu opens.
    #[serde(default)]
    pub popup_position: PopupPosition,
    /// The top-level nodes.
    #[serde(default, rename = "category", skip_serializing_if = "Vec::is_empty")]
    pub menu: Vec<MenuNode>,
}

fn default_hotkey() -> String {
    "Alt+G".to_string()
}

impl Default for QuickMainConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            global_hotkey: default_hotkey(),
            hotkey_scope: HotkeyScope::App,
            blocked_programs: Vec::new(),
            popup_position: PopupPosition::Cursor,
            menu: Vec::new(),
        }
    }
}

impl QuickMainConfig {
    /// The nodes at `trail`, where each step is an index into the level above.
    ///
    /// An out-of-range or non-category step answers an empty slice, so a menu
    /// left open while the file is edited by hand cannot panic on a stale path.
    #[must_use]
    pub fn level(&self, trail: &[usize]) -> &[MenuNode] {
        let mut level: &[MenuNode] = &self.menu;
        for step in trail {
            let Some(node) = level.get(*step) else {
                return &[];
            };
            level = &node.children;
        }
        level
    }

    /// The node at `trail`, when the trail names one.
    #[must_use]
    pub fn node_at(&self, trail: &[usize]) -> Option<&MenuNode> {
        let (last, parent) = trail.split_last()?;
        self.level(parent).get(*last)
    }

    /// Every category that names its own global chord, in tree order.
    ///
    /// The chord opens the menu with that category as its root, which is what
    /// makes a second group (`Alt+H`) independent of the first (`Alt+G`).
    #[must_use]
    pub fn hotkey_bindings(&self) -> Vec<(Vec<usize>, String)> {
        let mut bindings = Vec::new();
        collect_hotkeys(&self.menu, &mut Vec::new(), &mut bindings);
        bindings
    }
}

/// Collects `hotkey` bindings below `nodes`, keeping the trail of each one.
fn collect_hotkeys(
    nodes: &[MenuNode],
    parent: &mut Vec<usize>,
    out: &mut Vec<(Vec<usize>, String)>,
) {
    for (index, node) in nodes.iter().enumerate() {
        parent.push(index);
        if node.kind == NodeKind::Category
            && let Some(hotkey) = node.hotkey.as_deref().map(str::trim)
            && !hotkey.is_empty()
        {
            out.push((parent.clone(), hotkey.to_string()));
        }
        collect_hotkeys(&node.children, parent, out);
        parent.pop();
    }
}

/// Whether `program` (an executable file name) is one of the `blocked` entries.
///
/// An entry may be a full path, a bare file name, or a name without `.exe`;
/// comparison is case-insensitive on the file name.
#[must_use]
pub fn program_is_blocked(blocked: &[String], program: &str) -> bool {
    let program = file_name(program.trim()).to_lowercase();
    if program.is_empty() {
        return false;
    }
    blocked.iter().any(|entry| {
        let entry = file_name(entry.trim()).to_lowercase();
        !entry.is_empty() && same_program(&entry, &program)
    })
}

/// The last path component of `text`, which handles both separators because a
/// user may paste either kind of path.
fn file_name(text: &str) -> &str {
    text.rsplit(['/', '\\']).next().unwrap_or(text)
}

/// Whether two lowercased file names name the same program, with `.exe`
/// optional on either side.
fn same_program(left: &str, right: &str) -> bool {
    left == right
        || left.strip_suffix(".exe").is_some_and(|left| left == right)
        || right
            .strip_suffix(".exe")
            .is_some_and(|right| left == right)
}

/// Splits a comma/semicolon/newline separated list of program names.
///
/// Empty entries are dropped, the order is kept, and a name that appears more
/// than once (in any case) is kept once. This is the text-field format of the
/// editor; [`program_is_blocked`] is what the chord consults.
#[must_use]
pub fn parse_program_list(text: &str) -> Vec<String> {
    let mut programs: Vec<String> = Vec::new();
    for entry in text.split([',', ';', '\n', '\r']) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if !programs
            .iter()
            .any(|known| known.eq_ignore_ascii_case(entry))
        {
            programs.push(entry.to_string());
        }
    }
    programs
}

/// A chord as `quickmain.toml` spells it ("Alt+G"), split into its parts.
struct ChordSpec {
    control: bool,
    alt: bool,
    shift: bool,
    platform: bool,
    key: String,
}

/// Reads `text` as a [`ChordSpec`], or `None` when it is not a chord.
///
/// The registration reads the same text with `global-hotkey`; this parser only
/// has to agree with it about what a user sees on the key caps, which is why
/// the separator is `+` here and the aliases are the ones a user is likely to
/// type.
fn chord_spec(text: &str) -> Option<ChordSpec> {
    let mut tokens = text.trim().split('+').rev();
    let key = tokens.next()?.trim();
    if key.is_empty() {
        return None;
    }
    let mut spec = ChordSpec {
        control: false,
        alt: false,
        shift: false,
        platform: false,
        key: key_name(key)?,
    };
    for token in tokens {
        match token.trim().to_ascii_lowercase().as_str() {
            "alt" => spec.alt = true,
            "ctrl" | "control" => spec.control = true,
            "shift" => spec.shift = true,
            "cmd" | "win" | "super" | "meta" | "platform" => spec.platform = true,
            _ => return None,
        }
    }
    Some(spec)
}

/// The key part of a chord in the lowercase spelling a [`Keystroke`] uses.
///
/// The aliases (`return`, `esc`, `ins`, `del`, `plus`, `minus`) are the
/// spellings a user is likely to write; a name that is not one of them, a
/// single character or `f1`..`f24` cannot be a chord key and answers `None`.
fn key_name(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    let name = match text.as_str() {
        "space" | "tab" | "up" | "down" | "left" | "right" | "home" | "end" | "pageup"
        | "pagedown" | "backspace" => text.clone(),
        "enter" | "return" => "enter".to_string(),
        "esc" | "escape" => "escape".to_string(),
        "ins" | "insert" => "insert".to_string(),
        "del" | "delete" => "delete".to_string(),
        "plus" => "+".to_string(),
        "minus" => "-".to_string(),
        _ if text.chars().count() == 1 => text.clone(),
        _ if is_function_key(&text) => text.clone(),
        _ => return None,
    };
    Some(name)
}

/// Whether `text` is `f1`..`f24`, the function keys a chord may name.
fn is_function_key(text: &str) -> bool {
    text.strip_prefix('f')
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

/// Whether `keystroke` is the chord `text` names.
fn chord_matches(text: &str, keystroke: &Keystroke) -> bool {
    let Some(chord) = chord_spec(text) else {
        return false;
    };
    let modifiers = keystroke.modifiers;
    !modifiers.function
        && modifiers.control == chord.control
        && modifiers.alt == chord.alt
        && modifiers.shift == chord.shift
        && modifiers.platform == chord.platform
        && keystroke.key.eq_ignore_ascii_case(&chord.key)
}

/// The trail the chord `keystroke` opens the menu at, or `None` when it names
/// no configured chord (§3.1).
///
/// The root chord is checked first and wins over a category's, the same order
/// the registration uses, so one chord always opens one level.
#[must_use]
pub(crate) fn chord_trail(config: &QuickMainConfig, keystroke: &Keystroke) -> Option<Vec<usize>> {
    if chord_matches(&config.global_hotkey, keystroke) {
        return Some(Vec::new());
    }
    config
        .hotkey_bindings()
        .into_iter()
        .find_map(|(trail, text)| chord_matches(&text, keystroke).then_some(trail))
}

/// Why the file could not be read as a menu.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The TOML syntax or a field type is wrong.
    #[error("the quick menu file could not be read: {0}")]
    Parse(String),
    /// The file was written for a newer build.
    #[error("the quick menu file has version {found}, newer than {CURRENT_VERSION}")]
    FutureVersion {
        /// The version the file names.
        found: u32,
    },
    /// The file could not be written.
    #[error("the quick menu file could not be written: {0}")]
    Write(String),
}

/// What reading a menu produced.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The menu to use, which is the default one when reading failed.
    pub config: QuickMainConfig,
    /// Everything the user should be told: invalid nodes, a recovered file, a
    /// file from a newer build.
    pub notices: Vec<String>,
    /// Whether the file on disk was replaced by a backup because it could not
    /// be read (§6.6).
    pub recovered: bool,
    /// Whether the configuration came from the file rather than the defaults.
    pub from_file: bool,
}

/// Reads and checks `path`, falling back to the default menu (§6.5, §6.6).
///
/// A file that cannot be parsed is renamed to `quickmain.toml.corrupted-<stamp>`
/// rather than deleted, so a user can still recover a hand-written menu. A file
/// from a newer build is left alone: overwriting it would lose a menu the user
/// wrote with a build they still have.
#[must_use]
pub fn load(path: &Path) -> Loaded {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Loaded {
                config: QuickMainConfig::default(),
                notices: Vec::new(),
                recovered: false,
                from_file: false,
            };
        }
        Err(error) => {
            return Loaded {
                config: QuickMainConfig::default(),
                notices: vec![format!("could not read {}: {error}", path.display())],
                recovered: false,
                from_file: false,
            };
        }
    };

    match parse(&text) {
        Ok(config) => Loaded {
            notices: validate(&config),
            config,
            recovered: false,
            from_file: true,
        },
        Err(error @ ConfigError::FutureVersion { .. }) => Loaded {
            config: QuickMainConfig::default(),
            notices: vec![format!("{error}; the file was left as it is")],
            recovered: false,
            from_file: false,
        },
        Err(error) => {
            let backup = backup_corrupted(path);
            let mut notices = vec![format!("{error}")];
            match backup {
                Ok(backup) => {
                    notices.push(format!("the damaged file was kept as {}", backup.display()))
                }
                Err(error) => notices.push(format!(
                    "the damaged file could not be moved aside: {error}"
                )),
            }
            Loaded {
                config: QuickMainConfig::default(),
                notices,
                recovered: true,
                from_file: false,
            }
        }
    }
}

/// Reads `text` into a menu, without touching the disk.
///
/// Fields the file leaves out take their documented defaults, so a menu can be
/// written by hand with only the parts that matter.
pub fn parse(text: &str) -> Result<QuickMainConfig, ConfigError> {
    let mut config: QuickMainConfig =
        toml::from_str(text).map_err(|error| ConfigError::Parse(error.to_string()))?;
    // A blank list entry is a stray comma, not a program: drop it once here so
    // the matcher and the editor never see one.
    config
        .blocked_programs
        .retain(|program| !program.trim().is_empty());
    if config.version > CURRENT_VERSION {
        return Err(ConfigError::FutureVersion {
            found: config.version,
        });
    }
    Ok(config)
}

/// How many previous versions of the menu are kept (§11.8): five copies,
/// `.bak` being the newest and `.bak5` the oldest.
pub const BACKUP_COPIES: usize = 5;

/// Writes `config` to `path`, keeping the previous versions as backups (§11.8).
///
/// The write goes to a sibling temporary file that is then renamed over the
/// target: a crash cannot leave half a menu behind, which a direct write can.
pub fn save(path: &Path, config: &QuickMainConfig) -> Result<(), ConfigError> {
    let text = to_toml(config)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| ConfigError::Write(error.to_string()))?;
    }
    if path.exists() {
        rotate_backups(path);
        let backup = path.with_extension("toml.bak");
        std::fs::copy(path, &backup).map_err(|error| ConfigError::Write(error.to_string()))?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text).map_err(|error| ConfigError::Write(error.to_string()))?;
    std::fs::rename(&temporary, path).map_err(|error| ConfigError::Write(error.to_string()))
}

/// Slides the backups one slot older, dropping the last (§11.8).
///
/// `.bak` is the newest copy, `.bak2` the one before it, and so on. Nothing here
/// is important enough to fail a save over, so a missing slot is skipped and a
/// refused move is logged.
fn rotate_backups(path: &Path) {
    let oldest = path.with_extension(format!("toml.bak{BACKUP_COPIES}"));
    if oldest.exists()
        && let Err(error) = std::fs::remove_file(&oldest)
    {
        tracing::warn!("could not drop the oldest quick menu backup: {error}");
    }
    for index in (2..BACKUP_COPIES).rev() {
        let from = path.with_extension(format!("toml.bak{index}"));
        if !from.exists() {
            continue;
        }
        let to = path.with_extension(format!("toml.bak{}", index + 1));
        if let Err(error) = std::fs::rename(&from, &to) {
            tracing::warn!("could not move a quick menu backup: {error}");
        }
    }
    let newest = path.with_extension("toml.bak");
    if newest.exists()
        && let Err(error) = std::fs::rename(&newest, path.with_extension("toml.bak2"))
    {
        tracing::warn!("could not move the newest quick menu backup: {error}");
    }
}

/// `config` as the text of `quickmain.toml`.
pub fn to_toml(config: &QuickMainConfig) -> Result<String, ConfigError> {
    toml::to_string_pretty(config).map_err(|error| ConfigError::Write(error.to_string()))
}

/// Writes `config` to `path` as an export (§11.8).
///
/// No backup and no temporary file: the target is a file the user just picked,
/// so there is nothing of theirs to protect, and a half-written export is only a
/// file to delete.
pub fn export_to(path: &Path, config: &QuickMainConfig) -> Result<(), ConfigError> {
    let text = to_toml(config)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| ConfigError::Write(error.to_string()))?;
    }
    std::fs::write(path, text).map_err(|error| ConfigError::Write(error.to_string()))
}

/// Reads a menu from another file for §11.8's import.
///
/// Unlike [`load`], a file that cannot be read is reported and left alone: it is
/// not this program's file to move aside.
pub fn read_import(path: &Path) -> Result<QuickMainConfig, ConfigError> {
    let text =
        std::fs::read_to_string(path).map_err(|error| ConfigError::Parse(error.to_string()))?;
    parse(&text)
}

/// The menu a fresh installation starts with.
///
/// Three entries rather than none: an empty menu tells a first-time user nothing
/// about what the feature does, and every one of these commands is on every
/// Windows machine (`%SystemRoot%` is where the shell and Notepad live). The
/// paths are written as variables so the file also demonstrates §4.4.
pub const STARTER_MENU: &str = r#"version = 1
global_hotkey = "Alt+G"
# 热键作用范围: "global" = 任何程序在前台都响应; "app" = 只有 LumaFiles 在前台时响应
hotkey_scope = "app"
# 切到 "global" 后,这个列表才生效: 这些程序在前台时热键不响应
# (进程名, 可省略 .exe; 也可写完整路径)
# blocked_programs = ["game.exe"]
popup_position = "cursor"

# QuickMain 快捷菜单:每次按下热键都会重新读取本文件,改完再按一次即可生效。
# 字段说明见 docs/QuickMain-设计文档.md 第 6 章;%S 是选中项,%P 是所在目录。
# 主热键 global_hotkey 打开整棵菜单;分类上的 hotkey 让它成为第二组入口。
# 不需要的条目直接删掉即可,整个文件删掉会重新生成本示例。

[[category]]
id = "cat-open"
type = "category"
name = "打开方式"
icon = "open"
sort_order = 0

  [[category.children]]
  id = "cmd-notepad"
  type = "command"
  name = "用记事本打开"
  program = "%SystemRoot%\\System32\\notepad.exe"
  args = "%S"
  scope = "file"
  multi_select = "foreach"
  hotkey_local = "n"

  [[category.children]]
  id = "cmd-reveal"
  type = "command"
  name = "在资源管理器中显示"
  program = "%SystemRoot%\\explorer.exe"
  args = "/select,%S"
  scope = "file"
  multi_select = "foreach"
  hotkey_local = "r"

[[category]]
id = "cat-folder"
type = "category"
name = "当前目录"
icon = "folder"
sort_order = 1
# 分类可以有自己的全局热键:按 Alt+H 直接以「当前目录」为根打开菜单。
hotkey = "Alt+H"

  [[category.children]]
  id = "cmd-terminal"
  type = "command"
  name = "在此处打开命令行"
  program = "%SystemRoot%\\System32\\cmd.exe"
  args = "/k cd /d %P"
  scope = "any"
  multi_select = "disabled"
  hotkey_local = "t"
"#;

/// Writes [`STARTER_MENU`] when `path` does not exist yet.
///
/// Returns whether a file was written. Failure is not fatal to the feature — an
/// unwritable configuration folder leaves the menu empty, which is the same
/// state as a hand-written file with no entries.
pub fn ensure_exists(path: &Path) -> std::io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, STARTER_MENU)?;
    Ok(true)
}

/// Moves a file that could not be parsed aside, and reports where it went.
fn backup_corrupted(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let backup = path.with_extension(format!("toml.corrupted-{stamp}"));
    std::fs::rename(path, &backup)?;
    Ok(backup)
}

/// Everything wrong with `config` that the menu can still open around.
///
/// These are warnings, not errors: a node that cannot run is greyed out, and the
/// rest of the menu stays usable.
#[must_use]
pub fn validate(config: &QuickMainConfig) -> Vec<String> {
    let mut notices = Vec::new();
    if config.global_hotkey.trim().is_empty() {
        notices.push(
            "the global hotkey is empty, so the menu can only be opened \
                      from the settings page"
                .to_string(),
        );
    }
    check_level(&config.menu, &mut notices, 0);

    // The blocked list is only consulted by the OS-registered chord: an in-app
    // chord already requires LumaFiles to be the front window. Saying so beats
    // leaving a list that looks active but is not.
    if config.hotkey_scope == HotkeyScope::App && !config.blocked_programs.is_empty() {
        notices.push("hotkey_scope = \"app\" 时 blocked_programs 不生效".to_string());
    }

    // Chords have to be unique across the whole menu: two groups on one chord
    // would fight over which one opens.
    let mut chords: Vec<String> = vec![config.global_hotkey.trim().to_ascii_lowercase()];
    for (_trail, hotkey) in config.hotkey_bindings() {
        let key = hotkey.trim().to_ascii_lowercase();
        if chords.contains(&key) {
            notices.push(format!("the hotkey {hotkey:?} is used more than once"));
        } else {
            chords.push(key);
        }
    }
    notices
}

fn check_level(nodes: &[MenuNode], notices: &mut Vec<String>, depth: usize) {
    let mut ids: Vec<&str> = Vec::new();
    let mut keys: Vec<(char, &str)> = Vec::new();
    for node in nodes {
        let label = if node.name.trim().is_empty() {
            "(unnamed)"
        } else {
            node.name.as_str()
        };
        if !node.id.trim().is_empty() {
            if ids.contains(&node.id.as_str()) {
                notices.push(format!("the id {:?} is used twice", node.id));
            } else {
                ids.push(&node.id);
            }
        }
        match node.kind {
            NodeKind::Command => {
                if node
                    .program
                    .as_deref()
                    .is_none_or(|program| program.trim().is_empty())
                {
                    notices.push(format!("the command {label:?} has no program"));
                }
                if node
                    .hotkey
                    .as_deref()
                    .is_some_and(|hotkey| !hotkey.trim().is_empty())
                {
                    notices.push(format!(
                        "the command {label:?} names a global hotkey, which only a category can use"
                    ));
                }
            }
            NodeKind::Category => {
                if node
                    .hotkey_local
                    .as_deref()
                    .is_some_and(|key| !key.trim().is_empty())
                    && node.local_key().is_none()
                {
                    notices.push(format!(
                        "the category {label:?} has a key that is not a single character"
                    ));
                }
            }
        }
        if let Some(key) = node.local_key() {
            match keys.iter().find(|(taken, _)| *taken == key) {
                Some((_, owner)) => notices.push(format!(
                    "the key {key} is used by both {owner:?} and {label:?}"
                )),
                None => keys.push((key, label)),
            }
        }
        if node.children.is_empty() {
            continue;
        }
        if node.kind == NodeKind::Command {
            notices.push(format!(
                "the command {label:?} has children, which a command cannot show"
            ));
        }
        check_level(&node.children, notices, depth + 1);
    }
    if depth == 5 {
        notices.push(format!(
            "the menu is {depth} levels deep; consider splitting it"
        ));
    }
}

#[cfg(test)]
// Tests build menus and files by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A directory under the workspace's own `target` folder.
    ///
    /// The test process can always write there; `%TEMP%` is occasionally locked
    /// down on a developer machine, which would make these tests fail for a
    /// reason that has nothing to do with the menu.
    fn scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/quickmain-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the scratch directory should be made");
        directory
    }

    const SAMPLE: &str = r#"
version = 1
global_hotkey = "Alt+G"
popup_position = "cursor"

[[category]]
id = "cat-format-convert"
type = "category"
name = "A. 格式转换"
icon = "convert"

  [[category.children]]
  id = "cmd-mov2mp4"
  type = "command"
  name = "1. mov 转 mp4"
  program = "%LumaFiles%\\tools\\ffmpeg.exe"
  args = "-i %S -c:v libx264 -c:a aac \"%P\\%N.mp4\""
  cwd = "%LumaFiles%\\tools"
  run_mode = "hidden"
  scope = "file"
  extensions = [".mov"]
  multi_select = "foreach"
  hotkey_local = "1"

[[category]]
id = "cat-image-convert"
type = "category"
name = "B. 图片转换"
hotkey_local = "b"
"#;

    #[test]
    fn a_menu_is_read_with_the_documents_field_names() {
        let config = parse(SAMPLE).expect("the sample menu parses");
        assert_eq!(config.version, 1);
        assert_eq!(config.global_hotkey, "Alt+G");
        assert_eq!(config.popup_position, PopupPosition::Cursor);
        assert_eq!(config.menu.len(), 2);
        let convert = &config.menu[0];
        assert_eq!(convert.kind, NodeKind::Category);
        assert_eq!(convert.children.len(), 1);
        let command = &convert.children[0];
        assert_eq!(command.kind, NodeKind::Command);
        assert_eq!(command.run_mode, RunMode::Hidden);
        assert_eq!(command.scope, Scope::File);
        assert_eq!(command.multi_select, MultiSelect::Foreach);
        assert_eq!(
            command.extensions.as_deref(),
            Some([".mov".to_string()].as_slice())
        );
        assert_eq!(command.local_key(), Some('1'));
        assert_eq!(config.menu[1].local_key(), Some('b'));
    }

    #[test]
    fn the_document_example_survives_a_round_trip() {
        let config = parse(SAMPLE).expect("the sample menu parses");
        let text = to_toml(&config).expect("the menu writes");
        let again = parse(&text).expect("what was written is read back");
        assert_eq!(config, again);
    }

    #[test]
    fn the_defaults_fill_in_a_minimal_file() {
        let config = parse("[[category]]\ntype = \"category\"\nname = \"x\"\n").expect("minimal");
        assert_eq!(config.version, 0, "no version is written as the oldest one");
        assert_eq!(config.global_hotkey, "Alt+G");
        assert_eq!(config.popup_position, PopupPosition::Cursor);
        assert_eq!(config.menu[0].run_mode, RunMode::Normal);
        assert_eq!(config.menu[0].children.len(), 0);
    }

    #[test]
    fn a_file_from_a_newer_build_is_refused_not_read() {
        let error = parse("version = 99\n").expect_err("a newer version is not read");
        assert_eq!(error, ConfigError::FutureVersion { found: 99 });
    }

    #[test]
    fn a_syntax_error_names_the_file_it_could_not_read() {
        let directory = scratch("corrupted");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, "[[category]\ntype = ").expect("the damaged file is written");

        let loaded = load(&path);
        assert!(loaded.recovered);
        assert!(!path.exists(), "the damaged file is moved aside");
        assert_eq!(loaded.config, QuickMainConfig::default());
        let backups: Vec<PathBuf> = std::fs::read_dir(&directory)
            .expect("the directory lists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains(".corrupted-"))
            })
            .collect();
        assert_eq!(backups.len(), 1, "the damaged file is kept");
    }

    #[test]
    fn a_missing_file_is_the_default_menu_and_nothing_else() {
        let directory = scratch("missing");
        let loaded = load(&directory.join("quickmain.toml"));
        assert!(!loaded.recovered);
        assert!(!loaded.from_file);
        assert!(loaded.notices.is_empty());
        assert_eq!(loaded.config, QuickMainConfig::default());
    }

    #[test]
    fn saving_keeps_the_previous_file_as_a_backup() {
        let directory = scratch("backup");
        let path = directory.join("quickmain.toml");
        let first = QuickMainConfig::default();
        save(&path, &first).expect("the first save");
        let second = QuickMainConfig {
            global_hotkey: "Ctrl+Alt+M".to_string(),
            ..QuickMainConfig::default()
        };
        save(&path, &second).expect("the second save");
        let backup = path.with_extension("toml.bak");
        assert_eq!(
            std::fs::read_to_string(&backup).expect("the backup is there"),
            to_toml(&first).expect("the first menu writes")
        );
        assert_eq!(load(&path).config.global_hotkey, "Ctrl+Alt+M");

        // A third save slides the previous ones one slot older, so the file a
        // user wants back is still there after an edit they regret (§11.8).
        let third = QuickMainConfig {
            global_hotkey: "Ctrl+Alt+N".to_string(),
            ..QuickMainConfig::default()
        };
        save(&path, &third).expect("the third save");
        assert_eq!(
            std::fs::read_to_string(&backup).expect("the newest backup"),
            to_toml(&second).expect("the second menu writes")
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("toml.bak2"))
                .expect("the backup before it"),
            to_toml(&first).expect("the first menu writes")
        );

        let leftovers: Vec<PathBuf> = std::fs::read_dir(&directory)
            .expect("the directory lists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "tmp"))
            .collect();
        assert!(leftovers.is_empty(), "the temporary file is renamed away");
    }

    #[test]
    fn a_command_without_a_program_is_reported() {
        let config = parse("[[category]]\ntype = \"command\"\nname = \"x\"\n").expect("minimal");
        let notices = validate(&config);
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("has no program")),
            "{notices:?}"
        );
    }

    #[test]
    fn a_key_used_twice_in_one_level_is_reported() {
        let config = parse(
            r#"
[[category]]
type = "category"
name = "a"
hotkey_local = "1"
[[category]]
type = "category"
name = "b"
hotkey_local = "1"
"#,
        )
        .expect("minimal");
        let notices = validate(&config);
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("is used by both")),
            "{notices:?}"
        );
    }

    /// Every command in `nodes` and below it.
    fn commands(nodes: &[MenuNode]) -> usize {
        nodes
            .iter()
            .map(|node| match node.kind {
                NodeKind::Command => 1,
                NodeKind::Category => commands(&node.children),
            })
            .sum()
    }

    #[test]
    fn a_fresh_install_gets_a_menu_that_is_already_usable() {
        let directory = scratch("starter");
        let path = directory.join("quickmain.toml");
        if path.exists() {
            std::fs::remove_file(&path).expect("the scratch file should be cleared");
        }

        assert!(
            ensure_exists(&path).expect("the starter menu should be written"),
            "a missing file is the case the starter menu is for"
        );
        assert!(
            !ensure_exists(&path).expect("the second call should be a no-op"),
            "an existing menu must never be overwritten"
        );

        let loaded = load(&path);
        assert!(!loaded.recovered);
        assert!(loaded.from_file);
        let notices = validate(&loaded.config);
        assert!(notices.is_empty(), "{notices:?}");
        assert!(loaded.config.menu.len() >= 2, "the starter has categories");
        assert!(
            commands(&loaded.config.menu) >= 3,
            "the starter should offer something to run"
        );
    }

    #[test]
    fn an_export_can_be_imported_back_unchanged() {
        let directory = scratch("export-roundtrip");
        let source = directory.join("quickmain.toml");
        if source.exists() {
            std::fs::remove_file(&source).expect("the scratch file should be cleared");
        }
        ensure_exists(&source).expect("the starter menu should be written");
        let config = load(&source).config;
        let export = directory.join("export.toml");

        export_to(&export, &config).expect("the export should be written");
        let imported = read_import(&export).expect("the export should be read back");
        assert_eq!(imported, config, "an export is the menu, in another file");
    }

    #[test]
    fn an_import_that_cannot_be_read_is_reported_not_moved() {
        let directory = scratch("import-broken");
        let path = directory.join("broken.toml");
        std::fs::write(&path, "this is not a menu ==\n").expect("the fixture should be written");

        let error = read_import(&path).expect_err("a broken import is an error");
        assert!(matches!(error, ConfigError::Parse(_)), "{error:?}");
        assert!(
            path.exists(),
            "another program's file is not ours to move aside"
        );
    }

    #[test]
    fn a_category_can_own_a_second_hotkey() {
        let config = parse(
            r#"
global_hotkey = "Alt+J"

[[category]]
type = "category"
name = "格式转换"
hotkey = "Alt+G"

[[category]]
type = "category"
name = "图片处理"
hotkey = "Alt+H"
"#,
        )
        .expect("two groups parse");
        assert_eq!(
            config.hotkey_bindings(),
            vec![
                (vec![0], "Alt+G".to_string()),
                (vec![1], "Alt+H".to_string()),
            ]
        );
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));

        // The same chord twice is the one thing to refuse.
        let duplicated = parse(
            r#"
global_hotkey = "Alt+G"
[[category]]
type = "category"
name = "a"
hotkey = "alt+g"
"#,
        )
        .expect("the file still parses");
        assert!(
            validate(&duplicated)
                .iter()
                .any(|notice| notice.contains("is used more than once")),
            "{:?}",
            validate(&duplicated)
        );
    }

    #[test]
    fn a_command_cannot_own_a_global_hotkey() {
        let config = parse(
            r#"
[[category]]
type = "command"
name = "x"
program = "notepad.exe"
hotkey = "Alt+H"
"#,
        )
        .expect("the file parses");
        assert!(
            validate(&config)
                .iter()
                .any(|notice| notice.contains("only a category can use")),
            "{:?}",
            validate(&config)
        );
    }

    #[test]
    fn a_nested_trail_names_a_node() {
        let config = parse(SAMPLE).expect("the sample menu parses");
        assert_eq!(config.level(&[]).len(), 2);
        assert_eq!(config.level(&[0]).len(), 1);
        assert_eq!(
            config.node_at(&[0, 0]).map(|node| node.name.as_str()),
            Some("1. mov 转 mp4")
        );
        assert!(config.level(&[9]).is_empty());
        assert!(config.node_at(&[0, 9]).is_none());
    }

    #[test]
    fn the_default_scope_is_in_app_with_no_blocked_programs() {
        let config = QuickMainConfig::default();
        assert_eq!(config.hotkey_scope, HotkeyScope::App);
        assert!(config.blocked_programs.is_empty());
    }

    #[test]
    fn the_scope_and_blocked_programs_are_read_and_written_back() {
        let config = parse(
            r#"
global_hotkey = "Alt+G"
hotkey_scope = "app"
blocked_programs = ["game.exe", " C:\\Games\\steam.exe ", ""]
"#,
        )
        .expect("the file parses");
        assert_eq!(config.hotkey_scope, HotkeyScope::App);
        assert_eq!(
            config.blocked_programs,
            vec!["game.exe".to_string(), " C:\\Games\\steam.exe ".to_string(),],
            "a blank entry is dropped, the rest is kept as written"
        );

        let text = to_toml(&config).expect("the menu writes");
        assert!(text.contains("hotkey_scope = \"app\""), "{text}");
        assert_eq!(parse(&text).expect("what was written reads back"), config);
    }

    #[test]
    fn the_blocked_program_field_parses_its_list() {
        assert_eq!(
            parse_program_list(" game.exe, C:\\Games\\steam.exe; vlc\ngame.exe ,, "),
            vec![
                "game.exe".to_string(),
                "C:\\Games\\steam.exe".to_string(),
                "vlc".to_string(),
            ],
            "separators, empty entries and repeats are folded"
        );
    }

    #[test]
    fn a_blocked_program_matches_by_file_name_with_optional_exe() {
        let blocked = vec![
            "game.exe".to_string(),
            "C:\\Program Files\\Adobe\\Photoshop.exe".to_string(),
            "vlc".to_string(),
            "  ".to_string(),
        ];
        assert!(program_is_blocked(&blocked, "game.exe"));
        assert!(program_is_blocked(&blocked, "GAME.EXE"), "case-insensitive");
        assert!(program_is_blocked(&blocked, "photoshop.exe"), "path entry");
        assert!(
            program_is_blocked(&blocked, "vlc.exe"),
            "entry without .exe"
        );
        assert!(program_is_blocked(&blocked, "game"), "program without .exe");
        assert!(!program_is_blocked(&blocked, "notepad.exe"));
        assert!(!program_is_blocked(&[], "game.exe"));
        assert!(
            !program_is_blocked(&blocked, ""),
            "a blank name is never blocked"
        );
    }

    #[test]
    fn the_blocked_list_is_reported_only_under_the_app_scope() {
        let app = QuickMainConfig {
            hotkey_scope: HotkeyScope::App,
            blocked_programs: vec!["game.exe".to_string()],
            ..QuickMainConfig::default()
        };
        assert!(
            validate(&app)
                .iter()
                .any(|notice| notice.contains("blocked_programs")),
            "{:?}",
            validate(&app)
        );
        let global = QuickMainConfig {
            hotkey_scope: HotkeyScope::Global,
            blocked_programs: vec!["game.exe".to_string()],
            ..QuickMainConfig::default()
        };
        assert!(
            validate(&global)
                .iter()
                .all(|notice| !notice.contains("blocked_programs")),
            "{:?}",
            validate(&global)
        );
    }

    #[test]
    fn the_chord_matcher_reads_the_config_spelling() {
        let alt_g = Keystroke::parse("alt-g").expect("a keystroke parses");
        assert!(chord_matches("Alt+G", &alt_g));
        assert!(chord_matches("alt+g", &alt_g), "capitals do not matter");
        assert!(
            !chord_matches("Alt+Shift+G", &alt_g),
            "an extra modifier is a different chord"
        );
        assert!(!chord_matches("Ctrl+Alt+G", &alt_g));
        assert!(
            !chord_matches("Alt+Nope", &alt_g),
            "an unknown key matches nothing"
        );
        // Named keys carry the spellings gpui writes, plus the usual aliases.
        let space = Keystroke::parse("ctrl-shift-space").expect("a keystroke parses");
        assert!(chord_matches("Ctrl+Shift+Space", &space));
        assert!(chord_matches("ctrl+shift+space", &space));
        let enter = Keystroke::parse("alt-enter").expect("a keystroke parses");
        assert!(chord_matches("Alt+Return", &enter));
        assert!(chord_matches("Alt+ENTER", &enter));
    }

    #[test]
    fn the_root_chord_opens_the_root_and_a_category_chord_its_level() {
        let config = parse(
            r#"
global_hotkey = "Alt+G"
[[category]]
type = "category"
name = "格式转换"
hotkey = "Alt+H"
[[category]]
type = "category"
name = "图片处理"
"#,
        )
        .expect("the menu parses");
        let root = Keystroke::parse("alt-g").expect("a keystroke parses");
        assert_eq!(chord_trail(&config, &root), Some(Vec::new()));
        let group = Keystroke::parse("alt-h").expect("a keystroke parses");
        assert_eq!(chord_trail(&config, &group), Some(vec![0]));
        let unused = Keystroke::parse("alt-i").expect("a keystroke parses");
        assert_eq!(chord_trail(&config, &unused), None);
    }
}
