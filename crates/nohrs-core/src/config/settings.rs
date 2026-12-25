//! User configuration: the P1 minimal `config.toml` schema, its 4-layer
//! override/merge strategy, lenient validation, JSON Schema generation, and the
//! on-disk template.
//!
//! Parsing is deliberately forward-compatible: unknown keys and out-of-range
//! values are downgraded to warnings rather than hard errors so a single typo
//! never prevents the app from starting. The only fatal case is TOML that does
//! not parse at all, which the caller surfaces in the UI status bar while
//! falling back to [`Config::default`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use super::open_with::{AssociationRule, ForceExternalModifier, OpenWith};

/// Schema version understood by this build. Bumped only when the on-disk
/// schema changes in a way that requires migration.
pub const CURRENT_SCHEMA_VERSION: u64 = 1;

/// URL advertised in the `#:schema` header of `config.toml` so TOML-aware
/// editors can offer completion and validation.
pub const SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/CakeDev4k/prime-files/main/docs/config.schema.json";

/// The fully merged, validated configuration.
///
/// Models the P1 surface (`theme` / `ui`) plus the P2 sections: `[indexing]`,
/// `[search]`, `[launcher]`, and `[diagnostics]`. `[keybindings]` and
/// `[plugins]` are reserved here as forward-compatible drafts 鈥?their types are
/// defined and parsed leniently so files can adopt them now, but the values do
/// not drive behaviour yet (keybindings land in P3, plugins in P4; see
/// `docs/config.md` 搂2/搂5).
///
/// Only `theme`, `ui`, and `diagnostics` are consumed at runtime today. The
/// remaining sections (`keybindings`, `plugins`, `indexing`, `search`,
/// `launcher`) are accepted and validated now so files and editor completion can
/// adopt them, but editing them has no effect until the matching subsystem is
/// wired in a later phase 鈥?see the per-section notes and `docs/config.md` 搂5.
///
/// Every field is `#[serde(default)]`: the loader starts from
/// [`Config::default`] and overlays only the keys present in the file, so a
/// missing section is filled with its default rather than rejected. The
/// generated schema therefore has no `required` properties, matching the
/// loader (an empty `config.toml` is valid).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Config {
    /// On-disk schema version understood by this build.
    pub schema_version: u64,
    /// Storage mode persisted with the selected configuration profile.
    pub storage: Storage,
    /// Appearance settings.
    pub theme: Theme,
    /// Explorer / view settings.
    pub ui: Ui,
    /// Split-view and pane settings.
    pub explorer: Explorer,
    /// Compact mode: the tab row hidden until the pointer reaches it.
    pub compact: Compact,
    /// Where the sidebar, preview and terminal dock, and the tabs' layout.
    pub layout: Layout,
    /// Motion in the interface: which parts animate.
    pub animations: Animations,
    /// Automatic updates from the project's releases.
    pub updates: Updates,
    /// Keybinding overrides (draft; full support in P3). Empty means the
    /// built-in keymap is used.
    pub keybindings: Keybindings,
    /// Plugin selection (reserved; full support in P4).
    pub plugins: Plugins,
    /// Filesystem indexing strategy and exclusions.
    pub indexing: Indexing,
    /// Search backend selection.
    pub search: Search,
    /// Launcher window settings.
    pub launcher: Launcher,
    /// Diagnostics / performance-logging settings.
    pub diagnostics: Diagnostics,
    /// The space map (the treemap of what a folder weighs).
    pub space_map: SpaceMap,
    /// Unpacking archives.
    pub archive: Archive,
    /// Rules that move a folder's entries into subfolders (the organizer).
    pub organize: Organize,
    /// Which rows the right-click menus show, on each surface, and in what
    /// order.
    pub context_menu: ContextMenu,
    /// Advanced, opt-in features; each one behind its own switch
    /// (docs/LumaFiles-自动启动任务方案.md).
    pub advanced: Advanced,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            storage: Storage::default(),
            theme: Theme::default(),
            ui: Ui::default(),
            explorer: Explorer::default(),
            compact: Compact::default(),
            layout: Layout::default(),
            animations: Animations::default(),
            updates: Updates::default(),
            keybindings: Keybindings::default(),
            plugins: Plugins::default(),
            indexing: Indexing::default(),
            search: Search::default(),
            launcher: Launcher::default(),
            diagnostics: Diagnostics::default(),
            space_map: SpaceMap::default(),
            archive: Archive::default(),
            organize: Organize::default(),
            context_menu: ContextMenu::default(),
            advanced: Advanced::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
/// Settings that control where configuration files are stored.
pub struct Storage {
    /// Stores settings beside the executable in `userdata`.
    pub portable_mode: bool,
}

/// Space map (the treemap of what a folder weighs) settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SpaceMap {
    /// How tiles are coloured: by how much they weigh, or by what they hold.
    pub color: SpaceMapColor,
    /// Thresholds in gigabytes, largest first. `[10, 5, 1]` means 10 GB and up
    /// takes the first colour, 5鈥?0 GB the second, 1鈥? GB the third, and
    /// anything smaller the fourth.
    pub bands_gb: [u32; 3],
    /// One `#rrggbb` colour per band, plus the one for what is under the
    /// smallest threshold: four colours for three thresholds.
    pub colors: [String; 4],
}

impl Default for SpaceMap {
    fn default() -> Self {
        Self {
            color: SpaceMapColor::Size,
            bands_gb: [10, 5, 1],
            // Red for what is filling the drive, orange for the next two
            // steps down, green for everything that is not the problem.
            colors: [
                "#ef4444".into(),
                "#f97316".into(),
                "#fb923c".into(),
                "#22c55e".into(),
            ],
        }
    }
}

impl SpaceMap {
    /// The parsed colour of a band: `None` for a hand-edited value that is not
    /// a hex colour, so a typo leaves the palette alone.
    pub fn band_color(&self, band: usize) -> Option<u32> {
        let color = self.colors.get(band)?;
        if !is_hex_colour(color) {
            return None;
        }
        u32::from_str_radix(color.trim_start_matches('#'), 16).ok()
    }

    /// The colour a tile of `bytes` takes, as `0xrrggbb`: the first threshold
    /// it reaches, or the last colour when it is under all of them.
    pub fn color_for_bytes(&self, bytes: u64) -> Option<u32> {
        let gigabytes = bytes / (1024 * 1024 * 1024);
        let mut band = self.colors.len().saturating_sub(1);
        for (index, threshold) in self.bands_gb.iter().enumerate() {
            if gigabytes >= u64::from(*threshold) {
                band = index;
                break;
            }
        }
        self.band_color(band)
    }

    /// Whether the bands and colours can be used by the renderer: three
    /// descending gigabytes, and four hex colours.
    pub fn is_valid(&self) -> bool {
        self.bands_gb.windows(2).all(|pair| pair[0] > pair[1])
            && self.bands_gb.iter().all(|band| *band > 0)
            && (0..self.colors.len()).all(|band| self.band_color(band).is_some())
    }
}

/// What a space-map tile's colour says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpaceMapColor {
    /// How much the tile weighs: the heat map proper.
    #[default]
    Size,
    /// What the tile holds: folders, pictures, video, and the rest.
    Kind,
}

/// Settings for unpacking archives ("瑙ｅ帇鍒板悓鍚嶆枃浠跺す").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Archive {
    /// The program that unpacks an archive.
    pub tool: ArchiveTool,
}

impl Default for Archive {
    fn default() -> Self {
        // Built in: zip, 7z and the tar family are unpacked by the program
        // itself, with no tool to install. A format it cannot read (rar, iso,
        // …) falls back to HatchZip or 7-Zip when one of them is there.
        Self {
            tool: ArchiveTool::Builtin,
        }
    }
}

/// The folder organizer: rules that move a folder's entries into subfolders.
///
/// Nothing runs by itself: the settings only carry the rules, and "Organizar a
/// pasta" shows what they would do before anything moves (the preview and the
/// Apply are the explorer's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
pub struct Organize {
    /// The rules, tried in order; an entry is moved by the first that matches.
    pub rules: Vec<OrganizeRule>,
}

/// One organizer rule: conditions on a folder's entries and where matching ones
/// go. The conditions are ANDed; an empty condition does not restrict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct OrganizeRule {
    /// Shown in the preview. Optional: the rule runs unnamed too.
    pub name: String,
    /// A disabled rule stays in the file but not in any plan.
    pub enabled: bool,
    /// Extensions to match, without the dot (`jpg`, `png`). Empty matches any.
    pub extensions: Vec<String>,
    /// Part of the name that must appear (case-insensitive). Empty matches any.
    pub name_contains: String,
    /// Smallest entry that matches, in KiB; 0 = no lower bound.
    pub min_size_kib: u64,
    /// Largest entry that matches, in KiB; 0 = no upper bound.
    pub max_size_kib: u64,
    /// Only entries at least this many days old; 0 = any age.
    pub older_than_days: u64,
    /// Folder the matching entries are moved into, relative to the folder being
    /// organized. `{ext}`, `{year}`, `{month}` and `{kind}` expand; e.g.
    /// `{ext}` or `{year}/{month}`. Empty would rename onto themselves, so the
    /// rule is ignored.
    pub into: String,
}

impl Default for OrganizeRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            extensions: Vec::new(),
            name_contains: String::new(),
            min_size_kib: 0,
            max_size_kib: 0,
            older_than_days: 0,
            into: String::new(),
        }
    }
}

/// The program that unpacks an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveTool {
    /// Unpacked by the program itself (Rust); external tools stay the fallback
    /// for the formats it cannot read.
    #[default]
    Builtin,
    /// The HatchZip bundled in `tools\HatchZip`.
    HatchZip,
    /// The 7-Zip installed on the machine.
    SevenZip,
}

impl ArchiveTool {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::HatchZip => "hatchzip",
            Self::SevenZip => "sevenzip",
        }
    }

    /// Reads an `archive.tool` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "builtin" => Some(Self::Builtin),
            "hatchzip" => Some(Self::HatchZip),
            "sevenzip" => Some(Self::SevenZip),
            _ => None,
        }
    }
}

impl SpaceMapColor {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Kind => "kind",
        }
    }

    /// Reads a `space_map.color` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "size" => Some(Self::Size),
            "kind" => Some(Self::Kind),
            _ => None,
        }
    }
}

/// Appearance settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Theme {
    /// Light/dark selection, or following the OS.
    pub mode: ThemeMode,
    /// Accent colour: one of the named colours the settings page offers
    /// (`orange`, `blue`, `teal`, `green`, `purple`, `pink`, `red`) or a
    /// `#rrggbb` hex string. Anything else falls back to orange.
    pub accent: String,
    /// Background of the content areas as a `#rrggbb` hex string; empty keeps
    /// the palette's own. The text and the surfaces around it (hover, borders,
    /// chrome) are shaded from it, on whichever side of it reads.
    pub background: String,
    /// A theme file to read on top of these values: `mode`, `accent` and
    /// `background` in it win, so one file can carry a whole look. Relative
    /// paths are resolved against the folder of the config file. Empty uses the
    /// values above alone.
    pub file: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Dark,
            accent: "orange".to_string(),
            background: String::new(),
            file: String::new(),
        }
    }
}

/// Explorer / view settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Ui {
    /// Custom title shown in the main window title bar; empty uses the product name.
    pub app_name: String,
    /// Interface language: `"auto"` follows the Windows regional format
    /// (then the country), or one of `"pt-BR"`, `"en"`, `"es"`, `"fr"`, `"de"`,
    /// `"it"`, `"ru"`, `"ja"`, `"zh-CN"`.
    pub language: String,
    /// Column the listing is sorted by on load.
    pub default_sort: SortOrder,
    /// Whether that default runs from Z to A, largest or newest first.
    pub default_sort_descending: bool,
    /// Whether dotfiles are shown in listings.
    pub show_hidden: bool,
    /// Whether the sidebar starts with the Windows Quick access section (the
    /// folders pinned and found frequent in Explorer).
    pub show_quick_access: bool,
    /// Identifier of the icon pack used to render entries.
    pub icon_pack: String,
    /// Font family of the whole interface, by its installed name
    /// (`Microsoft YaHei UI`); empty keeps the system's own.
    pub font_family: String,
    /// Most lines a name takes under an icon in the icons view, the last
    /// one ending in "鈥? when the name needs more; 0 = no limit.
    pub name_lines: u32,
    /// How smoothly the mouse wheel scrolls the listing, 0..=100: 0 moves
    /// in steps, 100 glides for longest.
    pub scroll_smoothness: u32,
    /// Whether the column headings stay on top of the listing while its rows
    /// scroll.
    pub fixed_header: bool,
    /// A canonical Shell property (`System.DateCreated`,
    /// `System.Video.FrameWidth`, …) shown as one extra column; empty hides it.
    pub property_column: String,
    /// Several canonical Shell properties, one column each. When set it wins
    /// over `property_column`.
    pub property_columns: Vec<String>,
    /// Content plugin fields shown as extra columns, as `"<plugin-id>:<field
    /// name>"` (for example `"dirsizecalc:Size"`); empty = none. Only fields
    /// of enabled content plugins in `plugins.toml` give values.
    pub plugin_columns: Vec<String>,
    /// How tall a row of the Details list is.
    pub list_row_height: ListRowHeight,
    /// Whether alternating rows of the Details list get a faint background.
    pub zebra_rows: bool,
    /// Whether the selected rows get an outline in the accent colour.
    pub selection_outline: bool,
    /// What a double click on the Details list's empty space does.
    pub double_click_empty: DoubleClickEmpty,
    /// Whether files show a badge for their cloud sync state (OneDrive and
    /// cloud providers that use the same file attributes).
    pub show_sync_status: bool,
    /// Whether files show a badge for their Git or SVN state.
    pub show_vcs_status: bool,
    /// How names are compared when the listing is sorted.
    pub sort_method: SortMethod,
    /// Folders sorted by name even when the listing is sorted by date or size.
    pub folders_sort_by_name: bool,
    /// Names and globs the listing never shows (system files and the like).
    pub ignore_list: Vec<String>,
    /// Widest a column of the Details table may be made, in pixels; 0 = no
    /// limit.
    pub max_column_width: u32,
    /// Which icons the listing draws for its entries.
    pub icon_mode: IconMode,
    /// Dragging with the mouse with the left button copies the files instead
    /// of moving them. Off by default: Explorer's same-drive-moves /
    /// cross-drive-copies rule applies; on makes every plain drop copy. Shift
    /// always moves (cuts) and Ctrl always copies.
    pub drag_copies: bool,
    /// A permanent delete asks before it runs; false deletes at once.
    pub confirm_permanent_delete: bool,
    /// Where the Ctrl+D directory menu opens.
    pub directory_menu_position: DirectoryMenuPosition,
    /// Whether sound files show their waveform instead of their icon in the
    /// icons view.
    pub audio_waveforms: bool,
    /// Whether a video or sound starts playing as soon as the preview opens it.
    pub preview_autoplay: bool,
    /// Whether the welcome screen was gone through; false shows it on start.
    pub welcome_done: bool,
    /// Whether resting the mouse on a sound file in the listing plays it.
    pub hover_audio: bool,
    /// How long the mouse rests on a sound file before it plays, in ms.
    pub hover_audio_delay_ms: u32,
    /// Whether closing the window keeps LumaFiles in the tray, with copies and
    /// other work still running, instead of quitting.
    pub close_to_tray: bool,
    /// When the tray icon is shown.
    pub tray_icon: TrayIcon,
    /// Ordered file-name glob rules and their text colours; the first match wins.
    pub file_type_colors: Vec<FileTypeColorRule>,
}

/// A filename pattern and its configured display colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct FileTypeColorRule {
    /// Case-insensitive filename globs such as `*.rs;*.toml` or `README*`.
    pub pattern: String,
    /// Six-digit hexadecimal colour such as `#ff8800`.
    pub color: String,
}

impl Default for FileTypeColorRule {
    fn default() -> Self {
        Self {
            pattern: "*.txt".into(),
            color: "#65a30d".into(),
        }
    }
}

impl FileTypeColorRule {
    /// Whether the pattern and colour can be used by the renderer.
    pub fn is_valid(&self) -> bool {
        valid_file_type_pattern(&self.pattern) && is_hex_colour(&self.color)
    }

    /// Returns the parsed RGB colour if this rule is valid and matches.
    pub fn color_for(&self, file_name: &str) -> Option<u32> {
        if !self.is_valid() {
            return None;
        }
        let color = u32::from_str_radix(self.color.trim_start_matches('#'), 16).ok()?;
        self.pattern
            .split(';')
            .map(str::trim)
            .any(|pattern| wildcard_matches(pattern, file_name))
            .then_some(color)
    }
}

fn valid_file_type_pattern(pattern: &str) -> bool {
    pattern.split(';').all(|pattern| {
        let pattern = pattern.trim();
        !pattern.is_empty()
            && !pattern
                .chars()
                .any(|character| matches!(character, '/' | '\\'))
    })
}

fn wildcard_matches(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let value: Vec<char> = value.to_lowercase().chars().collect();
    let (mut p, mut v, mut star, mut retry) = (0, 0, None, 0);
    while v < value.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            retry = v;
        } else if let Some(star_index) = star {
            retry += 1;
            v = retry;
            p = star_index + 1;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            app_name: String::new(),
            language: "zh-CN".to_string(),
            default_sort: SortOrder::Name,
            default_sort_descending: false,
            show_hidden: false,
            show_quick_access: true,
            icon_pack: "default".to_string(),
            font_family: String::new(),
            name_lines: 0,
            scroll_smoothness: 50,
            fixed_header: true,
            property_column: String::new(),
            property_columns: Vec::new(),
            plugin_columns: Vec::new(),
            list_row_height: ListRowHeight::Standard,
            zebra_rows: false,
            selection_outline: false,
            double_click_empty: DoubleClickEmpty::None,
            show_sync_status: false,
            show_vcs_status: false,
            sort_method: SortMethod::LocaleNumeric,
            folders_sort_by_name: false,
            ignore_list: default_ignore_list(),
            max_column_width: 0,
            icon_mode: IconMode::Associated,
            drag_copies: false,
            confirm_permanent_delete: true,
            directory_menu_position: DirectoryMenuPosition::Cursor,
            audio_waveforms: false,
            preview_autoplay: false,
            welcome_done: false,
            hover_audio: true,
            hover_audio_delay_ms: 400,
            close_to_tray: false,
            tray_icon: TrayIcon::Always,
            file_type_colors: Vec::new(),
        }
    }
}

impl Ui {
    /// Gets the colour for the first matching filename rule.
    pub fn file_type_color(&self, file_name: &str) -> Option<u32> {
        self.file_type_colors
            .iter()
            .find_map(|rule| rule.color_for(file_name))
    }
}

/// Whether the ignore list `patterns` hides `name`: an entry of the list is
/// either an exact name (compared without case, as Windows compares them) or,
/// with `*` or `?`, a glob over the whole name.
pub fn name_is_ignored(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return false;
        }
        if pattern.contains(['*', '?']) {
            wildcard_matches(pattern, name)
        } else {
            pattern.eq_ignore_ascii_case(name)
        }
    })
}

/// Split-view and pane settings (see `docs/explorer-essentials.md` 搂3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Explorer {
    /// Orientation a fresh split uses unless overridden by the split shortcut.
    pub split_direction: SplitDirection,
    /// When enabled, navigating in one pane mirrors the path into the others.
    pub synced_panes: bool,
    /// When enabled, the previous session's tabs are restored on restart (搂4).
    pub restore_tabs: bool,
    /// When enabled, closing or quitting the program keeps only the active tab
    /// of each pane: every other tab is closed and not restored on the next
    /// start.
    pub close_inactive_tabs_on_exit: bool,
    /// Whether "show in folder" from other programs (Premiere's Reveal in
    /// Explorer, a browser's Show in folder) opens here instead of Explorer.
    pub reveal_from_other_apps: bool,
    /// Whether another program's standard Open/Save dialog is answered by
    /// LumaFiles: a slim jump bar under it, and a newly opened dialog moved to
    /// the folder LumaFiles shows.
    pub file_dialog_assist: bool,
    /// Whether the jump bar under other programs' dialogs is drawn.
    pub file_dialog_bar: bool,
    /// Whether a newly opened dialog goes to LumaFiles' current folder once.
    pub file_dialog_auto_jump: bool,
    /// How big the jump bar under other programs' dialogs is drawn.
    pub file_dialog_bar_size: BarSize,
    /// Path to Total Commander (`TOTALCMD64.EXE` or `TOTALCMD.EXE`), for the
    /// context menu's "open with Total Commander". Empty = look for it in the
    /// usual places.
    pub total_commander: String,
    /// KiB per second a copy, move or extract may not exceed; zero is no limit.
    /// The pause button of the progress dialog works either way.
    pub copy_speed_limit_kib: u64,
    /// Which program opens a double-clicked file, and which key forces the
    /// system default instead.
    pub open_with: OpenWith,
}

impl Default for Explorer {
    fn default() -> Self {
        Self {
            split_direction: SplitDirection::Vertical,
            synced_panes: false,
            restore_tabs: true,
            close_inactive_tabs_on_exit: false,
            reveal_from_other_apps: true,
            file_dialog_assist: true,
            file_dialog_bar: true,
            file_dialog_auto_jump: true,
            file_dialog_bar_size: BarSize::Auto,
            total_commander: String::new(),
            copy_speed_limit_kib: 0,
            open_with: OpenWith::default(),
        }
    }
}

/// Compact mode, as in Zen Browser: the chosen bars stay hidden and slide in
/// while the pointer rests at their edge of the window, leaving the listing
/// alone on screen. Off by default, so the window keeps its full chrome until
/// someone asks for less.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ContextMenu {
    /// The preset last applied; "custom" once rows were changed by hand.
    pub preset: MenuPreset,
    /// Hidden row keys of the menu on a file, on a folder and on the empty
    /// space (`["batch_rename", "space_map"]`).
    pub hidden_files: Vec<String>,
    /// The folder menu's hidden row keys.
    pub hidden_folders: Vec<String>,
    /// The empty-space menu's hidden row keys.
    pub hidden_background: Vec<String>,
    /// Row keys in the order to show them; a key left out keeps its default
    /// place after the listed ones.
    pub order_files: Vec<String>,
    /// The folder menu's row order.
    pub order_folders: Vec<String>,
    /// The empty-space menu's row order.
    pub order_background: Vec<String>,
}

impl Default for ContextMenu {
    fn default() -> Self {
        Self {
            preset: MenuPreset::Full,
            hidden_files: Vec::new(),
            hidden_folders: Vec::new(),
            hidden_background: Vec::new(),
            order_files: Vec::new(),
            order_folders: Vec::new(),
            order_background: Vec::new(),
        }
    }
}

/// The named arrangements of the right-click menus the settings page offers;
/// "custom" is what any hand-made change leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MenuPreset {
    /// Every row on every surface.
    #[default]
    Full,
    /// The common rows; the rarer ones put away.
    Standard,
    /// Only what is used every day.
    Slim,
    /// Rows hidden or moved by hand.
    Custom,
}

impl MenuPreset {
    /// Parse the `config.toml` spelling (`full`/`standard`/`slim`/`custom`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full" => Some(Self::Full),
            "standard" => Some(Self::Standard),
            "slim" => Some(Self::Slim),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    /// The `config.toml` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Standard => "standard",
            Self::Slim => "slim",
            Self::Custom => "custom",
        }
    }
}

/// Compact mode, as in Zen Browser: the chosen bars stay hidden and slide in
/// while the pointer rests at their edge of the window, leaving the listing
/// alone on screen. Off by default, so the window keeps its full chrome until
/// someone asks for less.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Compact {
    /// Whether the chosen bars hide.
    pub enabled: bool,
    /// The tab row (top edge).
    pub hide_tabs: bool,
    /// The address bar: back, forward, path, refresh, view buttons (top
    /// edge, under the tabs).
    pub hide_header: bool,
    /// The sidebar with the places (left edge).
    pub hide_sidebar: bool,
    /// The preview (right edge).
    pub hide_preview: bool,
    /// The bottom bar: filter, counts, zoom (bottom edge).
    pub hide_bottom_bar: bool,
    /// When shown, the bars float over the listing (`true`), so it does not
    /// move, or push it aside (`false`), so nothing of it is covered.
    pub overlay: bool,
    /// How long the pointer rests at an edge before its bars come, in ms.
    pub reveal_delay_ms: u32,
    /// How long the bars stay after the pointer leaves them, in ms.
    pub hide_delay_ms: u32,
    /// Length of the slide in and out, in ms; 0 = no animation.
    pub animation_ms: u32,
    /// Depth of the strip along each edge that calls its bars, in px.
    pub edge_px: u32,
    /// Width of the frame around the listing, which then sits in a card with
    /// rounded corners, as Zen's compact mode does; 0 = no frame.
    pub frame_px: u32,
}

impl Default for Compact {
    fn default() -> Self {
        Self {
            enabled: false,
            hide_tabs: true,
            hide_header: true,
            hide_sidebar: true,
            hide_preview: true,
            hide_bottom_bar: true,
            overlay: true,
            reveal_delay_ms: 100,
            hide_delay_ms: 400,
            animation_ms: 220,
            edge_px: 8,
            frame_px: 8,
        }
    }
}

/// Motion in the interface: which parts are allowed to animate.
///
/// The master switch turns every animation off at once, so a machine that
/// draws slowly (a remote desktop, an old graphics driver) can be told to
/// show each state at once instead of easing into it. The per-part switches
/// let one animation go while the others stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Animations {
    /// Master switch: off stops every animation the interface draws.
    pub enabled: bool,
    /// The press flash on a clicked tab and the highlight travelling to the
    /// new active tab.
    pub tabs: bool,
    /// How long the tab highlight takes to cross one tab, in milliseconds;
    /// a longer jump adds a little per tab, up to twice this. 100 = quick,
    /// 300 = medium, 500 = slow.
    pub tab_animation_ms: u32,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            tabs: true,
            tab_animation_ms: 100,
        }
    }
}

/// Where the window's panels sit and how the tabs are laid out. Each panel
/// docks to one side of what it accompanies: the sidebar and the preview to a
/// side of the listing, the terminal to a side of the panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Layout {
    /// The side the sidebar with the places docks to.
    pub sidebar: DockSide,
    /// The side the preview docks to.
    pub preview: DockSide,
    /// The side the terminal docks to.
    pub terminal: DockSide,
    /// Tabs in a column down the side of the window, as in Zen Browser,
    /// instead of a row along the top.
    pub vertical_tabs: bool,
    /// The side the vertical tabs run down: `left` or `right`.
    pub vertical_tabs_side: DockSide,
    /// A grip in the middle of each panel's edge that carries the panel to
    /// another side. Off by default: dragging it was not obvious, and the
    /// sides are also chosen here and from the bubbles of the listing's edges.
    pub move_grips: bool,
    /// Whether the preview panel is shown. Written whenever the preview is
    /// toggled, so a window closed with it hidden opens that way again.
    pub preview_visible: bool,
    /// Whether the sidebar with the places is shown. Written when it is
    /// toggled, so a window closed with it hidden opens that way again.
    pub sidebar_visible: bool,
    /// Width policy for horizontal tabs.
    pub tab_width_mode: TabWidthMode,
    /// Width in pixels when horizontal tabs use fixed sizing.
    pub tab_width: u32,
    /// Whether horizontal tabs show their Alt+number shortcut prefix.
    pub show_tab_numbers: bool,
    /// Longest tab title in characters (0 keeps the whole title).
    pub tab_title_limit: u32,
    /// A double click on a tab closes it.
    pub close_tab_on_double_click: bool,
    /// Reveal tab close buttons only while the pointer is over their tab.
    pub show_tab_close_on_hover: bool,
    /// Clicking a tab makes its pane the one in use.
    pub tab_click_activates_pane: bool,
    /// Folder icons before the tab titles.
    pub show_tab_icons: bool,
    /// A `*` before the title of a locked tab.
    pub asterisk_locked_tabs: bool,
    /// `D:` and the like on a tab rooted at a drive.
    pub show_drive_letter_on_tabs: bool,
    /// A new tab opens beside the current one instead of at the end.
    pub new_tab_next_to_current: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: DockSide::Left,
            preview: DockSide::Right,
            terminal: DockSide::Bottom,
            vertical_tabs: false,
            vertical_tabs_side: DockSide::Left,
            move_grips: false,
            preview_visible: true,
            sidebar_visible: true,
            tab_width_mode: TabWidthMode::Adaptive,
            tab_width: 160,
            show_tab_numbers: true,
            tab_title_limit: 15,
            close_tab_on_double_click: true,
            show_tab_close_on_hover: true,
            tab_click_activates_pane: false,
            show_tab_icons: true,
            asterisk_locked_tabs: true,
            show_drive_letter_on_tabs: true,
            new_tab_next_to_current: true,
        }
    }
}

/// Width policy used by the horizontal tab strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum TabWidthMode {
    /// Let the strip distribute tabs within a comfortable min/max band.
    #[default]
    Adaptive,
    /// Give every tab the configured [`Layout::tab_width`].
    Fixed,
}

/// A side of the area a panel docks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    /// A column on the left.
    Left,
    /// A column on the right.
    Right,
    /// A band along the top.
    Top,
    /// A band along the bottom.
    Bottom,
}

impl DockSide {
    /// Parse the `config.toml` spelling (`left`/`right`/`top`/`bottom`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    /// The `config.toml` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    /// Whether a panel on this side is a column (left or right), sized by
    /// its width, rather than a band sized by its height.
    pub fn is_column(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// Automatic updates. Only an installed copy updates itself; one run from a
/// build folder never does, whatever this says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Updates {
    /// Look for a new version when the app starts, download it in the
    /// background and install it when the app closes.
    pub automatic: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self { automatic: true }
    }
}

/// How a 2-way split arranges its panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    /// Panes side by side, separated by a vertical divider (`Cmd+\`).
    #[default]
    Vertical,
    /// Panes stacked, separated by a horizontal divider (`Cmd+Shift+\`).
    Horizontal,
}

impl SplitDirection {
    /// Parse the `config.toml` spelling (`vertical`/`horizontal`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "vertical" => Some(Self::Vertical),
            "horizontal" => Some(Self::Horizontal),
            _ => None,
        }
    }
}

/// How big the jump bar under other programs' dialogs is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BarSize {
    /// Follow the scale of the monitor the dialog is on.
    #[default]
    Auto,
    /// Slightly smaller than that scale.
    Small,
    /// Slightly larger than that scale.
    Large,
}

impl BarSize {
    /// Parse the `config.toml` spelling (`auto`/`small`/`large`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "small" => Some(Self::Small),
            "large" => Some(Self::Large),
            _ => None,
        }
    }
}

/// When the tray icon is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TrayIcon {
    /// Whenever LumaFiles runs.
    #[default]
    Always,
    /// Only while the window is hidden in the tray.
    Background,
    /// Never.
    Never,
}

impl TrayIcon {
    /// Parse the `config.toml` spelling (`always`/`background`/`never`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "always" => Some(Self::Always),
            "background" => Some(Self::Background),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// What a double click on the Details list's empty space does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DoubleClickEmpty {
    /// Nothing; the click only clears the selection.
    #[default]
    None,
    /// Goes back to the folder before this one.
    Back,
    /// Goes up to the folder holding this one.
    Up,
}

impl DoubleClickEmpty {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Back => "back",
            Self::Up => "up",
        }
    }

    /// Reads a `ui.double_click_empty` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "none" => Some(Self::None),
            "back" => Some(Self::Back),
            "up" => Some(Self::Up),
            _ => None,
        }
    }
}

/// Height of a row in the Details list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ListRowHeight {
    /// Tighter rows, so more of the folder fits on screen.
    Compact,
    /// The default.
    #[default]
    Standard,
    /// Taller rows, easier to scan.
    Relaxed,
}

impl ListRowHeight {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Relaxed => "relaxed",
        }
    }

    /// Reads a `ui.list_row_height` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "compact" => Some(Self::Compact),
            "standard" => Some(Self::Standard),
            "relaxed" => Some(Self::Relaxed),
            _ => None,
        }
    }

    /// How tall the row is drawn, in logical pixels. `Standard` is the height
    /// every row had before this setting existed.
    pub fn row_height(self) -> f32 {
        match self {
            Self::Compact => 26.0,
            Self::Standard => super::BASE_ROW_HEIGHT,
            Self::Relaxed => 40.0,
        }
    }
}

/// How names are compared when the listing is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SortMethod {
    /// By the character codes of the lowercased names.
    Lowercase,
    /// In the order the language of the system collates them.
    Locale,
    /// By the character codes of the uppercased names.
    Uppercase,
    /// Lowercased codes, with runs of digits compared as numbers (`2` before
    /// `10`).
    LowercaseNumeric,
    /// The language of the system's collation, with digit runs as numbers:
    /// the order Explorer shows.
    #[default]
    LocaleNumeric,
}

impl SortMethod {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lowercase => "lowercase",
            Self::Locale => "locale",
            Self::Uppercase => "uppercase",
            Self::LowercaseNumeric => "lowercase_numeric",
            Self::LocaleNumeric => "locale_numeric",
        }
    }

    /// Reads a `ui.sort_method` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "lowercase" => Some(Self::Lowercase),
            "locale" => Some(Self::Locale),
            "uppercase" => Some(Self::Uppercase),
            "lowercase_numeric" => Some(Self::LowercaseNumeric),
            "locale_numeric" => Some(Self::LocaleNumeric),
            _ => None,
        }
    }
}

/// Which icons the listing draws for its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IconMode {
    /// The icon the Shell gives the file (its program, its thumbnail).
    #[default]
    Associated,
    /// A plain file or folder icon for every entry: the fastest to draw.
    Standard,
    /// No icons at all.
    None,
}

impl IconMode {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Associated => "associated",
            Self::Standard => "standard",
            Self::None => "none",
        }
    }

    /// Reads a `ui.icon_mode` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "associated" => Some(Self::Associated),
            "standard" => Some(Self::Standard),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// Where the Ctrl+D directory menu opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryMenuPosition {
    /// At the pointer, as a context menu does.
    #[default]
    Cursor,
    /// At the top-left corner of the listing, where it always lands.
    ListTopLeft,
}

impl DirectoryMenuPosition {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cursor => "cursor",
            Self::ListTopLeft => "list_top_left",
        }
    }

    /// Reads a `ui.directory_menu_position` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "cursor" => Some(Self::Cursor),
            "list_top_left" => Some(Self::ListTopLeft),
            _ => None,
        }
    }
}

/// The names a fresh configuration hides from its listings: the system's own
/// bookkeeping files and folders, which even a folder showing hidden files is
/// rarely opened for.
fn default_ignore_list() -> Vec<String> {
    [
        "System Volume Information",
        "recycler",
        "pagefile.sys",
        "hiberfil.sys",
        "$RECYCLE.BIN",
        "swapfile.sys",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// Keybinding overrides (config.md 搂2, draft for P3).
///
/// A draft surface: a map of action identifier to key chord (e.g.
/// `"quit" = "ctrl-q"`). An empty map 鈥?the default 鈥?means the built-in keymap
/// is used. The action vocabulary and live re-binding are defined in P3; until
/// then values are stored and validated but not applied (hot reload is a
/// restart, config.md 搂5), so arbitrary action names are accepted without
/// warning to keep forward compatibility.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Keybindings {
    /// Action identifier 鈫?key chord. Empty means "use the built-in keymap".
    #[serde(flatten)]
    pub bindings: BTreeMap<String, String>,
}

/// Plugin selection (config.md 搂2, reserved for P4).
///
/// Type definition / reservation only: the lists are parsed and stored, but no
/// plugin host loads them yet (that lands in P4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Plugins {
    /// Built-in (first-party) plugins to enable, by id (e.g. `"git"`).
    pub core: Vec<String>,
    /// Community plugins to enable, as `user/repo` or a URL.
    pub community: Vec<String>,
}

/// Filesystem indexing settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Indexing {
    /// When the background index is built and maintained.
    pub mode: IndexingMode,
    /// Where the whole-computer name search gets its file names.
    pub source: IndexSource,
    /// Paths, globs and file masks kept out of the index.
    pub exclude: IndexingExclude,
    /// Drives whose names the whole-computer search answers from, spelled
    /// `"C:"`. Empty (the default) means every fixed drive.
    pub volumes: Vec<String>,
}

/// Where the whole-computer name search gets its file names.
///
/// The whole-computer search (`Ctrl+Shift+F`) needs every name on the drives from
/// somewhere. This app can keep that list itself, or borrow the one an
/// installed Everything (voidtools) already keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum IndexSource {
    /// Everything's own index while it is open, this app's own otherwise,
    /// decided on the first whole-computer search (the default).
    #[default]
    Auto,
    /// The index this app builds: it walks the drives, or reads the NTFS
    /// master file table through its Windows service when that is installed.
    PrimeFiles,
    /// The index of an installed Everything, read through its SDK or its own
    /// IPC window, so nothing is indexed here.
    Everything,
}

impl IndexSource {
    /// Parse the `config.toml` spelling (`auto`/`prime-files`/`everything`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "prime-files" => Some(Self::PrimeFiles),
            "everything" => Some(Self::Everything),
            _ => None,
        }
    }
}

/// When the filesystem index is built and kept up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum IndexingMode {
    /// Index on demand and keep warm while the app is in use (the default).
    #[default]
    Auto,
    /// Continuously index in the background, even while idle.
    AlwaysOn,
    /// Only index when explicitly requested.
    Manual,
}

impl IndexingMode {
    /// Parse the `config.toml` spelling (`auto`/`always-on`/`manual`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "always-on" => Some(Self::AlwaysOn),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// What the whole-computer search leaves out: the list of folders, name
/// patterns and file masks, plus the Windows attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct IndexingExclude {
    /// Whether `paths`, `globs`, `include_only` and `masks` apply at all
    /// (Everything's "Enable exclude list").
    pub enabled: bool,
    /// Leave out hidden files and folders, and everything a hidden folder
    /// holds.
    pub hidden: bool,
    /// Leave out system files and folders.
    pub system: bool,
    /// Folder paths (absolute, or relative to a drive root) left out with
    /// everything inside them.
    pub paths: Vec<String>,
    /// Name or path patterns (e.g. `*.tmp`, `*~`, `*\node_modules\*`) left
    /// out.
    pub globs: Vec<String>,
    /// File masks the search keeps (`*.pdf`, `*.docx`); empty keeps every
    /// file. Folders are never filtered by a mask.
    pub include_only: Vec<String>,
    /// File masks left out (`*.tmp`, `*.log`).
    pub masks: Vec<String>,
    /// Leave out Windows' own folders, the kinds listed in `system_sets`.
    pub system_folders: bool,
    /// Which kinds of system folders `system_folders` leaves out.
    pub system_sets: Vec<SystemFolderSet>,
}

impl Default for IndexingExclude {
    fn default() -> Self {
        Self {
            enabled: true,
            hidden: false,
            system: false,
            paths: Vec::new(),
            globs: Vec::new(),
            include_only: Vec::new(),
            masks: Vec::new(),
            system_folders: false,
            system_sets: SystemFolderSet::ALL.to_vec(),
        }
    }
}

/// A kind of Windows' own folder the whole-computer search can leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SystemFolderSet {
    /// `Windows` on every drive, the store's `WindowsApps` and the system's
    /// own `ProgramData`.
    Windows,
    /// Temporary files, and the caches programs keep beside them.
    Temp,
    /// What a Windows upgrade leaves behind: `Windows.old` and its like.
    OldWindows,
    /// What a development tool downloads into a project: `node_modules`,
    /// `.git`, `__pycache__`.
    Development,
    /// The recycle bin of each drive, and System Restore's folders.
    Restore,
    /// The component store and the installers Windows keeps: `WinSxS`,
    /// `Installer`, the update downloads.
    ComponentStore,
}

impl SystemFolderSet {
    /// Every kind, in the order the settings page lists them.
    pub const ALL: [Self; 6] = [
        Self::Windows,
        Self::Temp,
        Self::OldWindows,
        Self::Development,
        Self::Restore,
        Self::ComponentStore,
    ];

    /// Reads the `config.toml` spelling (`windows`, `temp`, `old-windows`,
    /// `development`, `restore`, `component-store`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "windows" => Some(Self::Windows),
            "temp" => Some(Self::Temp),
            "old-windows" => Some(Self::OldWindows),
            "development" => Some(Self::Development),
            "restore" => Some(Self::Restore),
            "component-store" => Some(Self::ComponentStore),
            _ => None,
        }
    }

    /// The `config.toml` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Temp => "temp",
            Self::OldWindows => "old-windows",
            Self::Development => "development",
            Self::Restore => "restore",
            Self::ComponentStore => "component-store",
        }
    }
}

/// Search: which engine answers content searches, how the standalone search
/// window behaves, and the filters its search box takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Search {
    /// Which engine answers content searches.
    pub backend: SearchBackend,
    /// Summon the standalone search window with two taps of Ctrl, in any program.
    pub double_ctrl: bool,
    /// The longest pause between those two taps, in milliseconds.
    pub double_ctrl_interval: u32,
    /// List the Start Menu's programs among the window's results.
    pub show_apps: bool,
    /// Put those programs before every file, not after the best match.
    pub apps_first: bool,
    /// Rank results whose name holds Han characters before the rest.
    pub priority_chinese: bool,
    /// Rank files with these suffixes (lowercase, without the dot) first.
    pub priority_extensions: Vec<String>,
    /// Remember the searches typed in the standalone window, for the list
    /// beside its field.
    pub history: bool,
    /// Rank the results that sit in the folders visited most first.
    pub remember_visits: bool,
    /// Show the list of filters at the left of the search window.
    pub filters_bar: bool,
    /// Keep the standalone search window above other windows.
    pub topmost: bool,
    /// The filters the search window's search box takes (`@`, then one of
    /// them), in the order its filter bar lists them.
    pub filters: Vec<SearchFilter>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            backend: SearchBackend::default(),
            double_ctrl: true,
            double_ctrl_interval: 300,
            show_apps: true,
            apps_first: false,
            priority_chinese: true,
            priority_extensions: vec!["exe".to_string(), "max".to_string(), "txt".to_string()],
            history: true,
            remember_visits: true,
            filters_bar: true,
            topmost: true,
            filters: SearchFilter::builtins(),
        }
    }
}

/// The extensions of each kind of file the whole-computer search knows: what
/// its `type:` filter names, and what the filters it ships with are spelled
/// with (docs/search-index-settings.md).
pub mod kinds {
    /// Photographs and other still images.
    pub const IMAGES: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "svg",
        "ico", "psd", "raw", "cr2", "cr3", "nef", "arw", "dng", "exr", "tga",
    ];
    /// Films and clips.
    pub const VIDEOS: &[&str] = &[
        "mp4", "mov", "mkv", "avi", "webm", "wmv", "m4v", "flv", "mpg", "mpeg", "ts", "mts",
        "m2ts", "3gp", "mxf",
    ];
    /// Music and recordings.
    pub const SOUNDS: &[&str] = &[
        "mp3", "wav", "flac", "aac", "ogg", "opus", "m4a", "wma", "aif", "aiff", "mid", "midi",
    ];
    /// Text a person reads: office files, pages, sheets.
    pub const DOCUMENTS: &[&str] = &[
        "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt",
        "md", "csv", "epub",
    ];
    /// Packed files.
    pub const ARCHIVES: &[&str] = &[
        "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "iso", "cab", "zxp",
    ];
    /// Source code and configuration.
    pub const CODE: &[&str] = &[
        "rs", "js", "mjs", "ts", "tsx", "jsx", "py", "c", "h", "cpp", "hpp", "cs", "java", "go",
        "rb", "php", "html", "css", "json", "toml", "yaml", "yml", "xml", "sh", "ps1", "bat",
        "lua", "sql", "kt", "swift",
    ];
    /// Programs and their installers.
    pub const PROGRAMS: &[&str] = &["exe", "msi", "bat", "cmd", "lnk", "appx", "msix"];
    /// The projects of the programs this app's people edit with.
    pub const PROJECTS: &[&str] = &[
        "prproj", "aep", "aepx", "mogrt", "psd", "ai", "blend", "fbx", "c4d", "drp", "veg",
        "kdenlive", "fla", "indd",
    ];
}

/// One filter of the whole-computer search, as Everything's filters are:
/// picked from `@` in the search box or in the search window's filter bar, it
/// shows as a coloured button under the field and narrows the search to what
/// `search` matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SearchFilter {
    /// What the filter bar and the button under the search box show.
    pub name: String,
    /// What the filter adds to the search, in the search box's own syntax
    /// (`ext:mp4;mov`, `folder:`, `D:\Downloads`). Empty narrows nothing.
    pub search: String,
    /// A second, shorter name the filter is typed as too, so one called 视频
    /// is reached as `#video#` from a Latin keyboard. Filters that share one
    /// are switched on together, each as an alternative of the others.
    #[serde(rename = "macro", skip_serializing_if = "Option::is_none")]
    pub macro_name: Option<String>,
    /// The colour of the filter's button in the search window, `#rrggbb`; a
    /// filter without one is painted in the accent colour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// The keys that switch the filter on in the search window, in the
    /// `config.toml` spelling (`ctrl-alt-v`); empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// Upper and lower case have to match.
    #[serde(skip_serializing_if = "is_off")]
    pub match_case: bool,
    /// What is typed has to be whole words of a name.
    #[serde(skip_serializing_if = "is_off")]
    pub match_whole_words: bool,
    /// What is typed is looked for in the whole path, not only the name.
    #[serde(skip_serializing_if = "is_off")]
    pub match_path: bool,
    /// What is typed has to begin the name.
    #[serde(skip_serializing_if = "is_off")]
    pub match_prefix: bool,
    /// What is typed has to end the name.
    #[serde(skip_serializing_if = "is_off")]
    pub match_suffix: bool,
    /// Punctuation in a name does not have to be typed.
    #[serde(skip_serializing_if = "is_off")]
    pub ignore_punctuation: bool,
    /// White space in a name does not have to be typed.
    #[serde(skip_serializing_if = "is_off")]
    pub ignore_whitespace: bool,
    /// What is typed is a regular expression.
    #[serde(skip_serializing_if = "is_off")]
    pub regex: bool,
    /// The column the list is ordered by while the filter is on; `None` leaves
    /// the sort as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<SearchSort>,
    /// `sort` runs from the largest to the smallest.
    #[serde(skip_serializing_if = "is_off")]
    pub descending: bool,
}

fn is_off(value: &bool) -> bool {
    !*value
}

impl SearchFilter {
    /// The filters a new configuration starts with: one for each kind of file
    /// the search knows, named the way the people who use it write them.
    pub fn builtins() -> Vec<Self> {
        let of_kind = |name: &str, macro_name: &str, color: &str, extensions: &[&str]| Self {
            search: format!("ext:{}", extensions.join(";")),
            macro_name: Some(macro_name.to_string()),
            color: Some(color.to_string()),
            name: name.to_string(),
            ..Self::default()
        };
        vec![
            Self {
                name: "所有".to_string(),
                ..Self::default()
            },
            Self {
                name: "文件夹".to_string(),
                search: "folder:".to_string(),
                macro_name: Some("folder".to_string()),
                color: Some("#f59e0b".to_string()),
                ..Self::default()
            },
            Self {
                name: "文件".to_string(),
                search: "file:".to_string(),
                macro_name: Some("file".to_string()),
                color: Some("#64748b".to_string()),
                ..Self::default()
            },
            of_kind("视频", "video", "#8b5cf6", kinds::VIDEOS),
            of_kind("图片", "picture", "#ec4899", kinds::IMAGES),
            of_kind("音频", "audio", "#06b6d4", kinds::SOUNDS),
            of_kind("文档", "document", "#3b82f6", kinds::DOCUMENTS),
            of_kind("压缩包", "archive", "#ef4444", kinds::ARCHIVES),
            of_kind("程序", "program", "#22c55e", kinds::PROGRAMS),
        ]
    }

    /// The colour the filter's button is painted in, as `#rrggbb`, when it has
    /// one that reads; `None` takes the palette's accent.
    pub fn color_hex(&self) -> Option<&str> {
        self.color
            .as_deref()
            .map(str::trim)
            .filter(|color| is_hex_colour(color))
    }

    /// Whether `text` is the `#rrggbb` form a filter's colour takes.
    pub fn is_color(text: &str) -> bool {
        is_hex_colour(text.trim())
    }

    /// The filters as TOML, one filter a line under `filters = [`, the way
    /// `[search] filters` keeps them. The nine that come with the program
    /// would not fit on one line.
    pub fn list_to_toml(filters: &[Self]) -> String {
        if filters.is_empty() {
            return "[]".to_string();
        }
        let entries: Vec<String> = filters
            .iter()
            .map(|filter| format!("    {},", Self::to_inline_toml(filter)))
            .collect();
        format!("[\n{}\n]", entries.join("\n"))
    }

    /// One filter as a TOML inline table (see [`Self::list_to_toml`]).
    pub fn to_inline_toml(&self) -> String {
        let mut fields = vec![
            ("name", toml_string(&self.name)),
            ("search", toml_string(&self.search)),
        ];
        let text = |value: &str, name: &'static str| {
            (!value.trim().is_empty()).then(|| (name, toml_string(value)))
        };
        // The name is the field's spelling in the file; `macro` is a keyword
        // in Rust and so cannot be one here.
        fields.extend(
            text(self.macro_name.as_deref().unwrap_or_default(), "macro")
                .into_iter()
                .chain(text(&self.key, "key")),
        );
        fields.extend(self.color_hex().map(|color| ("color", toml_string(color))));
        let switches = [
            ("match_case", self.match_case),
            ("match_whole_words", self.match_whole_words),
            ("match_path", self.match_path),
            ("match_prefix", self.match_prefix),
            ("match_suffix", self.match_suffix),
            ("ignore_punctuation", self.ignore_punctuation),
            ("ignore_whitespace", self.ignore_whitespace),
            ("regex", self.regex),
        ];
        fields.extend(
            switches
                .iter()
                .filter(|(_, on)| *on)
                .map(|(name, _)| (*name, "true".to_string())),
        );
        fields.extend(self.sort.map(|sort| ("sort", toml_string(sort.as_str()))));
        if self.descending {
            fields.push(("descending", "true".to_string()));
        }
        let fields: Vec<String> = fields
            .iter()
            .map(|(name, value)| format!("{name} = {value}"))
            .collect();
        format!("{{ {} }}", fields.join(", "))
    }

    /// The filters as the file that shares them with another computer holds
    /// them: one `[[filter]]` table each, written out over several lines the
    /// way a person reads them (see [`Self::import_toml`]).
    pub fn export_toml(filters: &[Self]) -> Result<String, toml::ser::Error> {
        #[derive(Serialize)]
        struct Export<'a> {
            filter: &'a [SearchFilter],
        }
        toml::to_string_pretty(&Export { filter: filters })
    }

    /// The filters of a file [`Self::export_toml`] wrote, or why it holds none.
    /// A filter that cannot be read is the error: a file is something someone
    /// chose on purpose, not the configuration of a running program.
    pub fn import_toml(text: &str) -> Result<Vec<Self>, String> {
        let table: toml::Table = text
            .parse()
            .map_err(|error: <toml::Table as std::str::FromStr>::Err| error.to_string())?;
        let items = table
            .get("filter")
            .ok_or_else(|| "the file holds no [[filter]]".to_string())?;
        let items = items
            .as_array()
            .ok_or_else(|| "`filter` is not a list of tables".to_string())?;
        items
            .iter()
            .map(|item| {
                item.clone()
                    .try_into::<Self>()
                    .map_err(|error| error.to_string())
            })
            .collect()
    }
}

// A TOML basic string. JSON's escaping is part of TOML's, so no escape has to
// be worked out here a second time.
fn toml_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The column a filter orders the search window's list by while it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchSort {
    /// The name.
    Name,
    /// The whole path.
    Path,
    /// The size.
    Size,
    /// The last write.
    Modified,
}

impl SearchSort {
    /// The `config.toml` spelling (`name`/`path`/`size`/`modified`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Path => "path",
            Self::Size => "size",
            Self::Modified => "modified",
        }
    }
}

/// The engine used to answer content searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SearchBackend {
    /// Pick the best available backend at runtime (the default).
    #[default]
    Auto,
    /// The Tantivy index.
    Tantivy,
    /// External `ripgrep`.
    Ripgrep,
}

impl SearchBackend {
    /// Parse the `config.toml` spelling (`tantivy`/`ripgrep`/`auto`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tantivy" => Some(Self::Tantivy),
            "ripgrep" => Some(Self::Ripgrep),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// Advanced, opt-in settings: features a user turns on deliberately, each
/// behind its own switch (docs/LumaFiles-自动启动任务方案.md). The list is
/// meant to grow; a new feature adds one field here and one row in the
/// settings page, without disturbing the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Advanced {
    /// Runs the tasks listed in `autorun.toml` once, after the window that
    /// opens it is ready. Off by default: an opt-in feature stays inert
    /// until the user turns it on, even if the file already has tasks in it.
    pub autorun_enabled: bool,
    /// Whether the QuickMain category menu is active: its hotkeys are registered
    /// and the menu can be summoned. On by default, because the menu is a
    /// headline feature rather than an opt-in extra; the switch exists so it can
    /// be paused and its global chords given back to other programs.
    pub quickmenu_enabled: bool,
}

impl Default for Advanced {
    fn default() -> Self {
        Self {
            autorun_enabled: false,
            quickmenu_enabled: true,
        }
    }
}

/// Launcher window settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Launcher {
    /// Global hotkey that summons the launcher.
    pub hotkey: String,
    /// Whether the launcher reopens at its last on-screen position.
    pub position_remember: bool,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            hotkey: "Cmd+Shift+Space".to_string(),
            position_remember: true,
        }
    }
}

/// Diagnostics / performance-logging settings (see `docs/persistence.md` §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Diagnostics {
    /// Write GUI runtime logs to files; disabled by default, requires restart.
    pub runtime_log: bool,
    /// Stop writing a day's log file after this many megabytes. The records are
    /// dropped, with one warning on stderr; the day's file stays as it is.
    pub log_max_file_mb: u64,
    /// At startup, delete the oldest log files until the log directory holds at
    /// most this many megabytes.
    pub log_max_total_mb: u64,
    /// Performance logging for the persistence layer (`nohrs-store`).
    pub store: DiagnosticsStore,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self {
            runtime_log: false,
            log_max_file_mb: 50,
            log_max_total_mb: 200,
            store: DiagnosticsStore::default(),
        }
    }
}

/// Performance logging for the SQLite / redb store. All off by default, so a
/// default config adds no overhead. Output goes through `tracing` (targets
/// `nohrs_store::sql` / `nohrs_store::redb`) and is filterable with `RUST_LOG`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DiagnosticsStore {
    /// Log every SQL query at `debug` (verbose).
    pub log_all_queries: bool,
    /// Log SQL queries slower than this many milliseconds at `warn`. Zero (the
    /// default) disables slow-query logging.
    pub slow_query_ms: u64,
    /// Log redb `get`/`put`/`delete`/`batch` operations and their durations.
    pub log_redb_ops: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
/// Light/dark appearance selection.
pub enum ThemeMode {
    /// Follow the operating system's light/dark preference.
    #[default]
    System,
    /// Always use the light appearance.
    Light,
    /// Always use the dark appearance.
    Dark,
}

impl ThemeMode {
    /// Parse the `config.toml` / CLI / env spelling (`system`/`light`/`dark`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
/// The column a directory listing is ordered by.
pub enum SortOrder {
    /// Sort alphabetically by entry name.
    #[default]
    Name,
    /// Sort by last-modified time.
    Modified,
    /// Sort by file size.
    Size,
    /// Sort by entry kind (file/directory/...).
    Kind,
}

impl SortOrder {
    /// Parse the `config.toml` / CLI / env spelling
    /// (`name`/`modified`/`size`/`kind`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "name" => Some(Self::Name),
            "modified" => Some(Self::Modified),
            "size" => Some(Self::Size),
            "kind" => Some(Self::Kind),
            _ => None,
        }
    }
}

/// Severity of a configuration [`Diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticLevel {
    /// Recoverable: a value was ignored and a default used. The app keeps running.
    Warning,
    /// Fatal for the file: it could not be parsed (or targets an unknown schema
    /// version), so defaults are used. Surfaced in the UI status bar.
    Error,
}

/// A single message produced while loading configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Severity of the message.
    pub level: DiagnosticLevel,
    /// Human-readable description of the problem.
    pub message: String,
}

impl Diagnostic {
    fn warn(message: impl Into<String>) -> Self {
        Self {
            level: DiagnosticLevel::Warning,
            message: message.into(),
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            level: DiagnosticLevel::Error,
            message: message.into(),
        }
    }
}

/// A sparse set of overrides applied on top of a loaded [`Config`]. Used for the
/// environment-variable and CLI-argument layers, where only the keys that were
/// actually provided should take effect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigOverride {
    /// Override for [`Theme::mode`].
    pub theme_mode: Option<ThemeMode>,
    /// Override for [`Theme::accent`].
    pub theme_accent: Option<String>,
    /// Override for [`Ui::default_sort`].
    pub ui_default_sort: Option<SortOrder>,
    /// Override for [`Ui::show_hidden`].
    pub ui_show_hidden: Option<bool>,
    /// Override for [`Ui::icon_pack`].
    pub ui_icon_pack: Option<String>,
}

impl ConfigOverride {
    /// Build the environment-variable layer (`NOHRS_*`). Invalid values are
    /// logged and skipped rather than aborting startup.
    pub fn from_env() -> Self {
        let mut over = ConfigOverride::default();

        if let Ok(value) = std::env::var("NOHRS_THEME") {
            match ThemeMode::parse(value.trim()) {
                Some(mode) => over.theme_mode = Some(mode),
                None => tracing::warn!("ignoring invalid NOHRS_THEME={value:?}"),
            }
        }
        if let Ok(value) = std::env::var("NOHRS_ACCENT") {
            over.theme_accent = Some(value);
        }
        if let Ok(value) = std::env::var("NOHRS_DEFAULT_SORT") {
            match SortOrder::parse(value.trim()) {
                Some(sort) => over.ui_default_sort = Some(sort),
                None => tracing::warn!("ignoring invalid NOHRS_DEFAULT_SORT={value:?}"),
            }
        }
        if let Ok(value) = std::env::var("NOHRS_SHOW_HIDDEN") {
            match parse_bool(value.trim()) {
                Some(flag) => over.ui_show_hidden = Some(flag),
                None => tracing::warn!("ignoring invalid NOHRS_SHOW_HIDDEN={value:?}"),
            }
        }
        if let Ok(value) = std::env::var("NOHRS_ICON_PACK") {
            over.ui_icon_pack = Some(value);
        }

        over
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Config {
    /// Apply a sparse override layer in place. Only `Some` fields take effect.
    pub fn apply_override(&mut self, over: &ConfigOverride) {
        if let Some(mode) = over.theme_mode {
            self.theme.mode = mode;
        }
        if let Some(accent) = &over.theme_accent {
            self.theme.accent = accent.clone();
        }
        if let Some(sort) = over.ui_default_sort {
            self.ui.default_sort = sort;
        }
        if let Some(show_hidden) = over.ui_show_hidden {
            self.ui.show_hidden = show_hidden;
        }
        if let Some(icon_pack) = &over.ui_icon_pack {
            self.ui.icon_pack = icon_pack.clone();
        }
    }

    /// Parse `config.toml` contents into a [`Config`], collecting non-fatal
    /// problems as warnings. A TOML syntax error or an unknown `schema_version`
    /// yields [`Config::default`] plus an error diagnostic.
    ///
    /// This walks the parsed [`toml::Table`] field by field rather than using a
    /// strict `Deserialize`, so a single bad value (e.g. `mode = "neon"`) only
    /// resets that field instead of discarding the whole file.
    pub fn from_toml_str(contents: &str) -> (Config, Vec<Diagnostic>) {
        let table: toml::Table = match contents.parse() {
            Ok(table) => table,
            Err(error) => {
                return (
                    Config::default(),
                    vec![Diagnostic::error(format!(
                        "failed to parse config.toml: {error}"
                    ))],
                );
            }
        };
        Config::from_table(&table)
    }

    fn from_table(table: &toml::Table) -> (Config, Vec<Diagnostic>) {
        let mut config = Config::default();
        let mut diagnostics = Vec::new();

        // Reject configs from a future schema before reading anything else, so
        // we never half-apply a layout this build does not understand.
        if let Some(value) = table.get("schema_version") {
            match value.as_integer() {
                Some(version) if version as u64 == CURRENT_SCHEMA_VERSION => {}
                _ => {
                    diagnostics.push(Diagnostic::error(format!(
                        "config.toml targets schema_version {value}, but this nohrs build \
                         supports {CURRENT_SCHEMA_VERSION}; a newer version may be required. \
                         Using defaults."
                    )));
                    return (Config::default(), diagnostics);
                }
            }
        }

        if let Some(value) = table.get("storage") {
            match value.as_table() {
                Some(storage) => {
                    if let Some(mode) = storage.get("portable_mode").and_then(toml::Value::as_bool)
                    {
                        config.storage.portable_mode = mode;
                    } else if storage.contains_key("portable_mode") {
                        diagnostics.push(Diagnostic::warn(
                            "[storage].portable_mode must be a boolean; ignoring",
                        ));
                    }
                }
                None => diagnostics.push(Diagnostic::warn("[storage] is not a table; ignoring")),
            }
        }
        if let Some(theme) = table.get("theme") {
            match theme.as_table() {
                Some(theme) => read_theme(theme, &mut config.theme, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[theme] is not a table; ignoring")),
            }
        }
        if let Some(ui) = table.get("ui") {
            match ui.as_table() {
                Some(ui) => read_ui(ui, &mut config.ui, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[ui] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("explorer") {
            match value.as_table() {
                Some(explorer) => read_explorer(explorer, &mut config.explorer, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[explorer] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("updates") {
            match value.as_table() {
                Some(updates) => read_updates(updates, &mut config.updates, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[updates] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("compact") {
            match value.as_table() {
                Some(compact) => read_compact(compact, &mut config.compact, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[compact] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("layout") {
            match value.as_table() {
                Some(layout) => read_layout(layout, &mut config.layout, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[layout] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("animations") {
            match value.as_table() {
                Some(animations) => {
                    read_animations(animations, &mut config.animations, &mut diagnostics);
                }
                None => diagnostics.push(Diagnostic::warn("[animations] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("keybindings") {
            match value.as_table() {
                Some(keys) => read_keybindings(keys, &mut config.keybindings, &mut diagnostics),
                None => {
                    diagnostics.push(Diagnostic::warn("[keybindings] is not a table; ignoring"))
                }
            }
        }
        if let Some(value) = table.get("plugins") {
            match value.as_table() {
                Some(plugins) => read_plugins(plugins, &mut config.plugins, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[plugins] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("indexing") {
            match value.as_table() {
                Some(indexing) => read_indexing(indexing, &mut config.indexing, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[indexing] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("search") {
            match value.as_table() {
                Some(search) => read_search(search, &mut config.search, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[search] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("launcher") {
            match value.as_table() {
                Some(launcher) => read_launcher(launcher, &mut config.launcher, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[launcher] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("diagnostics") {
            match value.as_table() {
                Some(diag) => read_diagnostics(diag, &mut config.diagnostics, &mut diagnostics),
                None => {
                    diagnostics.push(Diagnostic::warn("[diagnostics] is not a table; ignoring"))
                }
            }
        }
        if let Some(value) = table.get("space_map") {
            match value.as_table() {
                Some(map) => read_space_map(map, &mut config.space_map, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[space_map] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("archive") {
            match value.as_table() {
                Some(archive) => read_archive(archive, &mut config.archive, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[archive] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("organize") {
            match value.as_table() {
                Some(organize) => read_organize(organize, &mut config.organize, &mut diagnostics),
                None => diagnostics.push(Diagnostic::warn("[organize] is not a table; ignoring")),
            }
        }
        if let Some(value) = table.get("context_menu") {
            match value.as_table() {
                Some(menu) => {
                    read_context_menu(menu, &mut config.context_menu, &mut diagnostics);
                }
                None => {
                    diagnostics.push(Diagnostic::warn("[context_menu] is not a table; ignoring"))
                }
            }
        }

        if let Some(value) = table.get("advanced") {
            match value.as_table() {
                Some(settings) => {
                    read_advanced(settings, &mut config.advanced, &mut diagnostics);
                }
                None => diagnostics.push(Diagnostic::warn("[advanced] is not a table; ignoring")),
            }
        }

        warn_unknown_keys(
            table,
            &[
                "schema_version",
                "storage",
                "theme",
                "ui",
                "explorer",
                "compact",
                "layout",
                "animations",
                "updates",
                "keybindings",
                "plugins",
                "indexing",
                "search",
                "launcher",
                "diagnostics",
                "space_map",
                "archive",
                "organize",
                "context_menu",
                "advanced",
            ],
            "",
            &mut diagnostics,
        );

        (config, diagnostics)
    }

    /// Serialize the merged config as pretty JSON (used by `nohrs config show`).
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// The default `config.toml` written on first run or `reset`, including the
    /// `#:schema` header. Every value matches [`Config::default`], so a freshly
    /// written file round-trips to defaults with no diagnostics.
    pub fn default_toml_template() -> String {
        format!(
            "#:schema {SCHEMA_URL}\n\
             \n\
             [storage]\n\
             portable_mode = false\n\
             \n\
             [theme]\n\
             mode = \"dark\"   # \"system\" | \"light\" | \"dark\"\n\
             accent = \"orange\"   # \"orange\" | \"blue\" | \"teal\" | \"green\" | \"purple\" | \"pink\" | \"red\" | hex\n\
             background = \"\"     # \"#rrggbb\" for the content areas; empty = the palette's own\n\
             file = \"\"           # a theme .toml whose mode/accent/background win; relative to this folder\n\
             \n\
             [layout]\n\
             sidebar = \"left\"            # \"left\" | \"right\" | \"top\" | \"bottom\"\n\
             preview = \"right\"           # \"left\" | \"right\" | \"top\" | \"bottom\"\n\
             terminal = \"bottom\"         # \"left\" | \"right\" | \"top\" | \"bottom\"\n\
             vertical_tabs = false        # tabs in a column, as in Zen Browser\n\
             vertical_tabs_side = \"left\"  # the column's side: \"left\" | \"right\"\n\
             move_grips = false           # a grip on each panel's edge to drag it elsewhere\n\
             preview_visible = true       # whether the preview panel starts shown; written when it is toggled\n\
             sidebar_visible = true       # whether the sidebar starts shown; written when it is toggled\n\
             \n\
             # Interface motion. The master switch stops every animation at\n\
             # once; the per-part switches keep the rest of them going.\n\
             [animations]\n\
             enabled = true   # false = nothing eases: the bars and the tabs appear at once\n\
             tabs = true      # the press flash on a clicked tab and the highlight travelling to it\n\
             tab_animation_ms = 100   # crossing one tab, in ms; a longer jump adds a little, up to twice this\n\
             \n\
             [ui]\n\
             language = \"zh-CN\"   # \"zh-CN\" (default) | \"auto\" (Windows region) | \"pt-BR\" | \"en\" | \"es\" | \"fr\" | \"de\" | \"it\" | \"ru\" | \"ja\"\n\
             default_sort =\"name\"   # \"name\" | \"modified\" | \"size\" | \"kind\"\n\
             default_sort_descending = false  # true = Z to A, largest or newest first\n\
             show_hidden = false\n\
             show_quick_access = true   # Windows Quick access (pinned and frequent folders) in the sidebar\n\
             icon_pack = \"default\"\n\
             font_family = \"\"   # any installed font, by name (e.g. \"Microsoft YaHei UI\"); empty = the system's\n\
             file_type_colors = []   # ordered filename glob(s), separated by ;, and hex colour rules\n\
             close_to_tray = false   # closing the window keeps LumaFiles in the tray\n\
             tray_icon = \"always\"      # \"always\" | \"background\" | \"never\"\n\
             fixed_header = true             # the column headings stay on top while the list scrolls\n\
             property_column = \"\"           # one Shell property as an extra column, e.g. \"System.DateCreated\"; empty = none\n\
             property_columns = []           # several, one column each; overrides property_column when set\n\
             plugin_columns = []             # content plugin fields as extra columns, \"plugin-id:Field Name\"; empty = none\n\
             list_row_height = \"standard\"   # Details rows: \"compact\" | \"standard\" | \"relaxed\"\n\
             zebra_rows = false              # alternating backgrounds in Details\n\
             selection_outline = false       # an accent outline around the selected rows\n\
             double_click_empty = \"none\"     # double click on empty list space: \"none\" | \"back\" | \"up\"\n\
             show_sync_status = false        # a badge with each file's cloud state (OneDrive and the like)\n\
             show_vcs_status = false         # a badge with each file's Git or SVN state\n\
             sort_method = \"locale_numeric\"   # \"lowercase\" | \"locale\" | \"uppercase\" | \"lowercase_numeric\" | \"locale_numeric\"\n\
             folders_sort_by_name = false    # folders by name even when the listing is sorted by date or size\n\
             ignore_list = [\"System Volume Information\", \"recycler\", \"pagefile.sys\", \"hiberfil.sys\", \"$RECYCLE.BIN\", \"swapfile.sys\"]\n\
             max_column_width = 0            # widest a Details column may be made, in pixels; 0 = no limit\n\
             icon_mode = \"associated\"       # \"associated\" (the Shell's icons) | \"standard\" | \"none\"\n\
             drag_copies = false             # true = a plain drag always copies; false (default) = same-drive moves, cross-drive copies; Shift moves (cuts), Ctrl copies\n\
             confirm_permanent_delete = true # a permanent delete asks before it runs\n\
             directory_menu_position = \"cursor\"   # Ctrl+D menu: \"cursor\" | \"list_top_left\"\n\
             \n\
             [explorer]\n\
             split_direction = \"vertical\"   # \"vertical\" (left/right) | \"horizontal\" (top/bottom)\n\
             synced_panes = false            # when true, panes mirror the same path\n\
             restore_tabs = true             # restore the previous session's tabs on restart\n\
             close_inactive_tabs_on_exit = false # on exit, keep only the active tab of each pane and close the inactive ones\n\
             file_dialog_assist = true       # jump bar under other programs' Open/Save dialogs
             file_dialog_bar = true          # draw that bar
             file_dialog_auto_jump = true    # a new dialog opens in the folder shown here\n\
             file_dialog_bar_size = \"auto\"  # auto / small / large\n\
             total_commander = \"\"           # TOTALCMD64.EXE for the menu's \"open with Total Commander\"; empty = the usual places\n\
             copy_speed_limit_kib = 0        # cap copies at this many KiB/s; 0 = no cap. Pause works regardless\n\
             \n\
             # 双击打开方式:给某个扩展名指定 LumaFiles 自己的程序(内链),不修改 Windows 文件关联。\n\
             # 没有匹配到已启用规则的扩展名,或按住 force_external_modifier 双击,都走系统默认程序(外链)。\n\
             [explorer.open_with]\n\
             force_external_modifier = \"ctrl\"   # 强制外链的修饰键: \"ctrl\" | \"shift\" | \"alt\"\n\
             # 规则可以手写在下面(扩展名不写点号);设置页也会写这里。args 留空等同 \"%S\"。\n\
             # [[explorer.open_with.rule]]\n\
             # id = \"rule-psd\"\n\
             # extensions = [\"psd\", \"psb\"]\n\
             # enabled = true\n\
             # program = \"%LumaFiles%\\\\tools\\\\photopea.exe\"\n\
             # args = \"%S\"                       # 占位符: %P 目录 %N 文件名 %S 完整路径 %E 扩展名 %P%S 所有选中文件的全路径\n\
             # cwd = \"\"                          # 工作目录;留空 = 程序所在目录\n\
             # run_mode = \"normal\"               # \"normal\" | \"hidden\" | \"minimized\"\n\
             # elevated = false                  # 以管理员权限启动\n\
             # note = \"\"\n\
             \n\
             \n\
             [compact]\n\
             enabled = false        # hide the bars below until the pointer reaches their edge\n\
             hide_tabs = true       # top edge\n\
             hide_header = true     # address bar: back, forward, path, refresh (top edge)\n\
             hide_sidebar = true    # left edge\n\
             hide_preview = true    # right edge\n\
             hide_bottom_bar = true # filter, counts, zoom (bottom edge)\n\
             overlay = true         # bars float over the listing; false = push it aside\n\
             reveal_delay_ms = 100  # rest at the edge this long before the bars come\n\
             hide_delay_ms = 400    # bars stay this long after the pointer leaves\n\
             animation_ms = 220     # slide length; 0 = no animation\n\
             edge_px = 8            # depth of the strip along each edge that calls its bars\n\
             frame_px = 8           # frame around the listing, rounded like Zen; 0 = none\n\
             \n\
             [updates]\n\
             automatic = true       # look for, download and install new versions (installed copies only)\n\
             \n\
             # The whole-computer search (Ctrl+Shift+F) gets its names from:\n\
             #   \"auto\"        Everything's index when Everything is open, this\n\
             #                 app's own otherwise, decided on the first search\n\
             #   \"prime-files\" this app's own index (walked, or read from the\n\
             #                 NTFS MFT by the indexing service)\n\
             #   \"everything\"  an installed Everything's index, through its SDK or IPC\n\
             [indexing]\n\
             source = \"auto\"   # \"auto\" | \"prime-files\" | \"everything\"\n\
             mode = \"auto\"     # reserved: \"auto\" | \"always-on\" | \"manual\"\n\
             volumes = []       # fixed drives the search answers from, like [\"C:\"]; empty = all\n\
             \n\
             # What the whole-computer search leaves out. The four lists below\n\
             # are read only while enabled is true.\n\
             [indexing.exclude]\n\
             enabled = true     # the list, the masks and the patterns below\n\
             hidden = false     # hidden files and folders, and what they hold\n\
             system = false     # system files and folders\n\
             paths = []         # folders left out with everything inside them\n\
             globs = []         # name or path patterns, like \"*.tmp\" or \"*/node_modules/*\"; a folder name takes what is inside it\n\
             include_only = []  # file masks kept, like \"*.pdf\"; empty = every file\n\
             masks = []         # file masks left out\n\
             system_folders = false # Windows' own folders, the kinds in system_sets\n\
             system_sets = [\"windows\", \"temp\", \"old-windows\", \"development\", \"restore\", \"component-store\"]\n\
             \n\
             # The search window (Ctrl+Shift+F, or two taps of Ctrl) and its\n\
             # filters; docs/search-index-settings.md. `[indexing]` and `[search]`\n\
             # may be split into a search.toml of their own.\n\
             [search]\n\
             backend = \"auto\"   # \"tantivy\" | \"ripgrep\" | \"auto\"\n\
             double_ctrl = true            # two taps of Ctrl in any program open the search window\n\
             double_ctrl_interval = 300    # longest pause between the two taps, in milliseconds\n\
             show_apps = true              # the Start Menu's programs among the results\n\
             apps_first = false            # those programs before every file, not after the best match\n\
             priority_chinese = true       # names written in Han characters before the rest\n\
             priority_extensions = [\"exe\", \"max\", \"txt\"] # files with these suffixes before the rest; empty = none\n\
             history = true                # remember recent searches, offered beside the search field\n\
             remember_visits = true        # results in the folders visited most come first\n\
             filters_bar = true            # the list of filters at the left of the search window\n\
             topmost = true                # keep the search window above other windows\n\
             filters = {filters} # picked with @ under the search box; one {{ name = \"视频\", search = \"ext:mp4;mov\", color = \"#8b5cf6\" }} each\n\
             \n\
             [launcher]\n\
             hotkey = \"Cmd+Shift+Space\"\n\
             position_remember = true\n\
             \n\
             # Store performance logging for analysis; all off by default.\n\
             # Output via tracing (RUST_LOG), see docs/persistence.md 搂5.\n\
             [diagnostics]\n\
             runtime_log = false\n\
             log_max_file_mb = 50   # stop writing a day's file past this many megabytes\n\
             log_max_total_mb = 200 # at startup delete the oldest files past this total\n\
             \n\
             [diagnostics.store]\n\
             log_all_queries = false   # log every SQL query at debug\n\
             slow_query_ms = 0         # warn on SQL slower than this (0 = off)\n\
             log_redb_ops = false      # log redb get/put/delete/batch timings\n\
             \n\
             # The space map's tiles: their colour says how much each entry\n\
             # weighs (color = \"size\") or what it holds (\"kind\"). By size,\n\
             # bands_gb are the thresholds, largest first: 10 GB and up takes\n\
             # colors[0], 5鈥?0 GB colors[1], 1鈥? GB colors[2], and anything\n\
             # smaller colors[3].\n\
             [space_map]\n\
             color = \"size\"   # \"size\" | \"kind\"\n\
             bands_gb = [10, 5, 1]\n\
             colors = [\"#ef4444\", \"#f97316\", \"#fb923c\", \"#22c55e\"]\n\
             \n\
             # Unpacking an archive (\"解压到同名文件夹\"): \"builtin\" unpacks zip, 7z\n\
             # and the tar family in the program itself, no tool needed; the\n\
             # formats it cannot read fall back to HatchZip (tools\\HatchZip,\n\
             # zip/7z/rar/tar/split) or to an installed 7-Zip (\"sevenzip\",\n\
             # which also reads bz2/zst/cab/iso).\n\
             [archive]\n\
             tool = \"builtin\"   # \"builtin\" | \"hatchzip\" | \"sevenzip\"\n\
             \n\
             # Organizing a folder: each rule's conditions are ANDed and the\n\
             # first match moves the entry into its `into` folder (relative to\n\
             # the folder being organized). \"Organizar a pasta\" only moves\n\
             # after the preview is applied. Placeholders: {{ext}}, {{year}},\n\
             # {{month}}, {{kind}}.\n\
             [organize]\n\
             rules = []\n\
             # rules = [\n\
             #   {{ name = \"Fotos por mês\", extensions = [\"jpg\", \"png\"], into = \"Fotos/{{year}}/{{month}}\" }},\n\
             #   {{ name = \"Arquivos grandes\", min_size_kib = 102400, into = \"Grandes\" }},\n\
             # ]\n\
             \n\
             # The right-click menus: preset = \"full\" | \"standard\" | \"slim\" |\n\
             # \"custom\", and per surface the hidden rows and their order. Row\n\
             # names: open, new_tab, copy_path, open_with, search, properties,\n\
             # folder_properties, batch_rename, space_map, workspaces, compress,\n\
             # extract, select, organize, delete_empty_dirs, view, sort, refresh, paste,\n\
             # new_folder, more_options.\n\
             [context_menu]\n\
             preset = \"full\"\n\
             hidden_files = []\n\
             hidden_folders = []\n\
             hidden_background = []\n\
             order_files = []\n\
             order_folders = []\n\
             order_background = []\n\
             \n\
             # Optional features, switched in Settings › Advanced.\n\
             [advanced]\n\
             autorun_enabled = false   # run autorun.toml once after the window is ready\n\
             quickmenu_enabled = true  # the QuickMain category menu and its hotkeys\n\
             \n\
             \n\
             # Draft sections; defaults are built-in, so these stay empty until\n\
             # keybindings (P3) and plugins (P4) are wired up.\n\
             [keybindings]\n\
             # quit = \"ctrl-q\"\n\
             \n\
             [plugins]\n\
             # core = [\"git\"]\n\
             # community = [\"user/repo\"]\n",
            filters = SearchFilter::list_to_toml(&SearchFilter::builtins())
        )
    }
}

fn read_theme(table: &toml::Table, theme: &mut Theme, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("mode") {
        match value.as_str().and_then(ThemeMode::parse) {
            Some(mode) => theme.mode = mode,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid theme.mode {value}; using {:?}",
                theme.mode
            ))),
        }
    }
    if let Some(value) = table.get("accent") {
        match value.as_str() {
            Some(accent) if !accent.trim().is_empty() => theme.accent = accent.to_string(),
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid theme.accent {value}; using {:?}",
                theme.accent
            ))),
        }
    }
    if let Some(value) = table.get("background") {
        match value.as_str().map(str::trim) {
            // Empty is "no colour of my own": the palette's background.
            Some("") => theme.background.clear(),
            Some(background) if is_hex_colour(background) => {
                theme.background = background.to_string()
            }
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid theme.background {value}; expected \"#rrggbb\", using {:?}",
                theme.background
            ))),
        }
    }
    if let Some(value) = table.get("file") {
        match value.as_str().map(str::trim) {
            Some(file) => theme.file = file.to_string(),
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid theme.file {value}; using {:?}",
                theme.file
            ))),
        }
    }
    warn_unknown_keys(
        table,
        &["mode", "accent", "background", "file"],
        "theme.",
        diagnostics,
    );
}

/// Whether `value` is a `#rrggbb` colour, the only form `theme.background`
/// takes.
fn is_hex_colour(value: &str) -> bool {
    value
        .strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.chars().all(|digit| digit.is_ascii_hexdigit()))
}

/// What a theme file may carry; every field is optional so a file can change
/// one thing (the accent) and leave the rest to `config.toml`.
#[derive(Debug, Default, PartialEq, Eq)]
struct ThemeFile {
    name: Option<String>,
    mode: Option<ThemeMode>,
    accent: Option<String>,
    background: Option<String>,
}

/// Reads the theme file `[theme] file` names and lays its values over the inline
/// ones. `base` is the folder relative paths resolve against (the config file's).
///
/// A theme file is an opinion, not the configuration: one that is missing or
/// does not parse is a warning, and the inline `[theme]` values keep working.
fn apply_theme_file(config: &mut Config, base: &Path, diagnostics: &mut Vec<Diagnostic>) {
    let file = config.theme.file.trim().to_string();
    if file.is_empty() {
        return;
    }
    let path = if Path::new(&file).is_absolute() {
        std::path::PathBuf::from(&file)
    } else {
        base.join(&file)
    };
    #[allow(clippy::disallowed_methods)]
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            diagnostics.push(Diagnostic::warn(format!(
                "theme file {} does not exist; using the [theme] values in the config",
                path.display()
            )));
            return;
        }
        Err(error) => {
            diagnostics.push(Diagnostic::warn(format!(
                "could not read theme file {}: {error}",
                path.display()
            )));
            return;
        }
    };
    let (theme_file, warnings) = parse_theme_file(&contents);
    diagnostics.extend(
        warnings
            .into_iter()
            .map(|warning| Diagnostic::warn(format!("{}: {warning}", path.display()))),
    );
    if let Some(name) = theme_file.name {
        tracing::info!(theme = %name, "using theme file");
    }
    if let Some(mode) = theme_file.mode {
        config.theme.mode = mode;
    }
    if let Some(accent) = theme_file.accent {
        config.theme.accent = accent;
    }
    if let Some(background) = theme_file.background {
        config.theme.background = background;
    }
}

/// Parses a theme file's text. Bad values are warnings (the field stays as the
/// config had it) rather than errors, so one typo does not throw the look away.
fn parse_theme_file(contents: &str) -> (ThemeFile, Vec<String>) {
    let mut warnings = Vec::new();
    let table = match contents.parse::<toml::Table>() {
        Ok(table) => table,
        Err(error) => {
            return (
                ThemeFile::default(),
                vec![format!("not valid TOML: {error}")],
            );
        }
    };
    let mut theme = ThemeFile::default();
    if let Some(value) = table.get("name") {
        match value.as_str().map(str::trim) {
            Some(name) if !name.is_empty() => theme.name = Some(name.to_string()),
            _ => warnings.push(format!("invalid name {value}")),
        }
    }
    if let Some(value) = table.get("mode") {
        match value.as_str().and_then(ThemeMode::parse) {
            Some(mode) => theme.mode = Some(mode),
            None => warnings.push(format!(
                r#"invalid mode {value}; expected "light", "dark" or "system""#
            )),
        }
    }
    if let Some(value) = table.get("accent") {
        match value.as_str().map(str::trim) {
            Some(accent)
                if !accent.is_empty() && (!accent.starts_with('#') || is_hex_colour(accent)) =>
            {
                theme.accent = Some(accent.to_string())
            }
            _ => warnings.push(format!(
                r#"invalid accent {value}; expected a #rrggbb colour or a named accent"#
            )),
        }
    }
    if let Some(value) = table.get("background") {
        match value.as_str().map(str::trim) {
            Some("") => theme.background = Some(String::new()),
            Some(background) if is_hex_colour(background) => {
                theme.background = Some(background.to_string())
            }
            _ => warnings.push(format!(
                "invalid background {value}; expected a #rrggbb colour or an empty string"
            )),
        }
    }
    for key in table.keys() {
        if !matches!(key.as_str(), "name" | "mode" | "accent" | "background") {
            warnings.push(format!("unknown theme key {key}"));
        }
    }
    (theme, warnings)
}

fn read_ui(table: &toml::Table, ui: &mut Ui, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("app_name") {
        match value.as_str() {
            Some(name) => ui.app_name = name.trim().to_string(),
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.app_name {value}; using {:?}",
                ui.app_name
            ))),
        }
    }
    if let Some(value) = table.get("language") {
        match value.as_str().map(str::trim) {
            Some(language) if language.eq_ignore_ascii_case("auto") => {
                ui.language = "auto".to_string()
            }
            Some(language) if crate::i18n::Lang::parse(language).is_some() => {
                ui.language = language.to_string()
            }
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.language {value}; using {:?}",
                ui.language
            ))),
        }
    }
    if let Some(value) = table.get("default_sort") {
        match value.as_str().and_then(SortOrder::parse) {
            Some(sort) => ui.default_sort = sort,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.default_sort {value}; using {:?}",
                ui.default_sort
            ))),
        }
    }
    if let Some(value) = table.get("default_sort_descending") {
        match value.as_bool() {
            Some(flag) => ui.default_sort_descending = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.default_sort_descending {value}; using {}",
                ui.default_sort_descending
            ))),
        }
    }
    if let Some(value) = table.get("show_hidden") {
        match value.as_bool() {
            Some(flag) => ui.show_hidden = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.show_hidden {value}; using {}",
                ui.show_hidden
            ))),
        }
    }
    if let Some(value) = table.get("show_quick_access") {
        match value.as_bool() {
            Some(flag) => ui.show_quick_access = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.show_quick_access {value}; using {}",
                ui.show_quick_access
            ))),
        }
    }
    if let Some(value) = table.get("icon_pack") {
        match value.as_str() {
            Some(pack) if !pack.trim().is_empty() => ui.icon_pack = pack.to_string(),
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.icon_pack {value}; using {:?}",
                ui.icon_pack
            ))),
        }
    }
    if let Some(value) = table.get("font_family") {
        match value.as_str().map(str::trim) {
            Some(font) => ui.font_family = font.to_string(),
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.font_family {value}; using {:?}",
                ui.font_family
            ))),
        }
    }
    if let Some(value) = table.get("name_lines") {
        match value
            .as_integer()
            .and_then(|lines| u32::try_from(lines).ok())
            .filter(|&lines| lines <= 20)
        {
            Some(lines) => ui.name_lines = lines,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.name_lines {value}; using {}",
                ui.name_lines
            ))),
        }
    }
    if let Some(value) = table.get("scroll_smoothness") {
        match value
            .as_integer()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v <= 100)
        {
            Some(smoothness) => ui.scroll_smoothness = smoothness,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.scroll_smoothness {value}; using {}",
                ui.scroll_smoothness
            ))),
        }
    }
    if let Some(value) = table.get("fixed_header") {
        match value.as_bool() {
            Some(flag) => ui.fixed_header = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.fixed_header {value}; using {}",
                ui.fixed_header
            ))),
        }
    }
    if let Some(value) = table.get("property_column") {
        match value.as_str().map(str::trim) {
            Some(column) => ui.property_column = column.to_string(),
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.property_column {value}; using {:?}",
                ui.property_column
            ))),
        }
    }
    if let Some(value) = table.get("property_columns") {
        match value.as_array() {
            Some(columns) => {
                ui.property_columns = columns
                    .iter()
                    .filter_map(|column| column.as_str())
                    .map(|column| column.trim().to_string())
                    .filter(|column| !column.is_empty())
                    .collect();
            }
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.property_columns {value}; expected an array of names"
            ))),
        }
    }
    if let Some(value) = table.get("plugin_columns") {
        match value.as_array() {
            Some(columns) => {
                ui.plugin_columns = columns
                    .iter()
                    .filter_map(|column| column.as_str())
                    .map(|column| column.trim().to_string())
                    .filter(|column| !column.is_empty())
                    .collect();
            }
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.plugin_columns {value}; expected an array of \"plugin-id:Field Name\" strings"
            ))),
        }
    }
    if let Some(value) = table.get("list_row_height") {
        match value.as_str().and_then(ListRowHeight::parse) {
            Some(height) => ui.list_row_height = height,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.list_row_height {value}; using {:?}",
                ui.list_row_height
            ))),
        }
    }
    if let Some(value) = table.get("zebra_rows") {
        match value.as_bool() {
            Some(flag) => ui.zebra_rows = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.zebra_rows {value}; using {}",
                ui.zebra_rows
            ))),
        }
    }
    if let Some(value) = table.get("selection_outline") {
        match value.as_bool() {
            Some(flag) => ui.selection_outline = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.selection_outline {value}; using {}",
                ui.selection_outline
            ))),
        }
    }
    if let Some(value) = table.get("double_click_empty") {
        match value.as_str().and_then(DoubleClickEmpty::parse) {
            Some(action) => ui.double_click_empty = action,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.double_click_empty {value}; using {:?}",
                ui.double_click_empty
            ))),
        }
    }
    if let Some(value) = table.get("show_sync_status") {
        match value.as_bool() {
            Some(flag) => ui.show_sync_status = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.show_sync_status {value}; using {}",
                ui.show_sync_status
            ))),
        }
    }
    if let Some(value) = table.get("show_vcs_status") {
        match value.as_bool() {
            Some(flag) => ui.show_vcs_status = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.show_vcs_status {value}; using {}",
                ui.show_vcs_status
            ))),
        }
    }
    if let Some(value) = table.get("audio_waveforms") {
        match value.as_bool() {
            Some(flag) => ui.audio_waveforms = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.audio_waveforms {value}; using {}",
                ui.audio_waveforms
            ))),
        }
    }
    if let Some(value) = table.get("preview_autoplay") {
        match value.as_bool() {
            Some(flag) => ui.preview_autoplay = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.preview_autoplay {value}; using {}",
                ui.preview_autoplay
            ))),
        }
    }
    if let Some(value) = table.get("welcome_done") {
        match value.as_bool() {
            Some(flag) => ui.welcome_done = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.welcome_done {value}; using {}",
                ui.welcome_done
            ))),
        }
    }
    if let Some(value) = table.get("hover_audio") {
        match value.as_bool() {
            Some(flag) => ui.hover_audio = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.hover_audio {value}; using {}",
                ui.hover_audio
            ))),
        }
    }
    if let Some(value) = table.get("hover_audio_delay_ms") {
        match value
            .as_integer()
            .and_then(|delay| u32::try_from(delay).ok())
            .filter(|&delay| delay <= 10_000)
        {
            Some(delay) => ui.hover_audio_delay_ms = delay,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.hover_audio_delay_ms {value}; using {}",
                ui.hover_audio_delay_ms
            ))),
        }
    }
    if let Some(value) = table.get("close_to_tray") {
        match value.as_bool() {
            Some(flag) => ui.close_to_tray = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.close_to_tray {value}; using {}",
                ui.close_to_tray
            ))),
        }
    }
    if let Some(value) = table.get("tray_icon") {
        match value.as_str().and_then(TrayIcon::parse) {
            Some(icon) => ui.tray_icon = icon,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.tray_icon {value}; using {:?}",
                ui.tray_icon
            ))),
        }
    }
    if let Some(value) = table.get("sort_method") {
        match value.as_str().and_then(SortMethod::parse) {
            Some(method) => ui.sort_method = method,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.sort_method {value}; using {:?}",
                ui.sort_method
            ))),
        }
    }
    for (key, flag) in [
        ("folders_sort_by_name", &mut ui.folders_sort_by_name),
        ("drag_copies", &mut ui.drag_copies),
        ("confirm_permanent_delete", &mut ui.confirm_permanent_delete),
    ] {
        if let Some(value) = table.get(key) {
            match value.as_bool() {
                Some(value) => *flag = value,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid ui.{key} {value}; using {}",
                    *flag
                ))),
            }
        }
    }
    if let Some(value) = table.get("max_column_width") {
        match value
            .as_integer()
            .and_then(|width| u32::try_from(width).ok())
            .filter(|width| *width <= 2000)
        {
            Some(width) => ui.max_column_width = width,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.max_column_width {value}; using {}",
                ui.max_column_width
            ))),
        }
    }
    if let Some(value) = table.get("icon_mode") {
        match value.as_str().and_then(IconMode::parse) {
            Some(mode) => ui.icon_mode = mode,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.icon_mode {value}; using {:?}",
                ui.icon_mode
            ))),
        }
    }
    if let Some(value) = table.get("directory_menu_position") {
        match value.as_str().and_then(DirectoryMenuPosition::parse) {
            Some(position) => ui.directory_menu_position = position,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid ui.directory_menu_position {value}; using {:?}",
                ui.directory_menu_position
            ))),
        }
    }
    if let Some(value) = table.get("ignore_list") {
        match value.as_array() {
            Some(entries) => {
                ui.ignore_list.clear();
                for entry in entries {
                    match entry.as_str().map(str::trim) {
                        Some(entry) if !entry.is_empty() => ui.ignore_list.push(entry.to_string()),
                        _ => diagnostics.push(Diagnostic::warn(
                            "invalid ui.ignore_list entry; expected a name or a glob",
                        )),
                    }
                }
            }
            None => diagnostics.push(Diagnostic::warn(
                "invalid ui.ignore_list; expected an array of names",
            )),
        }
    }
    if let Some(value) = table.get("file_type_colors") {
        match value.as_array() {
            Some(rules) => {
                ui.file_type_colors.clear();
                for (index, value) in rules.iter().enumerate() {
                    let Some(rule) = value.as_table() else {
                        diagnostics.push(Diagnostic::warn(format!(
                            "invalid ui.file_type_colors[{index}]; expected a table"
                        )));
                        continue;
                    };
                    let pattern = rule
                        .get("pattern")
                        .and_then(toml::Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let color = rule
                        .get("color")
                        .and_then(toml::Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !valid_file_type_pattern(pattern) || !is_hex_colour(color) {
                        diagnostics.push(Diagnostic::warn(format!(
                            "invalid ui.file_type_colors[{index}]; expected a filename glob and #rrggbb colour"
                        )));
                        continue;
                    }
                    ui.file_type_colors.push(FileTypeColorRule {
                        pattern: pattern.to_string(),
                        color: color.to_ascii_lowercase(),
                    });
                }
            }
            None => diagnostics.push(Diagnostic::warn(
                "invalid ui.file_type_colors; expected an array",
            )),
        }
    }
    warn_unknown_keys(
        table,
        &[
            "app_name",
            "language",
            "default_sort",
            "default_sort_descending",
            "show_hidden",
            "show_quick_access",
            "icon_pack",
            "font_family",
            "name_lines",
            "scroll_smoothness",
            "fixed_header",
            "property_column",
            "property_columns",
            "plugin_columns",
            "list_row_height",
            "zebra_rows",
            "selection_outline",
            "double_click_empty",
            "show_sync_status",
            "show_vcs_status",
            "sort_method",
            "folders_sort_by_name",
            "ignore_list",
            "max_column_width",
            "icon_mode",
            "drag_copies",
            "confirm_permanent_delete",
            "directory_menu_position",
            "audio_waveforms",
            "preview_autoplay",
            "hover_audio",
            "hover_audio_delay_ms",
            "welcome_done",
            "close_to_tray",
            "tray_icon",
            "file_type_colors",
        ],
        "ui.",
        diagnostics,
    );
}

fn read_explorer(table: &toml::Table, explorer: &mut Explorer, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("split_direction") {
        match value.as_str().and_then(SplitDirection::parse) {
            Some(direction) => explorer.split_direction = direction,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.split_direction {value}; using {:?}",
                explorer.split_direction
            ))),
        }
    }
    if let Some(value) = table.get("synced_panes") {
        match value.as_bool() {
            Some(flag) => explorer.synced_panes = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.synced_panes {value}; using {}",
                explorer.synced_panes
            ))),
        }
    }
    if let Some(value) = table.get("restore_tabs") {
        match value.as_bool() {
            Some(flag) => explorer.restore_tabs = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.restore_tabs {value}; using {}",
                explorer.restore_tabs
            ))),
        }
    }
    if let Some(value) = table.get("close_inactive_tabs_on_exit") {
        match value.as_bool() {
            Some(flag) => explorer.close_inactive_tabs_on_exit = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.close_inactive_tabs_on_exit {value}; using {}",
                explorer.close_inactive_tabs_on_exit
            ))),
        }
    }
    if let Some(value) = table.get("reveal_from_other_apps") {
        match value.as_bool() {
            Some(flag) => explorer.reveal_from_other_apps = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.reveal_from_other_apps {value}; using {}",
                explorer.reveal_from_other_apps
            ))),
        }
    }
    if let Some(value) = table.get("file_dialog_assist") {
        match value.as_bool() {
            Some(flag) => explorer.file_dialog_assist = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.file_dialog_assist {value}; using {}",
                explorer.file_dialog_assist
            ))),
        }
    }
    if let Some(value) = table.get("file_dialog_bar") {
        match value.as_bool() {
            Some(flag) => explorer.file_dialog_bar = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.file_dialog_bar {value}; using {}",
                explorer.file_dialog_bar
            ))),
        }
    }
    if let Some(value) = table.get("file_dialog_auto_jump") {
        match value.as_bool() {
            Some(flag) => explorer.file_dialog_auto_jump = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.file_dialog_auto_jump {value}; using {}",
                explorer.file_dialog_auto_jump
            ))),
        }
    }
    if let Some(value) = table.get("file_dialog_bar_size") {
        match value.as_str().and_then(BarSize::parse) {
            Some(size) => explorer.file_dialog_bar_size = size,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.file_dialog_bar_size {value}; using {:?}",
                explorer.file_dialog_bar_size
            ))),
        }
    }
    if let Some(value) = table.get("total_commander") {
        match value.as_str() {
            Some(path) => explorer.total_commander = path.trim().to_string(),
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.total_commander {value}; using the default places"
            ))),
        }
    }
    if let Some(value) = table.get("copy_speed_limit_kib") {
        match value.as_integer() {
            Some(limit) if limit >= 0 => explorer.copy_speed_limit_kib = limit as u64,
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.copy_speed_limit_kib {value}; using {}",
                explorer.copy_speed_limit_kib
            ))),
        }
    }
    if let Some(value) = table.get("open_with") {
        match value.as_table() {
            Some(open_with) => read_open_with(open_with, &mut explorer.open_with, diagnostics),
            None => diagnostics.push(Diagnostic::warn(
                "explorer.open_with is not a table; every extension opens with the system default",
            )),
        }
    }
    warn_unknown_keys(
        table,
        &[
            "split_direction",
            "synced_panes",
            "restore_tabs",
            "close_inactive_tabs_on_exit",
            "reveal_from_other_apps",
            "file_dialog_assist",
            "file_dialog_bar",
            "file_dialog_auto_jump",
            "file_dialog_bar_size",
            "total_commander",
            "copy_speed_limit_kib",
            "open_with",
        ],
        "explorer.",
        diagnostics,
    );
}

/// Reads `[explorer.open_with]`: the internal handlers, one rule per table.
fn read_open_with(
    table: &toml::Table,
    open_with: &mut OpenWith,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(value) = table.get("force_external_modifier") {
        match value.as_str().and_then(ForceExternalModifier::parse) {
            Some(modifier) => open_with.force_external_modifier = modifier,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid explorer.open_with.force_external_modifier {value}; using \"{}\"",
                open_with.force_external_modifier.as_str()
            ))),
        }
    }
    if let Some(value) = table.get("rule") {
        match value.as_array() {
            Some(rules) => {
                open_with.rule.clear();
                for (index, value) in rules.iter().enumerate() {
                    match value.clone().try_into::<AssociationRule>() {
                        Ok(rule) => open_with.rule.push(rule),
                        Err(error) => diagnostics.push(Diagnostic::warn(format!(
                            "invalid explorer.open_with.rule[{index}]: {error}; the rule is ignored"
                        ))),
                    }
                }
            }
            None => diagnostics.push(Diagnostic::warn(
                "explorer.open_with.rule is not an array of tables; ignoring",
            )),
        }
    }
    for problem in open_with.validate() {
        diagnostics.push(Diagnostic::warn(problem));
    }
    warn_unknown_keys(
        table,
        &["force_external_modifier", "rule"],
        "explorer.open_with.",
        diagnostics,
    );
}

fn read_updates(table: &toml::Table, updates: &mut Updates, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("automatic") {
        match value.as_bool() {
            Some(flag) => updates.automatic = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid updates.automatic {value}; using {}",
                updates.automatic
            ))),
        }
    }
    warn_unknown_keys(table, &["automatic"], "updates.", diagnostics);
}

fn read_compact(table: &toml::Table, compact: &mut Compact, diagnostics: &mut Vec<Diagnostic>) {
    let mut read_bool = |key: &str, slot: &mut bool| {
        if let Some(value) = table.get(key) {
            match value.as_bool() {
                Some(flag) => *slot = flag,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid compact.{key} {value}; using {slot}"
                ))),
            }
        }
    };
    read_bool("enabled", &mut compact.enabled);
    read_bool("hide_tabs", &mut compact.hide_tabs);
    read_bool("hide_header", &mut compact.hide_header);
    read_bool("hide_sidebar", &mut compact.hide_sidebar);
    read_bool("hide_preview", &mut compact.hide_preview);
    read_bool("hide_bottom_bar", &mut compact.hide_bottom_bar);
    read_bool("overlay", &mut compact.overlay);
    let mut read_number = |key: &str, max: u32, slot: &mut u32| {
        if let Some(value) = table.get(key) {
            match value
                .as_integer()
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v <= max)
            {
                Some(number) => *slot = number,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid compact.{key} {value} (0..={max}); using {slot}"
                ))),
            }
        }
    };
    read_number("reveal_delay_ms", 5_000, &mut compact.reveal_delay_ms);
    read_number("hide_delay_ms", 10_000, &mut compact.hide_delay_ms);
    read_number("animation_ms", 2_000, &mut compact.animation_ms);
    read_number("edge_px", 64, &mut compact.edge_px);
    read_number("frame_px", 32, &mut compact.frame_px);
    warn_unknown_keys(
        table,
        &[
            "enabled",
            "hide_tabs",
            "hide_header",
            "hide_sidebar",
            "hide_preview",
            "hide_bottom_bar",
            "overlay",
            "reveal_delay_ms",
            "hide_delay_ms",
            "animation_ms",
            "edge_px",
            "frame_px",
        ],
        "compact.",
        diagnostics,
    );
}

fn read_layout(table: &toml::Table, layout: &mut Layout, diagnostics: &mut Vec<Diagnostic>) {
    for (key, slot) in [
        ("sidebar", &mut layout.sidebar),
        ("preview", &mut layout.preview),
        ("terminal", &mut layout.terminal),
        ("vertical_tabs_side", &mut layout.vertical_tabs_side),
    ] {
        if let Some(value) = table.get(key) {
            let parsed = value.as_str().and_then(DockSide::parse).filter(|side| {
                // The tabs run down a side of the window, never along an edge.
                key != "vertical_tabs_side" || side.is_column()
            });
            match parsed {
                Some(side) => *slot = side,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid layout.{key} {value}; using {:?}",
                    slot
                ))),
            }
        }
    }
    for (key, slot) in [
        ("vertical_tabs", &mut layout.vertical_tabs),
        ("move_grips", &mut layout.move_grips),
        ("preview_visible", &mut layout.preview_visible),
        ("sidebar_visible", &mut layout.sidebar_visible),
        ("show_tab_numbers", &mut layout.show_tab_numbers),
        (
            "show_tab_close_on_hover",
            &mut layout.show_tab_close_on_hover,
        ),
        (
            "close_tab_on_double_click",
            &mut layout.close_tab_on_double_click,
        ),
        (
            "tab_click_activates_pane",
            &mut layout.tab_click_activates_pane,
        ),
        ("show_tab_icons", &mut layout.show_tab_icons),
        ("asterisk_locked_tabs", &mut layout.asterisk_locked_tabs),
        (
            "show_drive_letter_on_tabs",
            &mut layout.show_drive_letter_on_tabs,
        ),
        (
            "new_tab_next_to_current",
            &mut layout.new_tab_next_to_current,
        ),
    ] {
        if let Some(value) = table.get(key) {
            match value.as_bool() {
                Some(flag) => *slot = flag,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid layout.{key} {value}; using {slot}"
                ))),
            }
        }
    }
    warn_unknown_keys(
        table,
        &[
            "sidebar",
            "preview",
            "terminal",
            "vertical_tabs",
            "vertical_tabs_side",
            "move_grips",
            "preview_visible",
            "sidebar_visible",
            "tab_width_mode",
            "tab_width",
            "show_tab_numbers",
            "tab_title_limit",
            "show_tab_close_on_hover",
            "close_tab_on_double_click",
            "tab_click_activates_pane",
            "show_tab_icons",
            "asterisk_locked_tabs",
            "show_drive_letter_on_tabs",
            "new_tab_next_to_current",
        ],
        "layout.",
        diagnostics,
    );

    if let Some(value) = table.get("tab_width_mode") {
        match value.as_str().and_then(|value| match value {
            "adaptive" => Some(TabWidthMode::Adaptive),
            "fixed" => Some(TabWidthMode::Fixed),
            _ => None,
        }) {
            Some(mode) => layout.tab_width_mode = mode,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid layout.tab_width_mode {value}; using {:?}",
                layout.tab_width_mode
            ))),
        }
    }
    if let Some(value) = table.get("tab_width") {
        match value
            .as_integer()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (80..=400).contains(value))
        {
            Some(width) => layout.tab_width = width,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid layout.tab_width {value}; using {}",
                layout.tab_width
            ))),
        }
    }
    if let Some(value) = table.get("tab_title_limit") {
        match value
            .as_integer()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value <= 200)
        {
            Some(limit) => layout.tab_title_limit = limit,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid layout.tab_title_limit {value}; using {}",
                layout.tab_title_limit
            ))),
        }
    }
}

fn read_animations(
    table: &toml::Table,
    animations: &mut Animations,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (key, slot) in [
        ("enabled", &mut animations.enabled),
        ("tabs", &mut animations.tabs),
    ] {
        if let Some(value) = table.get(key) {
            match value.as_bool() {
                Some(flag) => *slot = flag,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid animations.{key} {value}; using {slot}"
                ))),
            }
        }
    }
    if let Some(value) = table.get("tab_animation_ms") {
        match value
            .as_integer()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (40..=2000).contains(value))
        {
            Some(duration) => animations.tab_animation_ms = duration,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid animations.tab_animation_ms {value}; using {}",
                animations.tab_animation_ms
            ))),
        }
    }
    warn_unknown_keys(
        table,
        &["enabled", "tabs", "tab_animation_ms"],
        "animations.",
        diagnostics,
    );
}

fn read_keybindings(
    table: &toml::Table,
    keybindings: &mut Keybindings,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // Draft: accept any action name 鈫?chord. Unknown actions are not warned
    // about (the action vocabulary is defined in P3); only non-string values are.
    for (action, value) in table {
        match value.as_str() {
            Some(chord) => {
                keybindings
                    .bindings
                    .insert(action.clone(), chord.to_string());
            }
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid keybindings.{action} {value}; expected a string, ignoring"
            ))),
        }
    }
}

fn read_plugins(table: &toml::Table, plugins: &mut Plugins, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("core")
        && let Some(core) = read_string_array(value, "plugins.core", diagnostics)
    {
        plugins.core = core;
    }
    if let Some(value) = table.get("community")
        && let Some(community) = read_string_array(value, "plugins.community", diagnostics)
    {
        plugins.community = community;
    }
    warn_unknown_keys(table, &["core", "community"], "plugins.", diagnostics);
}

fn read_indexing(table: &toml::Table, indexing: &mut Indexing, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("mode") {
        match value.as_str().and_then(IndexingMode::parse) {
            Some(mode) => indexing.mode = mode,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid indexing.mode {value}; using {:?}",
                indexing.mode
            ))),
        }
    }
    if let Some(value) = table.get("source") {
        match value.as_str().and_then(IndexSource::parse) {
            Some(source) => indexing.source = source,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid indexing.source {value}; using {:?}",
                indexing.source
            ))),
        }
    }
    if let Some(value) = table.get("exclude") {
        match value.as_table() {
            Some(exclude) => read_indexing_exclude(exclude, &mut indexing.exclude, diagnostics),
            None => diagnostics.push(Diagnostic::warn(
                "[indexing.exclude] is not a table; ignoring",
            )),
        }
    }
    if let Some(value) = table.get("volumes")
        && let Some(volumes) = read_string_array(value, "indexing.volumes", diagnostics)
    {
        indexing.volumes = volumes;
    }
    warn_unknown_keys(
        table,
        &["mode", "source", "exclude", "volumes"],
        "indexing.",
        diagnostics,
    );
}

fn read_indexing_exclude(
    table: &toml::Table,
    exclude: &mut IndexingExclude,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (key, field) in [
        ("enabled", &mut exclude.enabled),
        ("hidden", &mut exclude.hidden),
        ("system", &mut exclude.system),
        ("system_folders", &mut exclude.system_folders),
    ] {
        let Some(value) = table.get(key) else {
            continue;
        };
        match value.as_bool() {
            Some(flag) => *field = flag,
            None => {
                let current = *field;
                diagnostics.push(Diagnostic::warn(format!(
                    "invalid indexing.exclude.{key} {value}; using {current}"
                )));
            }
        }
    }
    for (key, field) in [
        ("paths", &mut exclude.paths),
        ("globs", &mut exclude.globs),
        ("include_only", &mut exclude.include_only),
        ("masks", &mut exclude.masks),
    ] {
        if let Some(value) = table.get(key)
            && let Some(entries) =
                read_string_array(value, &format!("indexing.exclude.{key}"), diagnostics)
        {
            *field = entries;
        }
    }
    if let Some(value) = table.get("system_sets") {
        match value.as_array() {
            Some(items) => {
                let mut sets = Vec::with_capacity(items.len());
                for item in items {
                    match item.as_str().and_then(SystemFolderSet::parse) {
                        Some(set) => sets.push(set),
                        None => diagnostics.push(Diagnostic::warn(format!(
                            "ignoring unknown system folder kind {item} in indexing.exclude.system_sets"
                        ))),
                    }
                }
                exclude.system_sets = sets;
            }
            None => diagnostics.push(Diagnostic::warn(
                "indexing.exclude.system_sets is not an array; ignoring",
            )),
        }
    }
    warn_unknown_keys(
        table,
        &[
            "enabled",
            "hidden",
            "system",
            "paths",
            "globs",
            "include_only",
            "masks",
            "system_folders",
            "system_sets",
        ],
        "indexing.exclude.",
        diagnostics,
    );
}

fn read_search(table: &toml::Table, search: &mut Search, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("backend") {
        match value.as_str().and_then(SearchBackend::parse) {
            Some(backend) => search.backend = backend,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid search.backend {value}; using {:?}",
                search.backend
            ))),
        }
    }
    for (key, field) in [
        ("double_ctrl", &mut search.double_ctrl),
        ("show_apps", &mut search.show_apps),
        ("apps_first", &mut search.apps_first),
        ("priority_chinese", &mut search.priority_chinese),
        ("history", &mut search.history),
        ("remember_visits", &mut search.remember_visits),
        ("filters_bar", &mut search.filters_bar),
        ("topmost", &mut search.topmost),
    ] {
        let Some(value) = table.get(key) else {
            continue;
        };
        match value.as_bool() {
            Some(flag) => *field = flag,
            None => {
                let current = *field;
                diagnostics.push(Diagnostic::warn(format!(
                    "invalid search.{key} {value}; using {current}"
                )));
            }
        }
    }
    if let Some(value) = table.get("double_ctrl_interval") {
        match value
            .as_integer()
            .and_then(|millis| u32::try_from(millis).ok())
        {
            Some(millis) => search.double_ctrl_interval = millis,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid search.double_ctrl_interval {value}; using {}",
                search.double_ctrl_interval
            ))),
        }
    }
    if let Some(value) = table.get("priority_extensions") {
        match value.as_array() {
            Some(items) => {
                let mut extensions: Vec<String> = Vec::new();
                for (index, item) in items.iter().enumerate() {
                    let Some(text) = item.as_str() else {
                        diagnostics.push(Diagnostic::warn(format!(
                            "invalid search.priority_extensions[{index}] {item}; expected a string"
                        )));
                        continue;
                    };
                    let extension = text
                        .trim()
                        .trim_start_matches('*')
                        .trim_start_matches('.')
                        .to_lowercase();
                    if extension.is_empty() || extension.chars().any(char::is_whitespace) {
                        diagnostics.push(Diagnostic::warn(format!(
                            "invalid search.priority_extensions[{index}] {item}; ignored"
                        )));
                        continue;
                    }
                    if !extensions.iter().any(|known| known == &extension) {
                        extensions.push(extension);
                    }
                }
                search.priority_extensions = extensions;
            }
            None => diagnostics.push(Diagnostic::warn(
                "search.priority_extensions is not an array; ignoring",
            )),
        }
    }
    if let Some(value) = table.get("filters") {
        match value.as_array() {
            Some(items) => {
                let mut filters = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    // A filter that cannot be read is left out with a warning
                    // rather than taking the whole section with it.
                    let read = match item.clone().try_into::<SearchFilter>() {
                        Ok(mut filter) => {
                            filter.name = filter.name.trim().to_string();
                            filter.macro_name = filter
                                .macro_name
                                .take()
                                .map(|macro_name| macro_name.trim().to_string())
                                .filter(|macro_name| !macro_name.is_empty());
                            if filter.name.is_empty() {
                                Err("a filter needs a name".to_string())
                            } else {
                                Ok(filter)
                            }
                        }
                        Err(error) => Err(error.to_string()),
                    };
                    match read {
                        Ok(filter) => filters.push(filter),
                        Err(message) => diagnostics.push(Diagnostic::warn(format!(
                            "invalid search.filters[{index}]: {message}"
                        ))),
                    }
                }
                search.filters = filters;
            }
            None => {
                diagnostics.push(Diagnostic::warn("search.filters is not an array; ignoring"));
            }
        }
    }
    warn_unknown_keys(
        table,
        &[
            "backend",
            "double_ctrl",
            "double_ctrl_interval",
            "show_apps",
            "apps_first",
            "priority_chinese",
            "priority_extensions",
            "history",
            "remember_visits",
            "filters_bar",
            "topmost",
            "filters",
        ],
        "search.",
        diagnostics,
    );
}

fn read_launcher(table: &toml::Table, launcher: &mut Launcher, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("hotkey") {
        match value.as_str() {
            Some(hotkey) if !hotkey.trim().is_empty() => launcher.hotkey = hotkey.to_string(),
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid launcher.hotkey {value}; using {:?}",
                launcher.hotkey
            ))),
        }
    }
    if let Some(value) = table.get("position_remember") {
        match value.as_bool() {
            Some(flag) => launcher.position_remember = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid launcher.position_remember {value}; using {}",
                launcher.position_remember
            ))),
        }
    }
    warn_unknown_keys(
        table,
        &["hotkey", "position_remember"],
        "launcher.",
        diagnostics,
    );
}

/// Read a TOML array of strings, warning about (and skipping) any non-string
/// element. Returns `None` 鈥?with a warning 鈥?when the value is not an array,
/// so the caller keeps its current value.
fn read_string_array(
    value: &toml::Value,
    field: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Vec<String>> {
    match value.as_array() {
        Some(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(entry) => out.push(entry.to_string()),
                    None => diagnostics.push(Diagnostic::warn(format!(
                        "ignoring non-string entry {item} in {field}"
                    ))),
                }
            }
            Some(out)
        }
        None => {
            diagnostics.push(Diagnostic::warn(format!(
                "{field} is not an array; ignoring"
            )));
            None
        }
    }
}

fn read_diagnostics(
    table: &toml::Table,
    diag: &mut Diagnostics,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(value) = table.get("runtime_log") {
        match value.as_bool() {
            Some(enabled) => diag.runtime_log = enabled,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.runtime_log {value}; using {}",
                diag.runtime_log
            ))),
        }
    }
    if let Some(value) = table.get("log_max_file_mb") {
        match value.as_integer() {
            Some(megabytes) => {
                diag.log_max_file_mb = u64::try_from(megabytes.clamp(1, 10_240)).unwrap_or(50)
            }
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.log_max_file_mb {value}; using {}",
                diag.log_max_file_mb
            ))),
        }
    }
    if let Some(value) = table.get("log_max_total_mb") {
        match value.as_integer() {
            Some(megabytes) => {
                diag.log_max_total_mb = u64::try_from(megabytes.clamp(1, 102_400)).unwrap_or(200)
            }
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.log_max_total_mb {value}; using {}",
                diag.log_max_total_mb
            ))),
        }
    }
    if let Some(value) = table.get("store") {
        match value.as_table() {
            Some(store) => read_diagnostics_store(store, &mut diag.store, diagnostics),
            None => diagnostics.push(Diagnostic::warn(
                "[diagnostics.store] is not a table; ignoring",
            )),
        }
    }
    warn_unknown_keys(
        table,
        &[
            "runtime_log",
            "log_max_file_mb",
            "log_max_total_mb",
            "store",
        ],
        "diagnostics.",
        diagnostics,
    );
}

fn read_diagnostics_store(
    table: &toml::Table,
    store: &mut DiagnosticsStore,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(value) = table.get("log_all_queries") {
        match value.as_bool() {
            Some(flag) => store.log_all_queries = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.store.log_all_queries {value}; using {}",
                store.log_all_queries
            ))),
        }
    }
    if let Some(value) = table.get("slow_query_ms") {
        match value.as_integer() {
            Some(ms) if ms >= 0 => store.slow_query_ms = ms as u64,
            _ => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.store.slow_query_ms {value}; using {}",
                store.slow_query_ms
            ))),
        }
    }
    if let Some(value) = table.get("log_redb_ops") {
        match value.as_bool() {
            Some(flag) => store.log_redb_ops = flag,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid diagnostics.store.log_redb_ops {value}; using {}",
                store.log_redb_ops
            ))),
        }
    }
    warn_unknown_keys(
        table,
        &["log_all_queries", "slow_query_ms", "log_redb_ops"],
        "diagnostics.store.",
        diagnostics,
    );
}

/// Reads `[organize]`: the folder organizer's rules.
fn read_organize(table: &toml::Table, organize: &mut Organize, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("rules") {
        match value.as_array() {
            Some(rules) => {
                organize.rules.clear();
                for (index, value) in rules.iter().enumerate() {
                    match value.clone().try_into::<OrganizeRule>() {
                        Ok(rule) => organize.rules.push(rule),
                        Err(error) => diagnostics.push(Diagnostic::warn(format!(
                            "invalid organize.rules[{index}]: {error}"
                        ))),
                    }
                }
            }
            None => diagnostics.push(Diagnostic::warn("organize.rules is not an array; ignoring")),
        }
    }
    warn_unknown_keys(table, &["rules"], "organize.", diagnostics);
}

/// Reads `[archive]`: which program unpacks an archive.
fn read_archive(table: &toml::Table, archive: &mut Archive, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("tool") {
        match value.as_str().and_then(ArchiveTool::parse) {
            Some(tool) => archive.tool = tool,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid archive.tool {value}; using \"{}\"",
                archive.tool.as_str()
            ))),
        }
    }
    warn_unknown_keys(table, &["tool"], "archive.", diagnostics);
}

/// Reads `[context_menu]`: which rows each right-click menu shows and in what
/// order. The row keys are the explorer's own; a key this build does not know
/// is kept in the lists (a newer build's row survives a downgrade) but is
/// ignored by the menus.
fn read_context_menu(
    table: &toml::Table,
    menu: &mut ContextMenu,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(value) = table.get("preset") {
        match value.as_str().and_then(MenuPreset::parse) {
            Some(preset) => menu.preset = preset,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid context_menu.preset {value}; using \"{}\"",
                menu.preset.as_str()
            ))),
        }
    }
    for (key, target) in [
        ("hidden_files", &mut menu.hidden_files),
        ("hidden_folders", &mut menu.hidden_folders),
        ("hidden_background", &mut menu.hidden_background),
        ("order_files", &mut menu.order_files),
        ("order_folders", &mut menu.order_folders),
        ("order_background", &mut menu.order_background),
    ] {
        if let Some(value) = table.get(key) {
            match value.as_array() {
                Some(items) => {
                    if items.iter().all(toml::Value::is_str) {
                        *target = items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect();
                    } else {
                        diagnostics.push(Diagnostic::warn(format!(
                            "invalid context_menu.{key} {value}; expected a list of row names"
                        )));
                    }
                }
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid context_menu.{key} {value}; expected a list of row names"
                ))),
            }
        }
    }
    warn_unknown_keys(
        table,
        &[
            "preset",
            "hidden_files",
            "hidden_folders",
            "hidden_background",
            "order_files",
            "order_folders",
            "order_background",
        ],
        "context_menu.",
        diagnostics,
    );
}

/// Reads `[space_map]`: how the treemap colours its tiles, and the colours by
/// size.
/// Reads `[advanced]`, the opt-in feature switches.
fn read_advanced(table: &toml::Table, advanced: &mut Advanced, diagnostics: &mut Vec<Diagnostic>) {
    let mut read_bool = |key: &str, slot: &mut bool| {
        if let Some(value) = table.get(key) {
            match value.as_bool() {
                Some(flag) => *slot = flag,
                None => diagnostics.push(Diagnostic::warn(format!(
                    "invalid advanced.{key} {value}; using {slot}"
                ))),
            }
        }
    };
    read_bool("autorun_enabled", &mut advanced.autorun_enabled);
    read_bool("quickmenu_enabled", &mut advanced.quickmenu_enabled);
    warn_unknown_keys(
        table,
        &["autorun_enabled", "quickmenu_enabled"],
        "advanced.",
        diagnostics,
    );
}

fn read_space_map(table: &toml::Table, map: &mut SpaceMap, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(value) = table.get("color") {
        match value.as_str().and_then(SpaceMapColor::parse) {
            Some(color) => map.color = color,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid space_map.color {value}; using \"{}\"",
                map.color.as_str()
            ))),
        }
    }
    if let Some(value) = table.get("bands_gb") {
        match read_gigabyte_bands(value) {
            Some(bands) => map.bands_gb = bands,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid space_map.bands_gb {value}; expected three descending gigabytes, like [10, 5, 1]"
            ))),
        }
    }
    if let Some(value) = table.get("colors") {
        match read_band_colours(value) {
            Some(colors) => map.colors = colors,
            None => diagnostics.push(Diagnostic::warn(format!(
                "invalid space_map.colors {value}; expected four #rrggbb colours"
            ))),
        }
    }
    warn_unknown_keys(
        table,
        &["color", "bands_gb", "colors"],
        "space_map.",
        diagnostics,
    );
}

// Three positive gigabytes, largest first.
fn read_gigabyte_bands(value: &toml::Value) -> Option<[u32; 3]> {
    let array = value.as_array()?;
    if array.len() != 3 {
        return None;
    }
    let mut bands = [0_u32; 3];
    for (slot, value) in bands.iter_mut().zip(array) {
        let band = u32::try_from(value.as_integer()?).ok()?;
        if band == 0 || band > 100_000 {
            return None;
        }
        *slot = band;
    }
    (bands[0] > bands[1] && bands[1] > bands[2]).then_some(bands)
}

// Four hex colours, one per band plus the one under the smallest threshold.
fn read_band_colours(value: &toml::Value) -> Option<[String; 4]> {
    let array = value.as_array()?;
    if array.len() != 4 {
        return None;
    }
    let mut colors: [String; 4] = Default::default();
    for (slot, value) in colors.iter_mut().zip(array) {
        let color = value.as_str()?.trim();
        if !is_hex_colour(color) {
            return None;
        }
        *slot = color.to_string();
    }
    Some(colors)
}

/// Emit a warning for every key in `table` that is not a known key. `prefix` is/// prepended for nested tables (e.g. `"theme."`) so messages point at the
/// offending path.
fn warn_unknown_keys(
    table: &toml::Table,
    known: &[&str],
    prefix: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            diagnostics.push(Diagnostic::warn(format!(
                "unknown config key {prefix}{key}; ignoring"
            )));
        }
    }
}

/// Generate the JSON Schema for [`Config`] as pretty JSON. Backs both
/// `nohrs config schema` and the committed `docs/config.schema.json`.
///
/// The schema is normalized so the output is portable and byte-for-byte stable:
///
/// * Object keys are sorted, so the result does not depend on whether
///   `serde_json`'s `preserve_order` feature is enabled (it is in the GUI binary
///   but not in a `nohrs-core`-only build, via Cargo feature unification);
///   otherwise the committed file and `nohrs config schema` would disagree.
/// * Schemars' Rust-specific integer `format`s (e.g. `uint64`) are dropped:
///   they are not standard JSON Schema draft 2020-12 formats, and `type` +
///   `minimum` already capture the constraint. Standard string formats are kept.
///
/// There are no `required` arrays: every field is `#[serde(default)]`, so the
/// loader (and a conforming editor) accepts a file that omits any section.
/// Array element order (enum variants) is left untouched.
pub fn json_schema_string() -> serde_json::Result<String> {
    let schema = schemars::schema_for!(Config);
    let value = serde_json::to_value(&schema)?;
    serde_json::to_string_pretty(&normalize_schema(value))
}

/// Rust integer `format` values schemars emits that are not standard JSON Schema.
const RUST_INT_FORMATS: &[&str] = &[
    "uint", "uint8", "uint16", "uint32", "uint64", "uint128", "int", "int8", "int16", "int32",
    "int64", "int128",
];

pub(crate) fn normalize_schema(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            let mut normalized = serde_json::Map::new();
            for (key, child) in entries {
                if key == "format"
                    && child
                        .as_str()
                        .is_some_and(|format| RUST_INT_FORMATS.contains(&format))
                {
                    continue;
                }
                normalized.insert(key, normalize_schema(child));
            }
            serde_json::Value::Object(normalized)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(normalize_schema).collect())
        }
        other => other,
    }
}

/// Read `path` and parse it, returning [`Config::default`] with no diagnostics
/// when the file does not exist (a missing config is normal, not an error).
pub fn load_from_path(path: &Path) -> (Config, Vec<Diagnostic>) {
    // Config is read synchronously at startup, before the GPUI foreground loop
    // runs, so blocking I/O here cannot stall rendering.
    #[allow(clippy::disallowed_methods)]
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let (mut config, mut diagnostics) = Config::from_toml_str(&contents);
            apply_theme_file(
                &mut config,
                path.parent().unwrap_or_else(|| Path::new(".")),
                &mut diagnostics,
            );
            (config, diagnostics)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (Config::default(), Vec::new())
        }
        Err(error) => (
            Config::default(),
            vec![Diagnostic::error(format!(
                "could not read {}: {error}",
                path.display()
            ))],
        ),
    }
}

/// Loads the main, appearance, and search files into one validated configuration.
pub fn load_from_files(main: &Path, appearance: &Path, search: &Path) -> (Config, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let mut table = read_config_table(main, &mut diagnostics);
    let appearance_table = read_config_table(appearance, &mut diagnostics);
    let search_table = read_config_table(search, &mut diagnostics);

    for key in ["theme", "space_map"] {
        if let Some(value) = appearance_table.get(key) {
            merge_table_value(&mut table, key, value.clone());
        }
    }
    if let Some(colors) = appearance_table
        .get("ui")
        .and_then(|ui| ui.get("file_type_colors"))
    {
        let ui = table
            .entry("ui")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let Some(ui) = ui.as_table_mut() {
            ui.insert("file_type_colors".into(), colors.clone());
        }
    }
    for key in ["indexing", "search"] {
        if let Some(value) = search_table.get(key) {
            merge_table_value(&mut table, key, value.clone());
        }
    }

    let source = toml::to_string(&toml::Value::Table(table)).unwrap_or_default();
    let (mut config, mut parse_diagnostics) = Config::from_toml_str(&source);
    diagnostics.append(&mut parse_diagnostics);
    apply_theme_file(
        &mut config,
        main.parent().unwrap_or_else(|| Path::new(".")),
        &mut diagnostics,
    );
    (config, diagnostics)
}

// Read once at startup, before the GPUI foreground loop runs (the same call path as
// `load_from_path`), and again on the UI thread whenever the file changes: the hot
// reload in `nohrs-pages/src/root.rs:672` calls `load_from_files` inside `update_in`.
// Registered in docs/Clippy基线清理-规格.md §7.
#[allow(clippy::disallowed_methods)]
fn read_config_table(path: &Path, diagnostics: &mut Vec<Diagnostic>) -> toml::Table {
    match std::fs::read_to_string(path) {
        Ok(contents) => match contents.parse::<toml::Table>() {
            Ok(table) => table,
            Err(error) => {
                diagnostics.push(Diagnostic::error(format!(
                    "failed to parse {}: {error}",
                    path.display()
                )));
                toml::Table::new()
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(error) => {
            diagnostics.push(Diagnostic::error(format!(
                "could not read {}: {error}",
                path.display()
            )));
            toml::Table::new()
        }
    }
}

fn merge_table_value(table: &mut toml::Table, key: &str, value: toml::Value) {
    match (table.get_mut(key), value) {
        (Some(toml::Value::Table(current)), toml::Value::Table(incoming)) => {
            for (key, value) in incoming {
                merge_table_value(current, &key, value);
            }
        }
        (_, value) => {
            table.insert(key.to_string(), value);
        }
    }
}

/// Log all diagnostics and return the first error message (if any) so the caller
/// can surface it in the UI. Warnings are logged but never returned.
pub fn report_diagnostics(diagnostics: &[Diagnostic]) -> Option<String> {
    let mut first_error = None;
    for diagnostic in diagnostics {
        match diagnostic.level {
            DiagnosticLevel::Warning => tracing::warn!("config: {}", diagnostic.message),
            DiagnosticLevel::Error => {
                tracing::error!("config: {}", diagnostic.message);
                if first_error.is_none() {
                    first_error = Some(diagnostic.message.clone());
                }
            }
        }
    }
    first_error
}

#[cfg(test)]
// Rust 2024 made `std::env::set_var` unsafe; these tests must mutate the
// process environment to exercise env-var config overrides.
#[allow(clippy::unwrap_used, clippy::disallowed_methods, unsafe_code)]
mod tests {
    use super::*;
    use crate::config::test_env::env_lock;

    fn errors(diagnostics: &[Diagnostic]) -> Vec<&str> {
        diagnostics
            .iter()
            .filter(|d| d.level == DiagnosticLevel::Error)
            .map(|d| d.message.as_str())
            .collect()
    }

    #[test]
    fn split_files_override_the_main_configuration_by_category() {
        let directory = tempfile::tempdir().unwrap();
        let main = directory.path().join("config.toml");
        let appearance = directory.path().join("appearance.toml");
        let search = directory.path().join("search.toml");
        std::fs::write(
            &main,
            "[theme]\naccent = \"red\"\n[search]\nbackend = \"auto\"\n",
        )
        .unwrap();
        std::fs::write(
            &appearance,
            "[theme]\naccent = \"blue\"\n[space_map]\ncolor = \"kind\"\n",
        )
        .unwrap();
        std::fs::write(&search, "[search]\nbackend = \"ripgrep\"\n").unwrap();

        let (config, diagnostics) = load_from_files(&main, &appearance, &search);

        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.theme.accent, "blue");
        assert_eq!(config.space_map.color, SpaceMapColor::Kind);
        assert_eq!(config.search.backend, SearchBackend::Ripgrep);
    }
    #[test]
    fn defaults_match_spec() {
        let config = Config::default();
        assert_eq!(config.schema_version, 1);
        assert_eq!(config.theme.mode, ThemeMode::Dark);
        assert_eq!(config.theme.accent, "orange");
        assert_eq!(config.ui.default_sort, SortOrder::Name);
        assert!(!config.ui.show_hidden);
        assert_eq!(config.ui.icon_pack, "default");
        assert!(config.ui.fixed_header);
        assert_eq!(config.ui.list_row_height, ListRowHeight::Standard);
        assert!(!config.ui.zebra_rows);
        assert!(!config.ui.selection_outline);
        assert_eq!(config.ui.double_click_empty, DoubleClickEmpty::None);
        assert!(!config.ui.show_sync_status);
        assert!(!config.ui.show_vcs_status);
        assert_eq!(config.ui.sort_method, SortMethod::LocaleNumeric);
        assert!(!config.ui.folders_sort_by_name);
        assert_eq!(config.ui.ignore_list, default_ignore_list());
        assert_eq!(config.ui.max_column_width, 0);
        assert_eq!(config.ui.icon_mode, IconMode::Associated);
        assert!(!config.ui.drag_copies);
        assert!(config.ui.confirm_permanent_delete);
        assert_eq!(
            config.ui.directory_menu_position,
            DirectoryMenuPosition::Cursor
        );
        assert_eq!(config.indexing.source, IndexSource::Auto);
        assert!(config.indexing.volumes.is_empty());
        assert!(config.indexing.exclude.enabled);
        assert!(!config.indexing.exclude.hidden);
        assert!(!config.indexing.exclude.system);
        assert!(config.indexing.exclude.include_only.is_empty());
        assert!(config.indexing.exclude.masks.is_empty());
    }

    #[test]
    fn sorting_icon_and_operation_settings_parse() {
        let toml = r#"
            [ui]
            sort_method = "lowercase_numeric"
            folders_sort_by_name = true
            ignore_list = ["*.tmp", "pagefile.sys"]
            max_column_width = 240
            icon_mode = "standard"
            drag_copies = true
            confirm_permanent_delete = false
            directory_menu_position = "list_top_left"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.ui.sort_method, SortMethod::LowercaseNumeric);
        assert!(config.ui.folders_sort_by_name);
        assert_eq!(config.ui.ignore_list, ["*.tmp", "pagefile.sys"]);
        assert_eq!(config.ui.max_column_width, 240);
        assert_eq!(config.ui.icon_mode, IconMode::Standard);
        assert!(config.ui.drag_copies);
        assert!(!config.ui.confirm_permanent_delete);
        assert_eq!(
            config.ui.directory_menu_position,
            DirectoryMenuPosition::ListTopLeft
        );
    }

    #[test]
    fn invalid_sorting_settings_warn_and_keep_the_defaults() {
        let toml = r#"
            [ui]
            sort_method = "alphabetical"
            icon_mode = "pretty"
            max_column_width = 99999
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert_eq!(config.ui.sort_method, SortMethod::LocaleNumeric);
        assert_eq!(config.ui.icon_mode, IconMode::Associated);
        assert_eq!(config.ui.max_column_width, 0);
        let warnings: Vec<&str> = diagnostics
            .iter()
            .filter(|d| d.level == DiagnosticLevel::Warning)
            .map(|d| d.message.as_str())
            .collect();
        assert!(
            warnings.iter().any(|m| m.contains("ui.sort_method")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|m| m.contains("ui.icon_mode")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|m| m.contains("ui.max_column_width")),
            "{warnings:?}"
        );
    }

    #[test]
    fn the_ignore_list_matches_names_and_globs_without_case() {
        let ignored = |pattern: &str, name: &str| {
            let patterns = [pattern.to_string()];
            name_is_ignored(&patterns, name)
        };
        assert!(ignored("pagefile.sys", "PAGEFILE.SYS"));
        assert!(!ignored("pagefile.sys", "pagefile.sys.txt"));
        assert!(ignored("*.tmp", "draft.TMP"));
        assert!(ignored("~$*", "~$report.docx"));
        assert!(!name_is_ignored(&[], "anything"));
        assert!(!ignored("  ", "anything"), "blank lines hide nothing");
    }

    #[test]
    fn list_appearance_and_status_settings_parse() {
        let toml = r#"
            [ui]
            fixed_header = false
            list_row_height = "relaxed"
            zebra_rows = true
            selection_outline = true
            double_click_empty = "back"
            show_sync_status = true
            show_vcs_status = true
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!config.ui.fixed_header);
        assert_eq!(config.ui.list_row_height, ListRowHeight::Relaxed);
        assert!(config.ui.zebra_rows);
        assert!(config.ui.selection_outline);
        assert_eq!(config.ui.double_click_empty, DoubleClickEmpty::Back);
        assert!(config.ui.show_sync_status);
        assert!(config.ui.show_vcs_status);
    }

    #[test]
    fn invalid_list_appearance_settings_warn_and_keep_the_defaults() {
        let toml = r#"
            [ui]
            list_row_height = "huge"
            double_click_empty = "double"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert_eq!(config.ui.list_row_height, ListRowHeight::Standard);
        assert_eq!(config.ui.double_click_empty, DoubleClickEmpty::None);
        let warnings: Vec<&str> = diagnostics
            .iter()
            .filter(|d| d.level == DiagnosticLevel::Warning)
            .map(|d| d.message.as_str())
            .collect();
        assert!(
            warnings.iter().any(|m| m.contains("ui.list_row_height")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|m| m.contains("ui.double_click_empty")),
            "{warnings:?}"
        );
    }

    #[test]
    fn row_heights_run_compact_standard_relaxed() {
        assert_eq!(
            ListRowHeight::Standard.row_height(),
            crate::config::BASE_ROW_HEIGHT
        );
        assert!(ListRowHeight::Compact.row_height() < ListRowHeight::Standard.row_height());
        assert!(ListRowHeight::Standard.row_height() < ListRowHeight::Relaxed.row_height());
    }

    #[test]
    fn double_click_empty_round_trips_through_its_names() {
        for action in [
            DoubleClickEmpty::None,
            DoubleClickEmpty::Back,
            DoubleClickEmpty::Up,
        ] {
            assert_eq!(DoubleClickEmpty::parse(action.as_str()), Some(action));
        }
        assert_eq!(DoubleClickEmpty::parse("double"), None);
        for height in [
            ListRowHeight::Compact,
            ListRowHeight::Standard,
            ListRowHeight::Relaxed,
        ] {
            assert_eq!(ListRowHeight::parse(height.as_str()), Some(height));
        }
        assert_eq!(ListRowHeight::parse("huge"), None);
    }

    #[test]
    fn parses_full_config() {
        let toml = r##"
            schema_version = 1
            [theme]
            mode = "dark"
            accent = "#ff8800"
            [ui]
            app_name = "My Files"
            default_sort = "modified"
            default_sort_descending = true
            show_hidden = true
            icon_pack = "nerd"
        "##;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.theme.mode, ThemeMode::Dark);
        assert_eq!(config.theme.accent, "#ff8800");
        assert_eq!(config.ui.default_sort, SortOrder::Modified);
        assert_eq!(config.ui.app_name, "My Files");
        assert!(config.ui.default_sort_descending);
        assert!(config.ui.show_hidden);
        assert_eq!(config.ui.icon_pack, "nerd");
    }

    #[test]
    fn parses_diagnostics_store() {
        let toml = r#"
            [diagnostics.store]
            log_all_queries = true
            slow_query_ms = 50
            log_redb_ops = true
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(config.diagnostics.store.log_all_queries);
        assert_eq!(config.diagnostics.store.slow_query_ms, 50);
        assert!(config.diagnostics.store.log_redb_ops);
    }

    #[test]
    fn parses_p2_sections() {
        let toml = r#"
            [indexing]
            mode = "always-on"
            source = "everything"
            volumes = ["C:", "D:\\"]
            [indexing.exclude]
            enabled = false
            hidden = true
            system = true
            paths = ["/tmp", "node_modules"]
            globs = ["**/target/**"]
            include_only = ["*.pdf", "*.docx"]
            masks = ["*.tmp"]
            [search]
            backend = "tantivy"
            [launcher]
            hotkey = "Ctrl+Space"
            position_remember = false
            [plugins]
            core = ["git", "calculator"]
            community = ["user/repo"]
            [keybindings]
            quit = "ctrl-q"
            search = "ctrl-f"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.indexing.mode, IndexingMode::AlwaysOn);
        assert_eq!(config.indexing.source, IndexSource::Everything);
        assert_eq!(config.indexing.volumes, ["C:", "D:\\"]);
        assert!(!config.indexing.exclude.enabled);
        assert!(config.indexing.exclude.hidden);
        assert!(config.indexing.exclude.system);
        assert_eq!(config.indexing.exclude.paths, ["/tmp", "node_modules"]);
        assert_eq!(config.indexing.exclude.globs, ["**/target/**"]);
        assert_eq!(config.indexing.exclude.include_only, ["*.pdf", "*.docx"]);
        assert_eq!(config.indexing.exclude.masks, ["*.tmp"]);
        assert_eq!(config.search.backend, SearchBackend::Tantivy);
        assert_eq!(config.launcher.hotkey, "Ctrl+Space");
        assert!(!config.launcher.position_remember);
        assert_eq!(config.plugins.core, ["git", "calculator"]);
        assert_eq!(config.plugins.community, ["user/repo"]);
        assert_eq!(
            config.keybindings.bindings.get("quit").map(String::as_str),
            Some("ctrl-q")
        );
        assert_eq!(
            config
                .keybindings
                .bindings
                .get("search")
                .map(String::as_str),
            Some("ctrl-f")
        );
    }

    #[test]
    fn p2_sections_reject_bad_values_leniently() {
        let toml = r#"
            [indexing]
            mode = "turbo"
            source = "cloud"
            [indexing.exclude]
            paths = "not-an-array"
            globs = [1, "ok"]
            [search]
            backend = "grep"
            [launcher]
            hotkey = ""
            position_remember = "yes"
            [plugins]
            core = "git"
            [keybindings]
            quit = 7
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        // No fatal errors: bad fields fall back to defaults.
        assert!(errors(&diagnostics).is_empty());
        assert_eq!(config.indexing.mode, IndexingMode::Auto);
        assert_eq!(config.indexing.source, IndexSource::Auto);
        assert!(config.indexing.exclude.paths.is_empty());
        // The non-string array entry is skipped; the valid one is kept.
        assert_eq!(config.indexing.exclude.globs, ["ok"]);
        assert_eq!(config.search.backend, SearchBackend::Auto);
        assert_eq!(config.launcher.hotkey, Config::default().launcher.hotkey);
        assert!(config.launcher.position_remember);
        assert!(config.plugins.core.is_empty());
        assert!(config.keybindings.bindings.is_empty());
        // mode, source, paths(not array), globs(one bad entry), backend,
        // hotkey, position_remember, plugins.core(not array), keybindings.quit.
        assert_eq!(diagnostics.len(), 9);
    }

    #[test]
    fn the_search_window_and_the_system_folders_have_their_defaults() {
        let config = Config::default();
        assert!(config.search.double_ctrl);
        assert_eq!(config.search.double_ctrl_interval, 300);
        assert!(config.search.show_apps);
        assert!(!config.search.apps_first, "programs follow the best match");
        assert!(config.search.priority_chinese, "Chinese names come first");
        assert_eq!(
            config.search.priority_extensions,
            ["exe", "max", "txt"],
            "programs, 3ds Max projects and text files come first"
        );
        assert!(config.search.history, "recent searches are remembered");
        assert!(config.search.remember_visits);
        assert!(config.search.filters_bar);
        assert!(config.search.topmost);
        let names: Vec<&str> = config
            .search
            .filters
            .iter()
            .map(|filter| filter.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "所有",
                "文件夹",
                "文件",
                "视频",
                "图片",
                "音频",
                "文档",
                "压缩包",
                "程序"
            ]
        );
        // Every kind of file has a colour of its own for its button; the one
        // that narrows nothing takes the palette's accent.
        assert_eq!(config.search.filters[0].color_hex(), None);
        assert_eq!(config.search.filters[3].color_hex(), Some("#8b5cf6"));
        assert_eq!(config.search.filters[8].color_hex(), Some("#22c55e"));
        // Off, like the hidden and system attributes beside it: nothing a
        // search answered with yesterday is left out after an update.
        assert!(!config.indexing.exclude.system_folders);
        assert_eq!(config.indexing.exclude.system_sets, SystemFolderSet::ALL);
    }

    #[test]
    fn the_search_window_settings_and_the_filters_parse() {
        let toml = r#"
            [search]
            double_ctrl = false
            double_ctrl_interval = 400
            show_apps = false
            apps_first = true
            priority_chinese = false
            priority_extensions = ["EXE", "*.max", ".txt", "txt", "psd"]
            history = false
            remember_visits = false
            filters_bar = false
            topmost = false
            filters = [
                { name = " 我的视频 ", search = "ext:mp4;mkv", macro = "myvideo", color = " #10b981 ", key = "ctrl-alt-v", match_case = true, ignore_whitespace = true, sort = "size", descending = true },
                { name = "不过滤", search = "", macro = "  " },
            ]
            [indexing.exclude]
            system_folders = true
            system_sets = ["temp", "old-windows"]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!config.search.double_ctrl);
        assert_eq!(config.search.double_ctrl_interval, 400);
        assert!(!config.search.show_apps);
        assert!(config.search.apps_first);
        assert!(!config.search.priority_chinese);
        assert_eq!(
            config.search.priority_extensions,
            ["exe", "max", "txt", "psd"],
            "suffixes are trimmed, lowercased and deduplicated"
        );
        assert!(!config.search.history);
        assert!(!config.search.remember_visits);
        assert!(!config.search.filters_bar);
        assert!(!config.search.topmost);

        let filters = &config.search.filters;
        assert_eq!(filters.len(), 2);
        // Trimmed on the way in: the name is what the button shows.
        assert_eq!(filters[0].name, "我的视频");
        assert_eq!(filters[0].search, "ext:mp4;mkv");
        assert_eq!(filters[0].macro_name.as_deref(), Some("myvideo"));
        assert_eq!(filters[0].color_hex(), Some("#10b981"));
        assert_eq!(filters[0].key, "ctrl-alt-v");
        assert!(filters[0].match_case);
        assert!(!filters[0].match_whole_words);
        assert!(filters[0].ignore_whitespace);
        assert!(!filters[0].ignore_punctuation);
        assert_eq!(filters[0].sort, Some(SearchSort::Size));
        assert!(filters[0].descending);
        // A blank macro is no macro.
        assert_eq!(filters[1].macro_name, None);
        // A filter without a colour of its own takes the accent.
        assert_eq!(filters[1].color_hex(), None);
        assert_eq!(filters[1].sort, None);

        assert!(config.indexing.exclude.system_folders);
        assert_eq!(
            config.indexing.exclude.system_sets,
            [SystemFolderSet::Temp, SystemFolderSet::OldWindows]
        );
    }

    #[test]
    fn filters_that_cannot_be_read_are_left_out_with_a_warning() {
        let toml = r#"
            [search]
            double_ctrl = "yes"
            double_ctrl_interval = "fast"
            filters = [{ name = " " }, "mp4", { name = "ok", search = 3 }]
            [indexing.exclude]
            system_folders = "on"
            system_sets = ["temp", "recycle"]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(errors(&diagnostics).is_empty());
        // double_ctrl, its interval, one per unreadable filter, system_folders
        // and the unknown kind.
        assert_eq!(diagnostics.len(), 7);
        // The switches keep the defaults they started from.
        assert!(config.search.double_ctrl);
        assert_eq!(config.search.double_ctrl_interval, 300);
        assert!(
            config.search.filters.is_empty(),
            "a kept list is what the file says"
        );
        assert!(!config.indexing.exclude.system_folders);
        assert_eq!(config.indexing.exclude.system_sets, [SystemFolderSet::Temp]);
    }

    #[test]
    fn filters_round_trip_through_their_toml_line() {
        let read = |line: &str| -> Vec<SearchFilter> {
            let table: toml::Table = format!("filters = {line}").parse().expect("a line of TOML");
            table["filters"]
                .clone()
                .try_into()
                .expect("the line holds filters")
        };
        let builtins = SearchFilter::builtins();
        let line = SearchFilter::list_to_toml(&builtins);
        assert_eq!(read(&line), builtins);
        assert_eq!(SearchFilter::list_to_toml(&[]), "[]");
        // Only what is set is written, so a filter at its defaults is short.
        assert!(
            line.contains(
                r##"{ name = "文件夹", search = "folder:", macro = "folder", color = "#f59e0b" }"##
            ),
            "{line}"
        );
        assert!(!line.contains("match_"));
        // One filter a line: the array reads top to bottom.
        assert!(
            line.starts_with(
                "[\n    { name = \"所有\", search = \"\" },\n    { name = \"文件夹\","
            ) && line.ends_with("},\n]"),
            "{line}"
        );
        assert!(line.lines().count() > builtins.len());

        let one = SearchFilter {
            name: "a \"quoted\" 视频".to_string(),
            search: "x".to_string(),
            match_case: true,
            sort: Some(SearchSort::Modified),
            descending: true,
            ..SearchFilter::default()
        };
        assert_eq!(
            one.to_inline_toml(),
            r#"{ name = "a \"quoted\" 视频", search = "x", match_case = true, sort = "modified", descending = true }"#
        );
        assert_eq!(
            read(&SearchFilter::list_to_toml(std::slice::from_ref(&one))),
            std::slice::from_ref(&one)
        );

        // The file that shares them with another computer: one table each, and
        // only what is set in it.
        let exported = SearchFilter::export_toml(std::slice::from_ref(&one)).expect("a file");
        assert!(exported.starts_with("[[filter]]\nname = "), "{exported}");
        assert!(!exported.contains("match_path"));
        assert_eq!(SearchFilter::import_toml(&exported), Ok(vec![one]));
        assert_eq!(
            SearchFilter::export_toml(&[]).expect("no filters"),
            "filter = []\n"
        );
        assert_eq!(SearchFilter::import_toml("filter = []\n"), Ok(Vec::new()));
        assert!(SearchFilter::import_toml("filters = 1").is_err());
        assert!(SearchFilter::import_toml("[[filter]]\nname = 3\n").is_err());
    }

    #[test]
    fn diagnostics_store_rejects_bad_values_leniently() {
        let toml = r#"
            [diagnostics.store]
            slow_query_ms = -5
            log_all_queries = "yes"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(errors(&diagnostics).is_empty());
        // Bad values fall back to defaults.
        assert_eq!(config.diagnostics.store.slow_query_ms, 0);
        assert!(!config.diagnostics.store.log_all_queries);
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn explorer_section_parses_direction_and_sync() {
        let toml = r#"
            [explorer]
            split_direction = "horizontal"
            synced_panes = true
            close_inactive_tabs_on_exit = true
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.split_direction, SplitDirection::Horizontal);
        assert!(config.explorer.synced_panes);
        assert!(config.explorer.close_inactive_tabs_on_exit);
    }

    #[test]
    fn file_type_color_rules_parse_and_match_case_insensitive_wildcards() {
        let (config, diagnostics) = Config::from_toml_str(
            r##"
            [ui]
            file_type_colors = [
                { pattern = "*.webp;*.svg", color = "#ff8800" },
                { pattern = "README*", color = "#22aaff" },
            ]
            "##,
        );

        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.ui.file_type_colors.len(), 2);
        assert_eq!(Some(0xff8800), config.ui.file_type_color("photo.WEBP"));
        assert_eq!(Some(0xff8800), config.ui.file_type_color("icon.svg"));
        assert_eq!(Some(0x22aaff), config.ui.file_type_color("readme.md"));
        assert_eq!(None, config.ui.file_type_color("photo.png"));
    }

    #[test]
    fn invalid_file_type_color_rules_are_ignored_with_diagnostics() {
        let (config, diagnostics) = Config::from_toml_str(
            r##"
            [ui]
            file_type_colors = [
                { pattern = "*.txt", color = "#123456" },
                { pattern = "", color = "#abcdef" },
                { pattern = "*.bad", color = "red" },
            ]
            "##,
        );

        assert_eq!(1, config.ui.file_type_colors.len());
        assert_eq!("*.txt", config.ui.file_type_colors[0].pattern);
        assert_eq!(2, diagnostics.len());
    }

    #[test]
    fn explorer_section_parses_total_commander() {
        let toml = r#"
            [explorer]
            total_commander = 'C:\Tools\totalcmd\TOTALCMD64.EXE'
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            config.explorer.total_commander,
            r"C:\Tools\totalcmd\TOTALCMD64.EXE"
        );
        // Empty means "find it where it usually is installed".
        assert_eq!(Config::default().explorer.total_commander, "");
    }

    #[test]
    fn explorer_section_reads_the_copy_speed_limit() {
        let toml = r#"
            [explorer]
            copy_speed_limit_kib = 2048
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.copy_speed_limit_kib, 2048);
        // Zero is the default and means no cap.
        assert_eq!(Config::default().explorer.copy_speed_limit_kib, 0);

        // A negative or non-integer value warns and keeps the default.
        let (config, diagnostics) = Config::from_toml_str(
            r#"
            [explorer]
            copy_speed_limit_kib = -1
        "#,
        );
        assert_eq!(config.explorer.copy_speed_limit_kib, 0);
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn context_menu_section_reads_rows_and_presets() {
        let toml = r#"
            [context_menu]
            preset = "standard"
            hidden_files = ["batch_rename"]
            order_folders = ["copy_path", "open"]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.context_menu.preset, MenuPreset::Standard);
        assert_eq!(config.context_menu.hidden_files, vec!["batch_rename"]);
        assert_eq!(config.context_menu.order_folders, vec!["copy_path", "open"]);
        assert!(config.context_menu.hidden_folders.is_empty());

        // A preset this build does not know, and a list holding something that
        // is not a name, warn and keep the default.
        let (config, diagnostics) = Config::from_toml_str(
            r#"
            [context_menu]
            preset = "everything"
            hidden_background = [1, 2]
        "#,
        );
        assert_eq!(config.context_menu, ContextMenu::default());
        assert_eq!(errors(&diagnostics).len(), 0);
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn explorer_section_rejects_bad_values_leniently() {
        let toml = r#"
            [explorer]
            split_direction = "diagonal"
            synced_panes = "maybe"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(errors(&diagnostics).is_empty());
        // Bad values fall back to defaults.
        assert_eq!(config.explorer.split_direction, SplitDirection::Vertical);
        assert!(!config.explorer.synced_panes);
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn syntax_error_falls_back_without_panicking() {
        let (config, diagnostics) = Config::from_toml_str("this = = broken");
        assert_eq!(config, Config::default());
        assert_eq!(errors(&diagnostics).len(), 1);
    }

    #[test]
    fn out_of_range_value_warns_and_keeps_default() {
        let toml = r#"
            [theme]
            mode = "neon"
            [ui]
            default_sort = 42
            show_hidden = "yes"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        // No errors: the file still loads.
        assert!(errors(&diagnostics).is_empty());
        // Bad fields fall back to defaults; others are untouched.
        assert_eq!(config.theme.mode, ThemeMode::Dark);
        assert_eq!(config.ui.default_sort, SortOrder::Name);
        assert!(!config.ui.show_hidden);
        // Three warnings: mode, default_sort, show_hidden.
        assert_eq!(diagnostics.len(), 3);
    }

    #[test]
    fn unknown_keys_warn_but_load() {
        let toml = r#"
            mystery = 1
            [theme]
            mode = "light"
            shade = "x"
            [keybindings]
            quit = "ctrl-q"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(errors(&diagnostics).is_empty());
        assert_eq!(config.theme.mode, ThemeMode::Light);
        // `mystery` and `theme.shade` warn; `[keybindings]` is reserved and silent.
        let warnings: Vec<_> = diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(warnings.iter().any(|m| m.contains("mystery")));
        assert!(warnings.iter().any(|m| m.contains("theme.shade")));
        assert!(!warnings.iter().any(|m| m.contains("keybindings")));
    }

    #[test]
    fn future_schema_version_falls_back() {
        let (config, diagnostics) = Config::from_toml_str("schema_version = 99");
        assert_eq!(config, Config::default());
        assert_eq!(errors(&diagnostics).len(), 1);
        assert!(errors(&diagnostics)[0].contains("newer version"));
    }

    #[test]
    fn env_layer_overrides_file() {
        let (mut config, _) = Config::from_toml_str("[theme]\nmode = \"light\"");
        config.apply_override(&ConfigOverride {
            theme_mode: Some(ThemeMode::Dark),
            ..Default::default()
        });
        assert_eq!(config.theme.mode, ThemeMode::Dark);
    }

    #[test]
    fn override_is_sparse() {
        let mut config = Config::default();
        config.theme.accent = "green".into();
        config.apply_override(&ConfigOverride {
            ui_show_hidden: Some(true),
            ..Default::default()
        });
        // Only the provided field changes.
        assert!(config.ui.show_hidden);
        assert_eq!(config.theme.accent, "green");
    }

    #[test]
    fn parse_bool_accepts_common_spellings() {
        assert_eq!(parse_bool("TRUE"), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("maybe"), None);
    }

    #[test]
    fn default_template_round_trips() {
        let (config, diagnostics) = Config::from_toml_str(&Config::default_toml_template());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config, Config::default());
    }

    #[test]
    fn space_map_colours_follow_the_configured_bands() {
        const GB: u64 = 1024 * 1024 * 1024;
        let map = SpaceMap::default();
        assert_eq!(map.color_for_bytes(10 * GB), map.band_color(0));
        assert_eq!(map.color_for_bytes(5 * GB), map.band_color(1));
        assert_eq!(map.color_for_bytes(GB), map.band_color(2));
        assert_eq!(map.color_for_bytes(GB - 1), map.band_color(3));
        // The default palette is the red/orange/orange/green the settings page
        // shows, and it is valid.
        assert_eq!(map.colors[3], "#22c55e");
        assert!(map.is_valid());

        // A hand-edited palette is validated, not trusted: a wrong order of
        // the thresholds keeps the defaults and says why.
        let text = "[space_map]\ncolor = \"kind\"\nbands_gb = [1, 5, 10]\ncolors = [\"#123456\", \"nope\", \"#000000\", \"#ffffff\"]\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert_eq!(config.space_map.color, SpaceMapColor::Kind);
        assert_eq!(config.space_map.bands_gb, [10, 5, 1]);
        assert_eq!(config.space_map.colors[1], "#f97316");
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("space_map.bands_gb"))
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("space_map.colors"))
        );

        // A good hand-edited palette is used as it is, and the colours are
        // picked by the thresholds read.
        let text = "[space_map]\nbands_gb = [20, 8, 2]\ncolors = [\"#111111\", \"#222222\", \"#333333\", \"#444444\"]\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.space_map.bands_gb, [20, 8, 2]);
        assert_eq!(config.space_map.color_for_bytes(30 * GB), Some(0x111111));
        assert_eq!(config.space_map.color_for_bytes(3 * GB), Some(0x333333));
        assert_eq!(config.space_map.color_for_bytes(GB), Some(0x444444));
    }

    #[test]
    fn organize_section_reads_rules_with_defaults_for_what_is_left_out() {
        let toml = r#"
            [organize]
            rules = [
                { name = "Fotos por mês", extensions = ["jpg", "png"], into = "Fotos/{year}/{month}" },
                { min_size_kib = 1024, into = "Grandes", enabled = false },
            ]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.organize.rules.len(), 2);
        let photos = &config.organize.rules[0];
        assert_eq!(photos.name, "Fotos por mês");
        assert!(photos.enabled, "enabled by default");
        assert_eq!(photos.extensions, ["jpg", "png"]);
        assert_eq!(photos.into, "Fotos/{year}/{month}");
        assert_eq!(photos.min_size_kib, 0);
        assert_eq!(photos.older_than_days, 0);
        let large = &config.organize.rules[1];
        assert!(!large.enabled);
        assert_eq!(large.min_size_kib, 1024);
        assert_eq!(Config::default().organize.rules, Vec::new());

        // A rule that is not a table is reported and the others still load.
        let (config, diagnostics) =
            Config::from_toml_str("[organize]\nrules = [3, { into = \"X\" }]\n");
        assert_eq!(config.organize.rules.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn archive_tool_defaults_to_builtin_and_reads_every_spelling() {
        assert_eq!(ArchiveTool::default(), ArchiveTool::Builtin);
        assert_eq!(Config::default().archive.tool, ArchiveTool::Builtin);
        let (config, diagnostics) = Config::from_toml_str("[archive]\ntool = \"sevenzip\"\n");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.archive.tool, ArchiveTool::SevenZip);
        let (config, diagnostics) = Config::from_toml_str("[archive]\ntool = \"hatchzip\"\n");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.archive.tool, ArchiveTool::HatchZip);
        let (config, diagnostics) = Config::from_toml_str("[archive]\ntool = \"7z\"\n");
        assert_eq!(config.archive.tool, ArchiveTool::Builtin);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("archive.tool"))
        );
        assert_eq!(ArchiveTool::parse("builtin"), Some(ArchiveTool::Builtin));
        assert_eq!(ArchiveTool::parse("hatchzip"), Some(ArchiveTool::HatchZip));
        assert_eq!(ArchiveTool::parse("sevenzip"), Some(ArchiveTool::SevenZip));
        assert_eq!(ArchiveTool::parse("winrar"), None);
    }

    #[test]
    fn json_schema_is_generatable() {
        let schema = json_schema_string().unwrap();
        assert!(schema.contains("schema_version"));
        assert!(schema.contains("default_sort"));
    }

    #[test]
    fn schema_has_no_required_so_partial_configs_validate() {
        // The loader defaults every field (it overlays a parsed table onto
        // `Config::default`), so no section is required. The schema must agree,
        // otherwise editors reject files the app accepts.
        let schema = json_schema_string().unwrap();
        assert!(
            !schema.contains("\"required\""),
            "schema must not mark any field required"
        );
        let (config, diagnostics) = Config::from_toml_str("");
        assert_eq!(config, Config::default());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn committed_schema_is_up_to_date() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/config.schema.json");
        // Git may check the file out with CRLF (`core.autocrlf` on Windows);
        // the generator always writes LF.
        let committed = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let generated = json_schema_string().unwrap();
        assert_eq!(
            committed.trim_end(),
            generated.trim_end(),
            "docs/config.schema.json is stale; regenerate with `nohrs config schema > docs/config.schema.json`"
        );
    }

    // Snapshot of the field-by-field parser output, including the warning emitted
    // for an invalid value. Review/refresh with `cargo insta review` when the
    // parser's behavior intentionally changes.
    #[test]
    fn from_toml_str_output_snapshot() {
        let toml = r#"
            schema_version = 1
            [theme]
            mode = "neon"
            accent = "teal"
            [ui]
            show_hidden = true
            unknown_key = 1
        "#;
        let parsed = Config::from_toml_str(toml);
        insta::assert_debug_snapshot!(parsed);
    }

    #[test]
    fn advanced_section_reads_its_switches() {
        // The switch the settings page toggles is written into `[advanced]`; the
        // loader has to read that section back, or flipping it appears to do
        // nothing.
        let toml = "[advanced]\nautorun_enabled = true\nquickmenu_enabled = false\n";
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(config.advanced.autorun_enabled);
        assert!(!config.advanced.quickmenu_enabled);

        // Defaults: the start-up tasks are opt-in, the menu is on.
        assert_eq!(
            Advanced::default(),
            Advanced {
                autorun_enabled: false,
                quickmenu_enabled: true,
            }
        );
        // The template ships those same defaults, so a fresh file round-trips.
        let (fresh, diagnostics) = Config::from_toml_str(&Config::default_toml_template());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(fresh.advanced, Advanced::default());
    }

    #[test]
    fn animations_section_reads_its_switches() {
        // Both switches the settings page writes have to come back, or a
        // turned-off animation turns itself back on at the next start.
        let toml = "[animations]\nenabled = false\ntabs = false\ntab_animation_ms = 300\n";
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!config.animations.enabled);
        assert!(!config.animations.tabs);
        assert_eq!(config.animations.tab_animation_ms, 300);

        assert_eq!(
            Animations::default(),
            Animations {
                enabled: true,
                tabs: true,
                tab_animation_ms: 100,
            }
        );
        // The template ships the defaults, so a fresh file round-trips.
        let (fresh, diagnostics) = Config::from_toml_str(&Config::default_toml_template());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(fresh.animations, Animations::default());

        // A value that is not a boolean is a warning and leaves the default.
        let (config, diagnostics) = Config::from_toml_str("[animations]\nenabled = \"no\"\n");
        assert!(config.animations.enabled);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    }

    #[test]
    fn compact_section_reads_values_and_rejects_out_of_range() {
        let toml = r#"
            [compact]
            enabled = true
            hide_sidebar = false
            overlay = false
            animation_ms = 90
            edge_px = 999
            hide_delay_ms = "long"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(config.compact.enabled);
        assert!(!config.compact.hide_sidebar);
        assert!(config.compact.hide_preview);
        assert!(!config.compact.overlay);
        assert_eq!(config.compact.animation_ms, 90);
        assert_eq!(config.compact.edge_px, Compact::default().edge_px);
        assert_eq!(
            config.compact.hide_delay_ms,
            Compact::default().hide_delay_ms
        );
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn ui_reads_a_shell_property_column() {
        let toml = r#"
            [ui]
            property_column = "System.DateCreated"
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.ui.property_column, "System.DateCreated");
        assert_eq!(Config::default().ui.property_column, "");

        let (config, diagnostics) = Config::from_toml_str(
            r#"
            [ui]
            property_column = 3
        "#,
        );
        assert_eq!(config.ui.property_column, "");
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn ui_reads_several_shell_property_columns() {
        let toml = r#"
            [ui]
            property_columns = ["System.DateCreated", " System.Video.FrameWidth ", ""]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            config.ui.property_columns,
            ["System.DateCreated", "System.Video.FrameWidth"]
        );
        assert_eq!(Config::default().ui.property_columns, Vec::<String>::new());

        // Not an array: a warning, and the single column setting still works.
        let (config, diagnostics) = Config::from_toml_str(
            "[ui]\nproperty_column = \"System.Size\"\nproperty_columns = 3\n",
        );
        assert_eq!(config.ui.property_column, "System.Size");
        assert_eq!(config.ui.property_columns, Vec::<String>::new());
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn ui_reads_content_plugin_columns() {
        let toml = r#"
            [ui]
            plugin_columns = ["dirsizecalc:Size", " dirsizecalc:File Count ", "", 7]
        "#;
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            config.ui.plugin_columns,
            ["dirsizecalc:Size", "dirsizecalc:File Count"]
        );
        assert_eq!(Config::default().ui.plugin_columns, Vec::<String>::new());

        // Not an array: a warning, and no plugin columns.
        let (config, diagnostics) = Config::from_toml_str("[ui]\nplugin_columns = 3\n");
        assert_eq!(config.ui.plugin_columns, Vec::<String>::new());
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn theme_mode_parse_accepts_only_known_spellings() {
        assert_eq!(ThemeMode::parse("system"), Some(ThemeMode::System));
        assert_eq!(ThemeMode::parse("light"), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse("dark"), Some(ThemeMode::Dark));
        assert_eq!(ThemeMode::parse("Dark"), None);
        assert_eq!(ThemeMode::parse(""), None);
        assert_eq!(ThemeMode::parse("neon"), None);
    }

    #[test]
    fn a_theme_file_lays_its_values_over_the_inline_theme() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("forest.toml"),
            r##"
                name = "Forest"
                mode = "light"
                accent = "#123456"
                background = "#F0F7F0"
            "##,
        )
        .unwrap();
        let main = directory.path().join("config.toml");
        std::fs::write(
            &main,
            r#"
                [theme]
                file = "forest.toml"
                mode = "dark"
                accent = "orange"
            "#,
        )
        .unwrap();
        let (config, diagnostics) = load_from_path(&main);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.theme.mode, ThemeMode::Light, "the file wins");
        assert_eq!(config.theme.accent, "#123456");
        assert_eq!(config.theme.background, "#F0F7F0");
        // The path itself is kept, so a later write to the file is picked up by
        // the same `load_from_files` pass that reads the config.
        assert_eq!(config.theme.file, "forest.toml");
    }

    #[test]
    fn a_missing_or_wrong_theme_file_warns_and_keeps_the_inline_theme() {
        let directory = tempfile::tempdir().unwrap();
        let main = directory.path().join("config.toml");
        std::fs::write(
            &main,
            r#"
                [theme]
                file = "missing.toml"
                mode = "light"
                accent = "teal"
            "#,
        )
        .unwrap();
        let (config, diagnostics) = load_from_path(&main);
        assert_eq!(config.theme.mode, ThemeMode::Light);
        assert_eq!(config.theme.accent, "teal");
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].message.contains("does not exist"));

        std::fs::write(
            directory.path().join("broken.toml"),
            r##"
                mode = "neon"
                accent = "#12345"
                unknown = 1
            "##,
        )
        .unwrap();
        std::fs::write(
            &main,
            r#"
                [theme]
                file = "broken.toml"
                mode = "dark"
            "#,
        )
        .unwrap();
        let (config, diagnostics) = load_from_path(&main);
        assert_eq!(
            config.theme.mode,
            ThemeMode::Dark,
            "the bad file is skipped"
        );
        assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    }

    #[test]
    fn a_theme_file_is_parsed_field_by_field() {
        let (theme, warnings) = parse_theme_file(
            r##"
                name = "Night"
                mode = "system"
                accent = "purple"
                background = "#101418"
            "##,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(theme.name.as_deref(), Some("Night"));
        assert_eq!(theme.mode, Some(ThemeMode::System));
        assert_eq!(theme.accent.as_deref(), Some("purple"));
        assert_eq!(theme.background.as_deref(), Some("#101418"));

        // Only what is there overrides; an empty background is explicit.
        let (theme, warnings) = parse_theme_file("background = \"\"");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(theme.mode, None);
        assert_eq!(theme.background.as_deref(), Some(""));

        let (theme, warnings) = parse_theme_file("mode = \"neon\"\nunknown = true");
        assert!(theme.mode.is_none());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn sort_order_parse_accepts_only_known_spellings() {
        assert_eq!(SortOrder::parse("name"), Some(SortOrder::Name));
        assert_eq!(SortOrder::parse("modified"), Some(SortOrder::Modified));
        assert_eq!(SortOrder::parse("size"), Some(SortOrder::Size));
        assert_eq!(SortOrder::parse("kind"), Some(SortOrder::Kind));
        assert_eq!(SortOrder::parse("Size"), None);
        assert_eq!(SortOrder::parse("created"), None);
    }

    #[test]
    fn background_colour_and_tab_side_are_read_and_checked() {
        let (config, diagnostics) = Config::from_toml_str(
            "[theme]\nbackground = \"#101820\"\n[layout]\nvertical_tabs = true\nvertical_tabs_side = \"right\"\n",
        );
        assert_eq!(config.theme.background, "#101820");
        assert!(config.layout.vertical_tabs);
        assert_eq!(config.layout.vertical_tabs_side, DockSide::Right);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");

        // A colour that is not `#rrggbb`, and a tab column along an edge
        // (which cannot happen), are refused and the defaults kept.
        let (config, diagnostics) = Config::from_toml_str(
            "[theme]\nbackground = \"black\"\n[layout]\nvertical_tabs_side = \"top\"\n",
        );
        assert_eq!(config.theme.background, "");
        assert_eq!(config.layout.vertical_tabs_side, DockSide::Left);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");

        // An empty background is the palette's own, which is not a mistake.
        let (config, diagnostics) = Config::from_toml_str("[theme]\nbackground = \"\"\n");
        assert_eq!(config.theme.background, "");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn empty_config_is_defaults_without_diagnostics() {
        let (config, diagnostics) = Config::from_toml_str("");
        assert_eq!(config, Config::default());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn runtime_logging_is_opt_in_and_rejects_invalid_values() {
        for input in ["", "[diagnostics]\nruntime_log = false"] {
            let (config, warnings) = Config::from_toml_str(input);
            assert!(!config.diagnostics.runtime_log);
            assert!(warnings.is_empty());
        }
        let (config, warnings) = Config::from_toml_str("[diagnostics]\nruntime_log = true");
        assert!(config.diagnostics.runtime_log);
        assert!(warnings.is_empty());
        let (config, warnings) = Config::from_toml_str("[diagnostics]\nruntime_log = \"yes\"");
        assert!(!config.diagnostics.runtime_log);
        assert_eq!(1, warnings.len());
        assert!(warnings[0].message.contains("diagnostics.runtime_log"));
    }

    #[test]
    fn runtime_logging_setting_survives_save_and_reload() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        crate::config::write_default(&path).unwrap();
        assert!(!load_from_path(&path).0.diagnostics.runtime_log);
        for enabled in [true, false] {
            crate::config::set_value(&path, "diagnostics", "runtime_log", &enabled.to_string())
                .unwrap();
            let (config, warnings) = load_from_path(&path);
            assert_eq!(enabled, config.diagnostics.runtime_log);
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn only_schema_version_loads_clean() {
        let (config, diagnostics) = Config::from_toml_str("schema_version = 1");
        assert_eq!(config, Config::default());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn non_table_sections_warn_and_keep_defaults() {
        let (config, diagnostics) = Config::from_toml_str("theme = \"x\"\nui = 1");
        assert_eq!(config, Config::default());
        let warnings: Vec<_> = diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert!(warnings.iter().any(|m| m.contains("[theme]")));
        assert!(warnings.iter().any(|m| m.contains("[ui]")));
    }

    #[test]
    fn empty_accent_warns_and_keeps_default() {
        let toml = "[theme]\naccent = \"\"";
        let (config, diagnostics) = Config::from_toml_str(toml);
        assert_eq!(config.theme.accent, Config::default().theme.accent);
        assert!(diagnostics.iter().any(|d| d.message.contains("accent")));
    }

    #[test]
    fn apply_override_sets_every_field() {
        let mut config = Config::default();
        config.apply_override(&ConfigOverride {
            theme_mode: Some(ThemeMode::Dark),
            theme_accent: Some("crimson".into()),
            ui_default_sort: Some(SortOrder::Size),
            ui_show_hidden: Some(true),
            ui_icon_pack: Some("nerd".into()),
        });
        assert_eq!(config.theme.mode, ThemeMode::Dark);
        assert_eq!(config.theme.accent, "crimson");
        assert_eq!(config.ui.default_sort, SortOrder::Size);
        assert!(config.ui.show_hidden);
        assert_eq!(config.ui.icon_pack, "nerd");
    }

    #[test]
    fn the_preview_visibility_is_remembered_in_the_layout() {
        // What the app starts from: shown unless a file says otherwise.
        assert!(Layout::default().preview_visible);
        // What the pane writes when the preview is hidden.
        let config = Config::from_toml_str("[layout]\npreview_visible = false\n").0;
        assert!(!config.layout.preview_visible);
        // And the template offers the key, so it is found when looked for.
        assert!(Config::default_toml_template().contains("preview_visible = true"));
    }

    #[test]
    fn tab_layout_preferences_are_read_from_config() {
        let config = Config::from_toml_str(
            "[layout]\ntab_width_mode = \"fixed\"\ntab_width = 240\nshow_tab_numbers = false\n",
        )
        .0;
        assert_eq!(TabWidthMode::Fixed, config.layout.tab_width_mode);
        assert_eq!(240, config.layout.tab_width);
        assert!(!config.layout.show_tab_numbers);
    }

    #[test]
    fn tab_close_visibility_defaults_and_round_trips() {
        assert!(Config::from_toml_str("").0.layout.show_tab_close_on_hover);
        for hover_only in [false, true] {
            let input = format!("[layout]\nshow_tab_close_on_hover = {hover_only}\n");
            let (config, diagnostics) = Config::from_toml_str(&input);
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            assert_eq!(hover_only, config.layout.show_tab_close_on_hover);
            let serialized = toml::to_string(&config).expect("serialize config");
            assert_eq!(
                hover_only,
                Config::from_toml_str(&serialized)
                    .0
                    .layout
                    .show_tab_close_on_hover
            );
        }
        let (config, diagnostics) =
            Config::from_toml_str("[layout]\nshow_tab_close_on_hover = \"bad\"\n");
        assert!(config.layout.show_tab_close_on_hover);
        assert!(!diagnostics.is_empty());
    }

    #[test]
    fn empty_override_is_a_no_op() {
        let mut config = Config::default();
        let before = config.clone();
        config.apply_override(&ConfigOverride::default());
        assert_eq!(config, before);
    }

    #[test]
    fn to_json_round_trips_to_equal_config() {
        let config = Config::default();
        let json = config.to_json().unwrap();
        assert!(json.contains("schema_version"));
        let parsed: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn from_env_reads_valid_vars() {
        let _guard = env_lock();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_THEME", "dark") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_ACCENT", "violet") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_DEFAULT_SORT", "size") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_SHOW_HIDDEN", "on") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_ICON_PACK", "nerd") };
        let over = ConfigOverride::from_env();
        for key in [
            "NOHRS_THEME",
            "NOHRS_ACCENT",
            "NOHRS_DEFAULT_SORT",
            "NOHRS_SHOW_HIDDEN",
            "NOHRS_ICON_PACK",
        ] {
            // TODO: Audit that the environment access only happens in single-threaded code.
            unsafe { std::env::remove_var(key) };
        }
        assert_eq!(over.theme_mode, Some(ThemeMode::Dark));
        assert_eq!(over.theme_accent.as_deref(), Some("violet"));
        assert_eq!(over.ui_default_sort, Some(SortOrder::Size));
        assert_eq!(over.ui_show_hidden, Some(true));
        assert_eq!(over.ui_icon_pack.as_deref(), Some("nerd"));
    }

    #[test]
    fn from_env_skips_invalid_values() {
        let _guard = env_lock();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_THEME", "neon") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("NOHRS_SHOW_HIDDEN", "maybe") };
        let over = ConfigOverride::from_env();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("NOHRS_THEME") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("NOHRS_SHOW_HIDDEN") };
        assert_eq!(over.theme_mode, None);
        assert_eq!(over.ui_show_hidden, None);
    }
}
