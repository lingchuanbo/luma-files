use nohrs_core::{t, tf};
use std::sync::Mutex;

use gpui::{AppContext as _, AsyncWindowContext, Context, Pixels, Point, WeakEntity, Window};
use nohrs_core::config::{self, ThemeMode};
use nohrs_core::telemetry::LogErr;

use super::ExplorerPane;
use super::filter::KindFilter;
use super::grouping::GroupBy;
use super::types::{SortKey, StatusLevel, ViewMode};
use crate::explorer::commands::{OpenIn, interned, keys_of};
use crate::shell_menu::{self, Choice, Entry, MenuIcon, MenuItem, Request, Session, Target};
use nohrs_core::shortcuts::Action;
use nohrs_services::fs::listing::FileEntryDto;

// Nohrs's own menu entries. The values are the menu ids, so they stay below
// the range the Shell's entries are numbered from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
enum Command {
    ViewList = 1,
    ViewGrid,
    ViewTree,
    ViewCompact,
    ViewSpaceMap,
    ToggleDirectoryExpand,
    ToggleHidden,
    ThemeDark,
    ThemeLight,
    ThemeSystem,
    SortName,
    SortType,
    SortSize,
    SortModified,
    SortAscending,
    SortDescending,
    Refresh,
    Paste,
    NewFolder,
    GroupNone,
    GroupKind,
    GroupModified,
    GroupModifiedFlat,
    GroupSize,
    FitColumn,
    FitAllColumns,
    ColumnName,
    ColumnType,
    ColumnSize,
    ColumnModified,
    ColumnPath,
    Cut,
    Copy,
    Rename,
    Delete,
    MoreOptions,
    OpenCommandPrompt,
    OpenPowerShell,
    OpenWindowsTerminal,
    OpenFileExplorer,
    NewTag,
    RenameTag,
    DeleteTag,
    RemoveNetworkPlace,
    RemoveFavorite,
    RenameFavorite,
    OpenWorkspaceCard,
    RemoveWorkspaceCard,
    AddFavoriteCurrent,
    BatchRename,
    /// The selected folder's sizes, drawn as the space map.
    SpaceMapSelection,
    SpaceOpenLocation,
    SpaceDelete,
    OpenSelection,
    /// Open the selected folder(s) in new tabs, as the middle click does.
    OpenInNewTab,
    /// Open the selected folder(s) in new tabs of the other pane (a split only).
    OpenInOtherPaneTab,
    /// Put the selected entries' full paths on the clipboard.
    CopyPath,
    /// The context menu's open-from-here rows.
    OpenTerminalHere,
    OpenExplorerHere,
    OpenTotalCommander,
    /// The Shell's Open With dialog for the one selected file.
    OpenWithDialog,
    /// The standalone search window on the folder on screen.
    SearchCurrentFolder,
    /// The Shell's Properties dialog for the one selected entry.
    Properties,
    /// The same for the folder on screen (the listing's empty space).
    FolderProperties,
    Compress7z,
    CompressZipFast,
    CompressZipMax,
    CompressSelection7z,
    ExtractArchive,
    /// Whether the column header stays on top while the rows scroll.
    ColumnHeaderFixed,
    /// Undo the last file operation (Ctrl+Z).
    Undo,
    /// Run the last undone operation again (Ctrl+Y).
    Redo,
    /// Put the selected files' MD5 on the clipboard.
    HashMd5,
    /// Put the selected files' SHA-1 on the clipboard.
    HashSha1,
    /// Put the selected files' SHA-256 on the clipboard.
    HashSha256,
    /// The Miller-columns view.
    ViewColumns,
    /// The "Select" submenu: whole-list and relative selection picks.
    SelectAllRows,
    InvertSelectionRows,
    ClearSelectionRows,
    SelectOddFiles,
    SelectEvenFiles,
    SelectSameName,
    SelectSameExtension,
    SelectToday,
    SelectLastSevenDays,
    SelectEmptyFiles,
    /// Remove the clicked folder's empty directories, itself included when
    /// nothing is left in it.
    DeleteEmptyDirs,
    /// Open the organize-files panel for the selected files.
    OrganizeSelectedFiles,
    /// Open the organize-files panel for the visible files of the folder.
    OrganizeFolderFiles,
    /// Compress to ZIP (standard deflate, built-in), TAR, TAR.GZ or an ISO image.
    CompressZipStandard,
    CompressTar,
    CompressTarGz,
    CompressIso,
}

impl Command {
    const ALL: [Command; 93] = [
        Command::ViewList,
        Command::ViewGrid,
        Command::ViewTree,
        Command::ViewCompact,
        Command::ViewSpaceMap,
        Command::ToggleDirectoryExpand,
        Command::ToggleHidden,
        Command::ThemeDark,
        Command::ThemeLight,
        Command::ThemeSystem,
        Command::SortName,
        Command::SortType,
        Command::SortSize,
        Command::SortModified,
        Command::SortAscending,
        Command::SortDescending,
        Command::Refresh,
        Command::Paste,
        Command::NewFolder,
        Command::GroupNone,
        Command::GroupKind,
        Command::GroupModified,
        Command::GroupModifiedFlat,
        Command::GroupSize,
        Command::FitColumn,
        Command::FitAllColumns,
        Command::ColumnName,
        Command::ColumnType,
        Command::ColumnSize,
        Command::ColumnModified,
        Command::ColumnPath,
        Command::Cut,
        Command::Copy,
        Command::Rename,
        Command::Delete,
        Command::MoreOptions,
        Command::OpenCommandPrompt,
        Command::OpenPowerShell,
        Command::OpenWindowsTerminal,
        Command::OpenFileExplorer,
        Command::NewTag,
        Command::RenameTag,
        Command::DeleteTag,
        Command::RemoveNetworkPlace,
        Command::RemoveFavorite,
        Command::RenameFavorite,
        Command::OpenWorkspaceCard,
        Command::RemoveWorkspaceCard,
        Command::AddFavoriteCurrent,
        Command::BatchRename,
        Command::SpaceMapSelection,
        Command::SpaceOpenLocation,
        Command::SpaceDelete,
        Command::OpenSelection,
        Command::OpenInNewTab,
        Command::OpenInOtherPaneTab,
        Command::CopyPath,
        Command::OpenTerminalHere,
        Command::OpenExplorerHere,
        Command::OpenTotalCommander,
        Command::OpenWithDialog,
        Command::SearchCurrentFolder,
        Command::Properties,
        Command::FolderProperties,
        Command::Compress7z,
        Command::CompressZipFast,
        Command::CompressZipMax,
        Command::CompressSelection7z,
        Command::ExtractArchive,
        Command::ColumnHeaderFixed,
        Command::Undo,
        Command::Redo,
        Command::HashMd5,
        Command::HashSha1,
        Command::HashSha256,
        Command::ViewColumns,
        Command::SelectAllRows,
        Command::InvertSelectionRows,
        Command::ClearSelectionRows,
        Command::SelectOddFiles,
        Command::SelectEvenFiles,
        Command::SelectSameName,
        Command::SelectSameExtension,
        Command::SelectToday,
        Command::SelectLastSevenDays,
        Command::SelectEmptyFiles,
        Command::DeleteEmptyDirs,
        Command::OrganizeSelectedFiles,
        Command::OrganizeFolderFiles,
        Command::CompressZipStandard,
        Command::CompressTar,
        Command::CompressTarGz,
        Command::CompressIso,
    ];

    fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|command| *command as u32 == id)
    }
}

// The theme mode the config asks for, as last applied by the root view. The
// pane only needs it to tick the right entry, and `system` cannot be told
// apart from the palette it resolved to.
static THEME_MODE: Mutex<ThemeMode> = Mutex::new(ThemeMode::Dark);

/// Records the configured theme mode, for the menu's Theme entries.
pub(crate) fn note_theme_mode(mode: ThemeMode) {
    if let Ok(mut current) = THEME_MODE.lock() {
        *current = mode;
    }
}

// The directory menu's entries: a shortcut becomes an entry that opens it;
// a submenu the user made up becomes a submenu of the menu, holding its
// own. `counter` numbers the shortcuts in menu order, the same order
// `nth_favorite_path` reads them back in.
fn favorite_menu_entries(
    items: &[super::favorites::FavoriteItem],
    counter: &mut u32,
) -> Vec<Entry> {
    items
        .iter()
        .filter_map(|item| {
            if item.is_submenu() {
                Some(Entry::submenu(
                    interned(item.name.clone()),
                    favorite_menu_entries(&item.children, counter),
                ))
            } else if *counter < FAVORITE_IDS {
                let id = FIRST_FAVORITE + *counter;
                *counter += 1;
                Some(Entry::command(id, interned(item.name.clone())).with_icon("icons/folder.svg"))
            } else {
                None
            }
        })
        .collect()
}

// The path of the shortcut `index` places into the menu, counting depth
// first as `favorite_menu_entries` numbered them.
fn nth_favorite_path(items: &[super::favorites::FavoriteItem], index: usize) -> Option<String> {
    let mut rest = index;
    for item in items {
        if item.is_submenu() {
            if let Some(path) = nth_favorite_path(&item.children, rest) {
                return Some(path);
            }
            rest -= favorite_link_count(&item.children);
        } else if rest == 0 {
            return Some(item.path.clone());
        } else {
            rest -= 1;
        }
    }
    None
}

fn favorite_link_count(items: &[super::favorites::FavoriteItem]) -> usize {
    items
        .iter()
        .map(|item| {
            if item.is_submenu() {
                favorite_link_count(&item.children)
            } else {
                1
            }
        })
        .sum()
}

fn theme_mode() -> ThemeMode {
    THEME_MODE.lock().map_or(ThemeMode::Dark, |mode| *mode)
}

/// Which Shell verbs the explorer runs itself. Copy and Cut go through Nohrs's
/// clipboard, so its own Paste and the conflict dialog see them; Delete goes to
/// the recycle bin with Nohrs's undo; Rename edits inline. Open on a folder
/// navigates here instead of opening another window.
fn intercepted(target_is_one_folder: bool) -> &'static [&'static str] {
    if target_is_one_folder {
        &["copy", "cut", "delete", "rename", "open", "explore"]
    } else {
        &["copy", "cut", "delete", "rename"]
    }
}

/// One of the icons in the row above a file's menu, as in Windows 11.
pub(crate) struct QuickAction {
    pub id: u32,
    pub icon: &'static str,
    pub label: &'static str,
}

/// What an open menu was opened for, which decides what its entries do.
#[derive(Clone)]
pub(crate) enum MenuPurpose {
    /// The listing: selected entries, or the folder's empty space.
    Listing {
        target: Target,
        one_folder: bool,
        extended: bool,
    },
    /// A place in the sidebar.
    Place(super::places::Place),
    /// The column headings; the column right-clicked, if any.
    Columns(Option<usize>),
    /// The funnel's kinds.
    Filter,
    /// A tag in the sidebar.
    Tag(u32),
    /// A network place added by hand.
    NetworkPlace(String),
    /// A favorite shortcut in the sidebar, by its entry id.
    FavoriteLink(u32),
    /// A favorite submenu in the sidebar, by its entry id.
    FavoriteSubmenu(u32),
    /// The directory menu (Ctrl+D), listing the favorite folders.
    FavoritesMenu,
    /// A folder card of a workspace page: the workspace it is in, and the
    /// folder it points at.
    WorkspaceCard { tag: u32, path: String },
    /// A tile in the space map.
    SpaceTile(String),
}

/// A menu on screen: what it shows, where, and what runs its entries.
pub(crate) struct OpenMenu {
    pub items: Vec<MenuItem>,
    pub quick: Vec<QuickAction>,
    pub position: Point<Pixels>,
    /// The open submenu at each level, by index.
    pub open_path: Vec<usize>,
    session: Option<Session>,
    purpose: MenuPurpose,
}

// The filter menu's ids, past the commands' range.
const FIRST_KIND: u32 = 0x800;
// The kinds in the "Select > Same type" flyout: this plus their place in
// `SELECT_KINDS`. Below the filter menu's range so the two never meet.
const FIRST_SELECT_KIND: u32 = 0x700;
const SELECT_KINDS: [KindFilter; 6] = [
    KindFilter::Images,
    KindFilter::Videos,
    KindFilter::Audio,
    KindFilter::Documents,
    KindFilter::Archives,
    KindFilter::Programs,
];
// A tag's tick in a file's Tags submenu: this plus the tag's id, for the
// first TAG_IDS tags (the Shell's own entries start at 0x1000).
const FIRST_TAG: u32 = 0x900;
const TAG_IDS: u32 = 0x400;
// A colour in a tag's menu: this plus its place in `tags::COLORS`.
const FIRST_TAG_COLOR: u32 = 0x8F0;
const FIRST_TAG_ICON: u32 = 0x8D0;
// A workspace card's reset entry and colours in its temporary colour menu.
const FIRST_CARD_COLOR: u32 = 0xA00;
// A favorite folder in the directory menu (Ctrl+D): this plus its place
// among the shortcuts, counted depth first. Past the tags' range, below the
// Shell's.
const FIRST_FAVORITE: u32 = 0xD00;
const FAVORITE_IDS: u32 = 0x100;
// A submenu the directory menu's "add current folder" can put the folder
// into: this plus its place among the tree's submenus, counted depth first.
const FIRST_SUBMENU_TARGET: u32 = 0xE00;
const SUBMENU_TARGETS: u32 = 0x100;

fn listing_menu(purpose: MenuPurpose, own: &[Entry], position: Point<Pixels>) -> OpenMenu {
    let prepared = shell_menu::prepare(&Request {
        hwnd: 0,
        target: &Target::None,
        own,
        own_first: true,
        extended: false,
        dark: true,
        intercept: &[],
        hide: &[],
    });
    let quick = match &purpose {
        MenuPurpose::Listing {
            target: Target::Items(_),
            ..
        } => quick_actions(),
        _ => Vec::new(),
    };
    tracing::info!(
        item_count = prepared.items.len(),
        shell_deferred = true,
        "context_menu ready"
    );
    OpenMenu {
        items: prepared.items,
        quick,
        position,
        open_path: Vec::new(),
        session: None,
        purpose,
    }
}

/// Which right-click menu is being arranged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuSurface {
    /// A file's menu (one or more files selected).
    File,
    /// A folder's menu (one folder selected).
    Folder,
    /// The listing's empty space.
    Background,
}

impl MenuSurface {
    pub(crate) const ALL: [Self; 3] = [Self::File, Self::Folder, Self::Background];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::File => t!("Arquivo"),
            Self::Folder => t!("Pasta"),
            Self::Background => t!("Espaço vazio"),
        }
    }

    pub(crate) fn hidden_key(self) -> &'static str {
        match self {
            Self::File => "hidden_files",
            Self::Folder => "hidden_folders",
            Self::Background => "hidden_background",
        }
    }

    pub(crate) fn order_key(self) -> &'static str {
        match self {
            Self::File => "order_files",
            Self::Folder => "order_folders",
            Self::Background => "order_background",
        }
    }

    fn hidden(self, menu: &config::ContextMenu) -> &[String] {
        match self {
            Self::File => &menu.hidden_files,
            Self::Folder => &menu.hidden_folders,
            Self::Background => &menu.hidden_background,
        }
    }

    fn order(self, menu: &config::ContextMenu) -> &[String] {
        match self {
            Self::File => &menu.order_files,
            Self::Folder => &menu.order_folders,
            Self::Background => &menu.order_background,
        }
    }

    /// The rows of the menu in its shipped order. Open and "show more options"
    /// are fixed; everything else can be hidden and moved.
    fn default_rows(self) -> &'static [MenuRow] {
        match self {
            Self::File => &[
                MenuRow::Open,
                MenuRow::CopyPath,
                MenuRow::OpenWith,
                MenuRow::Search,
                MenuRow::Properties,
                MenuRow::BatchRename,
                MenuRow::Workspaces,
                MenuRow::Select,
                MenuRow::Organize,
                MenuRow::Compress,
                MenuRow::Extract,
                MenuRow::MoreOptions,
            ],
            Self::Folder => &[
                MenuRow::Open,
                MenuRow::NewTab,
                MenuRow::NewTabOtherPane,
                MenuRow::CopyPath,
                MenuRow::OpenWith,
                MenuRow::Search,
                MenuRow::Properties,
                MenuRow::BatchRename,
                MenuRow::SpaceMap,
                MenuRow::Workspaces,
                MenuRow::Select,
                MenuRow::DeleteEmptyDirs,
                MenuRow::Compress,
                MenuRow::Extract,
                MenuRow::MoreOptions,
            ],
            Self::Background => &[
                MenuRow::View,
                MenuRow::Sort,
                MenuRow::Refresh,
                MenuRow::Paste,
                MenuRow::NewFolder,
                MenuRow::Organize,
                MenuRow::OpenWith,
                MenuRow::Search,
                MenuRow::FolderProperties,
                MenuRow::MoreOptions,
            ],
        }
    }
}

/// One row of a right-click menu. [`Self::key`] is what `[context_menu]`
/// stores; the order there is the order on screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuRow {
    Open,
    NewTab,
    /// The same, in the other pane's tab: a split only.
    NewTabOtherPane,
    CopyPath,
    OpenWith,
    Search,
    Properties,
    FolderProperties,
    BatchRename,
    SpaceMap,
    Workspaces,
    Compress,
    Extract,
    /// The "Select" flyout: whole-list and relative selection picks.
    Select,
    /// Opens the organize-files panel.
    Organize,
    /// Clean empty folders under the clicked folder; folder menus only.
    DeleteEmptyDirs,
    View,
    Sort,
    Refresh,
    Paste,
    NewFolder,
    MoreOptions,
}

impl MenuRow {
    pub(crate) const ALL: [Self; 22] = [
        Self::Open,
        Self::NewTab,
        Self::NewTabOtherPane,
        Self::CopyPath,
        Self::OpenWith,
        Self::Search,
        Self::Properties,
        Self::FolderProperties,
        Self::BatchRename,
        Self::SpaceMap,
        Self::Workspaces,
        Self::Compress,
        Self::Extract,
        Self::Select,
        Self::Organize,
        Self::DeleteEmptyDirs,
        Self::View,
        Self::Sort,
        Self::Refresh,
        Self::Paste,
        Self::NewFolder,
        Self::MoreOptions,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::NewTab => "new_tab",
            Self::NewTabOtherPane => "new_tab_other_pane",
            Self::CopyPath => "copy_path",
            Self::OpenWith => "open_with",
            Self::Search => "search",
            Self::Properties => "properties",
            Self::FolderProperties => "folder_properties",
            Self::BatchRename => "batch_rename",
            Self::SpaceMap => "space_map",
            Self::Workspaces => "workspaces",
            Self::Compress => "compress",
            Self::Extract => "extract",
            Self::Select => "select",
            Self::Organize => "organize",
            Self::DeleteEmptyDirs => "delete_empty_dirs",
            Self::View => "view",
            Self::Sort => "sort",
            Self::Refresh => "refresh",
            Self::Paste => "paste",
            Self::NewFolder => "new_folder",
            Self::MoreOptions => "more_options",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Open => t!("Abrir"),
            Self::NewTab => t!("Abrir em nova aba"),
            Self::NewTabOtherPane => t!("Abrir em nova aba no outro painel"),
            Self::CopyPath => t!("Copiar caminho"),
            Self::OpenWith => t!("Abrir com"),
            Self::Search => t!("Buscar na pasta atual"),
            Self::Properties => t!("Propriedades"),
            Self::FolderProperties => t!("Propriedades da pasta"),
            Self::BatchRename => t!("Renomear em lote"),
            Self::SpaceMap => t!("Mapa de espaço"),
            Self::Workspaces => t!("Espaços de trabalho"),
            Self::Compress => t!("Comprimir"),
            Self::Extract => t!("Extrair para uma pasta"),
            Self::Select => t!("Selecionar"),
            Self::Organize => t!("Organizar arquivos"),
            Self::DeleteEmptyDirs => t!("Excluir diretórios vazios"),
            Self::View => t!("Exibir"),
            Self::Sort => t!("Classificar por"),
            Self::Refresh => t!("Atualizar"),
            Self::Paste => t!("Colar"),
            Self::NewFolder => t!("Nova pasta"),
            Self::MoreOptions => t!("Mostrar mais opções"),
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|row| row.key() == key)
    }

    /// The icon the settings list puts before the name, the same one the menu
    /// draws beside the row.
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Open => "icons/folder-open.svg",
            Self::NewTab | Self::NewTabOtherPane | Self::NewFolder => "icons/folder-plus.svg",
            Self::CopyPath => "icons/copy.svg",
            Self::OpenWith => "icons/external-link.svg",
            Self::Search => "icons/search.svg",
            Self::Properties | Self::FolderProperties => "icons/info.svg",
            Self::BatchRename => "icons/pencil.svg",
            Self::SpaceMap => "icons/treemap.svg",
            Self::Workspaces => "icons/tag.svg",
            Self::Compress | Self::Extract => "icons/archive.svg",
            Self::Select => "icons/check.svg",
            Self::Organize => "icons/folder-down.svg",
            Self::DeleteEmptyDirs => "icons/trash-2.svg",
            Self::View => "icons/eye.svg",
            Self::Sort => "icons/arrow-up-down.svg",
            Self::Refresh => "icons/refresh-cw.svg",
            Self::Paste => "icons/clipboard.svg",
            Self::MoreOptions => "icons/ellipsis.svg",
        }
    }

    /// The small tag the settings list shows after the name: what the row
    /// opens, or the keys it answers to.
    pub(crate) fn badge(self) -> Option<&'static str> {
        match self {
            Self::OpenWith
            | Self::View
            | Self::Sort
            | Self::Workspaces
            | Self::Compress
            | Self::Select => Some(t!("Submenu")),
            Self::Open => Some("Enter"),
            Self::NewTab => Some(t!("Botão do meio")),
            Self::CopyPath => Some(keys_of(Action::CopyPath)),
            Self::Search => Some(keys_of(Action::SearchHere)),
            Self::BatchRename => Some("Ctrl+M"),
            Self::Extract => Some(keys_of(Action::ExtractArchive)),
            Self::Refresh => Some(keys_of(Action::Refresh)),
            Self::Paste => Some(keys_of(Action::Paste)),
            Self::NewFolder => Some(keys_of(Action::NewFolder)),
            Self::MoreOptions => Some("Shift+F10"),
            Self::Properties
            | Self::FolderProperties
            | Self::SpaceMap
            | Self::NewTabOtherPane
            | Self::Organize
            | Self::DeleteEmptyDirs => None,
        }
    }

    /// Open and the Shell's "show more options" cannot be hidden: a menu
    /// without them has no way left to reach what they carry.
    pub(crate) fn fixed(self) -> bool {
        matches!(self, Self::Open | Self::MoreOptions)
    }

    /// The rows of one group are drawn together; a separator goes where the
    /// group changes, so moving a row across still leaves readable breaks.
    fn group(self, surface: MenuSurface) -> u8 {
        match (surface, self) {
            (MenuSurface::Background, Self::View | Self::Sort | Self::Refresh) => 0,
            (MenuSurface::Background, Self::Paste | Self::NewFolder | Self::Organize) => 1,
            (MenuSurface::Background, Self::OpenWith | Self::Search | Self::FolderProperties) => 2,
            (
                MenuSurface::File | MenuSurface::Folder,
                Self::Open
                | Self::NewTab
                | Self::NewTabOtherPane
                | Self::CopyPath
                | Self::OpenWith
                | Self::Search
                | Self::Properties,
            ) => 0,
            (
                MenuSurface::File | MenuSurface::Folder,
                Self::BatchRename
                | Self::SpaceMap
                | Self::Workspaces
                | Self::Select
                | Self::Organize
                | Self::DeleteEmptyDirs,
            ) => 1,
            (MenuSurface::File | MenuSurface::Folder, Self::Compress | Self::Extract) => 2,
            (_, Self::MoreOptions) => 3,
            _ => 0,
        }
    }
}

/// The rows a preset puts away, per surface in [`MenuSurface::ALL`] order.
/// `None` for "custom", which changes nothing by itself.
pub(crate) fn preset_hidden(preset: config::MenuPreset) -> Option<[Vec<&'static str>; 3]> {
    let (files, folders, background): (Vec<&str>, Vec<&str>, Vec<&str>) = match preset {
        config::MenuPreset::Full => (Vec::new(), Vec::new(), Vec::new()),
        config::MenuPreset::Standard => (
            vec!["batch_rename", "space_map", "workspaces"],
            vec!["batch_rename", "space_map", "workspaces"],
            Vec::new(),
        ),
        config::MenuPreset::Slim => (
            vec![
                "new_tab",
                "new_tab_other_pane",
                "batch_rename",
                "space_map",
                "workspaces",
                "organize",
                "compress",
                "extract",
            ],
            vec![
                "new_tab",
                "new_tab_other_pane",
                "batch_rename",
                "space_map",
                "workspaces",
                "organize",
                "compress",
                "extract",
            ],
            vec!["view", "sort", "organize"],
        ),
        config::MenuPreset::Custom => return None,
    };
    Some([files, folders, background])
}

/// The rows of `surface` in display order, hidden ones included: open stays
/// first and "show more options" last, and the movable rows take the configured
/// order, with any it leaves out put back after the listed ones.
pub(crate) fn ordered_rows(surface: MenuSurface, menu: &config::ContextMenu) -> Vec<MenuRow> {
    let defaults = surface.default_rows();
    let movable: Vec<MenuRow> = defaults
        .iter()
        .copied()
        .filter(|row| !row.fixed())
        .collect();
    let mut ordered: Vec<MenuRow> = Vec::new();
    for key in surface.order(menu) {
        if let Some(row) = MenuRow::from_key(key)
            && movable.contains(&row)
            && !ordered.contains(&row)
        {
            ordered.push(row);
        }
    }
    for row in movable {
        if !ordered.contains(&row) {
            ordered.push(row);
        }
    }
    let mut rows = Vec::with_capacity(ordered.len() + 2);
    if defaults.contains(&MenuRow::Open) {
        rows.push(MenuRow::Open);
    }
    rows.extend(ordered);
    rows.push(MenuRow::MoreOptions);
    rows
}

/// The rows of `surface` as the menu shows them: the display order minus the
/// hidden ones.
pub(crate) fn menu_rows(surface: MenuSurface, menu: &config::ContextMenu) -> Vec<MenuRow> {
    let hidden: Vec<MenuRow> = surface
        .hidden(menu)
        .iter()
        .filter_map(|key| MenuRow::from_key(key))
        .collect();
    ordered_rows(surface, menu)
        .into_iter()
        .filter(|row| row.fixed() || !hidden.contains(row))
        .collect()
}

/// The display order after dragging `row` onto `target`: the dragged row lands
/// in the target's place, and a fixed row does not move at all.
pub(crate) fn order_after_drop(
    surface: MenuSurface,
    menu: &config::ContextMenu,
    row: MenuRow,
    target: MenuRow,
) -> Vec<MenuRow> {
    let mut order = ordered_rows(surface, menu);
    if row == target || row.fixed() {
        return order;
    }
    let Some(from) = order.iter().position(|candidate| *candidate == row) else {
        return order;
    };
    let moved = order.remove(from);
    let at = order
        .iter()
        .position(|candidate| *candidate == target)
        .unwrap_or(order.len());
    order.insert(at, moved);
    order
}

/// Puts `entry` on `entries`, with a separator when it starts a new group.
fn push_row(
    entries: &mut Vec<Entry>,
    previous: &mut Option<u8>,
    row: MenuRow,
    surface: MenuSurface,
    entry: Entry,
) {
    let group = row.group(surface);
    if previous.is_some_and(|before| before != group) {
        entries.push(Entry::Separator);
    }
    entries.push(entry);
    *previous = Some(group);
}

fn more_entry() -> Entry {
    Entry::command(Command::MoreOptions as u32, t!("Mostrar mais opções"))
        .with_icon("icons/ellipsis.svg")
        .with_shortcut("Shift+F10")
}

/// The "calculate hash" flyout: the three digests people check downloads with.
fn hash_entry() -> Entry {
    use super::hash::Algorithm;
    let rows = [
        (Command::HashMd5, Algorithm::Md5),
        (Command::HashSha1, Algorithm::Sha1),
        (Command::HashSha256, Algorithm::Sha256),
    ]
    .into_iter()
    .map(|(command, algorithm)| Entry::command(command as u32, algorithm.label()))
    .collect();
    Entry::submenu(t!("Calcular hash"), rows).with_icon("icons/copy.svg")
}

/// Undo and redo at the top of a listing menu, as Explorer keeps them: named
/// after what they would do, and greyed when the stack is empty.
fn history_entries() -> Vec<Entry> {
    let (undo, redo) = super::undo::labels();
    let undo_label = match undo {
        Some(kind) => tf!("Desfazer: {action}", action = super::undo::kind_label(kind)),
        None => t!("Desfazer").to_string(),
    };
    let redo_label = match redo {
        Some(kind) => tf!("Refazer: {action}", action = super::undo::kind_label(kind)),
        None => t!("Refazer").to_string(),
    };
    vec![
        Entry::command(Command::Undo as u32, &undo_label)
            .with_icon("icons/arrow-left.svg")
            .with_shortcut(keys_of(Action::Undo))
            .enabled(undo.is_some()),
        Entry::command(Command::Redo as u32, &redo_label)
            .with_icon("icons/arrow-right.svg")
            .with_shortcut(keys_of(Action::Redo))
            .enabled(redo.is_some()),
        Entry::Separator,
    ]
}

/// What is known about the listing's selection when its menu is built.
struct ItemMenuData {
    one_folder: bool,
    one_item: bool,
    all_folders: bool,
    tags: Vec<Entry>,
    open_with: Vec<Entry>,
    compress: Vec<Entry>,
    extract: bool,
}

impl ExplorerPane {
    /// Opens the right-click menu: for the row `row` (selecting it first if
    /// it is not part of the selection), or for the folder's empty space.
    pub(crate) fn open_context_menu(
        &mut self,
        row: Option<usize>,
        extended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(
            on_item = row.is_some(),
            extended,
            "context_menu right_click received"
        );
        if let Some(row) = row {
            if !self.is_selected(row) {
                self.select_single(row);
                cx.notify();
            } else if let Some(path) = self
                .filtered_entries
                .get(row)
                .map(|entry| entry.path.clone())
                && self.active_path.as_deref() != Some(path.as_str())
            {
                // A right click inside a multi-selection keeps the selection
                // but makes the row it hit the one relative rules read.
                self.active_path = Some(path);
                cx.notify();
            }
        }
        let paths = if row.is_some() {
            self.selected_paths()
        } else {
            Vec::new()
        };
        let one_folder = match paths.as_slice() {
            [path] => self
                .filtered_entries
                .iter()
                .any(|entry| entry.kind == "dir" && &entry.path == path),
            _ => false,
        };
        let purpose = MenuPurpose::Listing {
            target: if paths.is_empty() {
                Target::Background(self.cwd.clone())
            } else {
                Target::Items(paths)
            },
            one_folder,
            extended,
        };
        if extended {
            self.show_classic_menu(purpose, window, cx);
            return;
        }
        let started = std::time::Instant::now();
        tracing::info!("context_menu own_entries begin");
        let own = self.listing_entries(&purpose, cx);
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "context_menu own_entries end"
        );
        self.show_menu(purpose, own, 0, window, cx);
    }

    pub(crate) fn open_space_tile_menu(
        &mut self,
        crumbs: Vec<usize>,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self
            .space
            .as_ref()
            .and_then(|map| map.tree.as_deref())
            .and_then(|tree| tree.node_at(&crumbs))
            .map(|node| node.path.clone())
            .filter(|path| !path.is_empty())
        else {
            return;
        };
        let items = [
            (
                Command::SpaceOpenLocation,
                t!("打开所在位置"),
                "icons/folder-open.svg",
            ),
            (Command::SpaceDelete, t!("删除"), "icons/trash-2.svg"),
        ]
        .into_iter()
        .map(|(command, label, icon)| MenuItem {
            id: command as u32,
            label: label.to_string(),
            shortcut: None,
            icon: MenuIcon::Asset(icon),
            enabled: true,
            checked: false,
            radio: false,
            bold: false,
            kind: crate::shell_menu::ItemKind::Command,
        })
        .collect();
        self.context_menu = Some(OpenMenu {
            items,
            quick: Vec::new(),
            position,
            open_path: Vec::new(),
            session: None,
            purpose: MenuPurpose::SpaceTile(path),
        });
        cx.notify();
    }

    // Nohrs's entries for a listing menu. Which of them show, and in what
    // order, is `[context_menu]`'s (see `menu_rows`); each row is built here.
    fn listing_entries(&self, purpose: &MenuPurpose, cx: &mut Context<Self>) -> Vec<Entry> {
        match purpose {
            MenuPurpose::Listing {
                target: Target::Items(paths),
                one_folder,
                ..
            } => self.item_entries(paths, *one_folder, cx),
            MenuPurpose::Listing {
                target: Target::Background(_),
                ..
            } => self.background_entries(cx),
            _ => vec![more_entry()],
        }
    }

    fn item_entries(
        &self,
        paths: &[String],
        one_folder: bool,
        cx: &mut Context<Self>,
    ) -> Vec<Entry> {
        let entry_of = |path: &str| {
            self.filtered_entries
                .iter()
                .find(|entry| entry.path == path)
        };
        // The open-in-new-tab row needs folders only: a file has no folder of
        // its own to show in a tab.
        let all_folders = !paths.is_empty()
            && paths
                .iter()
                .all(|path| entry_of(path).is_some_and(|entry| entry.kind == "dir"));
        let one_file =
            paths.len() == 1 && entry_of(&paths[0]).is_some_and(|entry| entry.kind == "file");
        let surface = if one_folder {
            MenuSurface::Folder
        } else {
            MenuSurface::File
        };
        let data = ItemMenuData {
            one_folder,
            one_item: paths.len() == 1,
            all_folders,
            tags: self.workspace_entries(paths, cx),
            open_with: self.open_with_entries(one_file),
            compress: self.compress_entries(paths, one_folder),
            extract: paths.len() == 1
                && self.filtered_entries.iter().any(|entry| {
                    entry.path == paths[0] && super::archive::is_archive_file(&entry.path)
                }),
        };
        let mut entries = history_entries();
        let mut previous = None;
        for row in menu_rows(surface, &self.context_menu_config) {
            if let Some(entry) = self.item_row_entry(row, &data) {
                if row == MenuRow::MoreOptions {
                    entries.push(hash_entry());
                }
                push_row(&mut entries, &mut previous, row, surface, entry);
            }
        }
        entries
    }

    fn item_row_entry(&self, row: MenuRow, data: &ItemMenuData) -> Option<Entry> {
        let entry = match row {
            MenuRow::Open => Entry::command(Command::OpenSelection as u32, t!("Abrir"))
                .with_icon("icons/folder-open.svg")
                .with_shortcut("Enter"),
            MenuRow::NewTab => {
                Entry::command(Command::OpenInNewTab as u32, t!("Abrir em nova aba"))
                    .with_icon("icons/folder-plus.svg")
                    .with_shortcut(t!("Botão do meio"))
                    .enabled(data.all_folders)
            }
            // Only a split has another pane a tab could be opened in; without
            // one the row has nothing it could do, so it is left out entirely.
            MenuRow::NewTabOtherPane if self.multi_pane => Entry::command(
                Command::OpenInOtherPaneTab as u32,
                t!("Abrir em nova aba no outro painel"),
            )
            .with_icon("icons/folder-plus.svg")
            .enabled(data.all_folders),
            MenuRow::CopyPath => Entry::command(Command::CopyPath as u32, t!("Copiar caminho"))
                .with_icon("icons/copy.svg")
                .with_shortcut(keys_of(Action::CopyPath)),
            MenuRow::OpenWith => Entry::submenu(t!("Abrir com"), data.open_with.clone())
                .with_icon("icons/external-link.svg"),
            MenuRow::Search => Entry::command(
                Command::SearchCurrentFolder as u32,
                t!("Buscar na pasta atual"),
            )
            .with_icon("icons/search.svg")
            .with_shortcut(keys_of(Action::SearchHere)),
            MenuRow::Properties => Entry::command(Command::Properties as u32, t!("Propriedades"))
                .with_icon("icons/info.svg")
                .enabled(data.one_item),
            MenuRow::BatchRename => {
                Entry::command(Command::BatchRename as u32, t!("Renomear em lote"))
                    .with_icon("icons/pencil.svg")
                    .with_shortcut("Ctrl+M")
            }
            MenuRow::SpaceMap if data.one_folder => {
                Entry::command(Command::SpaceMapSelection as u32, t!("Mapa de espaço"))
                    .with_icon("icons/treemap.svg")
            }
            MenuRow::Workspaces => Entry::submenu(t!("Espaços de trabalho"), data.tags.clone())
                .with_icon("icons/tag.svg"),
            MenuRow::Compress if !data.compress.is_empty() => {
                Entry::submenu(t!("Comprimir"), data.compress.clone())
                    .with_icon("icons/archive.svg")
            }
            MenuRow::Extract if data.extract => {
                Entry::command(Command::ExtractArchive as u32, t!("Extrair para uma pasta"))
                    .with_icon("icons/archive.svg")
                    .with_shortcut(keys_of(Action::ExtractArchive))
            }
            MenuRow::Select => {
                Entry::submenu(t!("Selecionar"), self.select_entries()).with_icon("icons/check.svg")
            }
            MenuRow::Organize if self.can_organize() => Entry::command(
                Command::OrganizeSelectedFiles as u32,
                t!("Organizar arquivos"),
            )
            .with_icon("icons/folder-down.svg"),
            MenuRow::DeleteEmptyDirs if data.one_folder && self.can_delete_empty_dirs() => {
                Entry::command(
                    Command::DeleteEmptyDirs as u32,
                    t!("Excluir diretórios vazios"),
                )
                .with_icon("icons/trash-2.svg")
            }
            MenuRow::MoreOptions => more_entry(),
            _ => return None,
        };
        Some(entry)
    }

    /// The row the right click landed on, whose name and kind the relative
    /// picks ("same name", "same extension") read.
    fn clicked_entry(&self) -> Option<&FileEntryDto> {
        let active = self.active_path.as_deref()?;
        self.filtered_entries
            .iter()
            .find(|entry| entry.path == active)
    }

    /// Whether the clicked folder can be cleaned of empty directories: it is
    /// a real folder in an ordinary listing, not an archive path, a drive root
    /// or a place card.
    fn can_delete_empty_dirs(&self) -> bool {
        let Some(entry) = self.clicked_entry().filter(|entry| entry.kind == "dir") else {
            return false;
        };
        !super::wfx::is_location(&self.cwd)
            && super::archive::split(&self.cwd).is_none()
            && nohrs_services::fs::empty_dirs::is_prunable_root(std::path::Path::new(&entry.path))
    }

    /// The "Select" flyout. The parity picks count files only; the same-name
    /// and same-extension picks need a file row as their reference, so they
    /// are greyed out on a folder's menu, where there is none.
    fn select_entries(&self) -> Vec<Entry> {
        let reference = self.clicked_entry().filter(|entry| entry.kind != "dir");
        let kinds: Vec<Entry> = SELECT_KINDS
            .iter()
            .enumerate()
            .map(|(index, kind)| {
                Entry::command(FIRST_SELECT_KIND + index as u32, kind.menu_label())
            })
            .collect();
        vec![
            Entry::command(Command::SelectAllRows as u32, t!("Selecionar tudo")),
            Entry::command(
                Command::InvertSelectionRows as u32,
                t!("Inverter a seleção"),
            ),
            Entry::command(Command::ClearSelectionRows as u32, t!("Desmarcar tudo")),
            Entry::Separator,
            Entry::command(Command::SelectOddFiles as u32, t!("Itens ímpares")),
            Entry::command(Command::SelectEvenFiles as u32, t!("Itens pares")),
            Entry::Separator,
            Entry::command(Command::SelectSameName as u32, t!("Mesmo nome"))
                .enabled(reference.is_some()),
            Entry::command(Command::SelectSameExtension as u32, t!("Mesma extensão"))
                .enabled(reference.is_some()),
            Entry::submenu(t!("Mesmo tipo"), kinds),
            Entry::Separator,
            Entry::command(Command::SelectToday as u32, t!("Arquivos de hoje")),
            Entry::command(
                Command::SelectLastSevenDays as u32,
                t!("Arquivos dos últimos 7 dias"),
            ),
            Entry::Separator,
            Entry::command(Command::SelectEmptyFiles as u32, t!("Arquivos vazios")),
        ]
    }

    /// The workspaces flyout: each workspace of the selection ticked, then the
    /// row that makes a new one.
    fn workspace_entries(&self, paths: &[String], cx: &mut Context<Self>) -> Vec<Entry> {
        let mut tags: Vec<Entry> = super::tags::Tags::all(cx)
            .into_iter()
            .filter(|tag| tag.id < TAG_IDS)
            .map(|tag| {
                Entry::check(
                    FIRST_TAG + tag.id,
                    &tag.name,
                    super::tags::Tags::all_have(paths, tag.id, cx),
                )
            })
            .collect();
        tags.push(Entry::Separator);
        tags.push(
            Entry::command(Command::NewTag as u32, t!("Novo espaço de trabalho…"))
                .with_icon("icons/plus.svg"),
        );
        tags
    }

    /// The "open with" flyout: the programs, and the Shell's own dialog for a
    /// single file.
    fn open_with_entries(&self, one_file: bool) -> Vec<Entry> {
        let mut open_with = vec![
            Entry::command(
                Command::OpenTerminalHere as u32,
                t!("Abrir o terminal aqui"),
            )
            .with_icon("icons/square-terminal.svg"),
            Entry::command(
                Command::OpenExplorerHere as u32,
                t!("Abrir no Explorador do Windows"),
            )
            .with_icon("icons/folder-open.svg"),
        ];
        if crate::explorer::commands::total_commander_path(&self.total_commander).is_some() {
            open_with.push(
                Entry::command(
                    Command::OpenTotalCommander as u32,
                    t!("Abrir com o Total Commander"),
                )
                .with_icon("icons/app-window.svg"),
            );
        }
        if one_file {
            open_with.push(
                Entry::command(
                    Command::OpenWithDialog as u32,
                    t!("Configurar a forma de abrir"),
                )
                .with_icon("icons/settings.svg"),
            );
        }
        open_with
    }

    /// The formats the selection can go into, for the "compress" flyout.
    /// Built-in (no 7z.exe / HatchZip needed): 7z, zip, tar/tar.gz and ISO.
    /// RAR is not offered: only WinRAR can legally create RAR archives, and
    /// 7z compresses better anyway.
    fn compress_entries(&self, paths: &[String], _one_folder: bool) -> Vec<Entry> {
        if paths.is_empty() {
            return Vec::new();
        }
        vec![
            Entry::command(
                Command::CompressZipStandard as u32,
                "压缩为 ZIP（推荐，无需工具）",
            )
            .with_icon("icons/archive.svg"),
            Entry::command(Command::Compress7z as u32, "最大压缩为 7z（内置）")
                .with_icon("icons/archive.svg")
                .with_shortcut(keys_of(Action::Compress7z)),
            Entry::command(Command::CompressZipFast as u32, "快速压缩为 ZIP（内置）")
                .with_icon("icons/archive.svg")
                .with_shortcut(keys_of(Action::CompressZipFast)),
            Entry::command(Command::CompressZipMax as u32, "最大压缩为 ZIP（内置）")
                .with_icon("icons/archive.svg")
                .with_shortcut(keys_of(Action::CompressZipMax)),
            Entry::command(Command::CompressTar as u32, "打包为 TAR（不压缩，内置）")
                .with_icon("icons/archive.svg"),
            Entry::command(Command::CompressTarGz as u32, "压缩为 TAR.GZ（内置）")
                .with_icon("icons/archive.svg"),
            Entry::command(
                Command::CompressIso as u32,
                "创建光盘映像 ISO（系统自带组件）",
            )
            .with_icon("icons/archive.svg"),
        ]
    }

    /// The listing's empty space: the view and sort flyouts, the clipboard and
    /// new-folder rows, and how to open the folder itself.
    fn background_entries(&self, cx: &mut Context<Self>) -> Vec<Entry> {
        let surface = MenuSurface::Background;
        let mut entries = history_entries();
        let mut previous = None;
        for row in menu_rows(surface, &self.context_menu_config) {
            if let Some(entry) = self.background_row_entry(row, cx) {
                push_row(&mut entries, &mut previous, row, surface, entry);
            }
        }
        entries
    }

    fn background_row_entry(&self, row: MenuRow, cx: &mut Context<Self>) -> Option<Entry> {
        let entry = match row {
            MenuRow::View => {
                Entry::submenu(t!("Exibir"), self.view_entries()).with_icon("icons/eye.svg")
            }
            MenuRow::Sort => Entry::submenu(t!("Classificar por"), self.sort_entries())
                .with_icon("icons/arrow-up-down.svg"),
            MenuRow::Refresh => Entry::command(Command::Refresh as u32, t!("Atualizar"))
                .with_icon("icons/refresh-cw.svg")
                .with_shortcut(keys_of(Action::Refresh)),
            MenuRow::Paste => Entry::command(Command::Paste as u32, t!("Colar"))
                .with_icon("icons/clipboard.svg")
                .with_shortcut(keys_of(Action::Paste))
                .enabled(self.can_paste(cx)),
            MenuRow::NewFolder => Entry::command(Command::NewFolder as u32, t!("Nova pasta"))
                .with_icon("icons/folder-plus.svg")
                .with_shortcut(keys_of(Action::NewFolder)),
            MenuRow::Organize if self.can_organize() => Entry::command(
                Command::OrganizeFolderFiles as u32,
                t!("Organizar arquivos"),
            )
            .with_icon("icons/folder-down.svg"),
            MenuRow::OpenWith => Entry::submenu(t!("Abrir com"), self.open_with_entries(false))
                .with_icon("icons/external-link.svg"),
            MenuRow::Search => Entry::command(
                Command::SearchCurrentFolder as u32,
                t!("Buscar na pasta atual"),
            )
            .with_icon("icons/search.svg")
            .with_shortcut(keys_of(Action::SearchHere)),
            MenuRow::FolderProperties => Entry::command(
                Command::FolderProperties as u32,
                t!("Propriedades da pasta"),
            )
            .with_icon("icons/info.svg"),
            MenuRow::MoreOptions => more_entry(),
            _ => return None,
        };
        Some(entry)
    }

    // Reads the menu for `purpose` and opens it at the pointer. The Shell is
    // asked between updates, as its extensions may pump messages.
    fn show_menu(
        &mut self,
        purpose: MenuPurpose,
        own: Vec<Entry>,
        hwnd: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = self.menu_position(&purpose, window);
        if matches!(&purpose, MenuPurpose::Listing { .. }) {
            self.context_menu = Some(listing_menu(purpose, &own, position));
            cx.notify();
            return;
        }
        tracing::info!("context_menu preparation scheduled");
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let (target, own_first, intercept) = match &purpose {
                    MenuPurpose::Place(place) => (
                        Target::Items(vec![place.parsing_name.clone()]),
                        false,
                        if place.path.is_some() {
                            vec!["open", "explore"]
                        } else {
                            Vec::new()
                        },
                    ),
                    MenuPurpose::Listing { .. }
                    | MenuPurpose::Columns(_)
                    | MenuPurpose::Filter
                    | MenuPurpose::Tag(_)
                    | MenuPurpose::NetworkPlace(_)
                    | MenuPurpose::FavoriteLink(_)
                    | MenuPurpose::FavoriteSubmenu(_)
                    | MenuPurpose::FavoritesMenu
                    | MenuPurpose::WorkspaceCard { .. }
                    | MenuPurpose::SpaceTile(_) => (Target::None, true, Vec::new()),
                };
                let prepared = shell_menu::prepare(&Request {
                    hwnd: hwnd as isize,
                    target: &target,
                    own: &own,
                    own_first,
                    extended: false,
                    dark: true,
                    intercept: &intercept,
                    hide: &[],
                });
                this.update(cx, |pane, cx| {
                    tracing::info!(item_count = prepared.items.len(), "context_menu ready");
                    pane.context_menu = Some(OpenMenu {
                        items: prepared.items,
                        quick: Vec::new(),
                        position,
                        open_path: Vec::new(),
                        session: Some(prepared.session),
                        purpose,
                    });
                    cx.notify();
                })
                .log_err();
            },
        )
        .detach();
    }

    /// Where a menu opens, in window coordinates: under the pointer, except for
    /// a directory menu told to stay put, which opens at the listing's corner.
    pub(crate) fn menu_position(&self, purpose: &MenuPurpose, window: &Window) -> Point<Pixels> {
        match self.directory_menu_position {
            config::DirectoryMenuPosition::ListTopLeft
                if matches!(purpose, MenuPurpose::FavoritesMenu) =>
            {
                self.listing_top_left()
                    .unwrap_or_else(|| window.mouse_position())
            }
            _ => window.mouse_position(),
        }
    }

    /// The top-left corner of the listing's rows, in window coordinates: where a
    /// menu told to stay put opens. `None` until the listing has been drawn
    /// once, so the caller falls back to the pointer.
    pub(crate) fn listing_top_left(&self) -> Option<Point<Pixels>> {
        let bounds = self.hit_boxes.listing()?;
        let mut origin = bounds.origin;
        // Below the column headings when they stay on top, so the menu does
        // not cover them.
        if self.fixed_header && matches!(self.view_mode, ViewMode::List | ViewMode::Tree) {
            origin.y += gpui::px(super::view::listing::list::HEADER_HEIGHT);
        }
        Some(origin)
    }

    /// Closes the open menu without choosing.
    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// The pointer is over entry `index` of `level`: its submenu opens, and
    /// any deeper one closes.
    pub(crate) fn hover_menu_entry(
        &mut self,
        level: usize,
        index: usize,
        submenu: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        let wanted: Vec<usize> = menu
            .open_path
            .iter()
            .take(level)
            .copied()
            .chain(submenu.then_some(index))
            .collect();
        if menu.open_path != wanted {
            menu.open_path = wanted;
            cx.notify();
        }
    }

    /// Runs entry `id` of the open menu and closes it.
    pub(crate) fn choose_menu_item(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        cx.notify();
        if id == Command::MoreOptions as u32 {
            self.show_classic_menu(menu.purpose, window, cx);
            return;
        }
        let purpose = menu.purpose;
        let Some(session) = menu.session else {
            self.apply_choice(purpose, Choice::Own(id), window, cx);
            return;
        };
        // A Shell command may open its own dialogs: it runs between updates.
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let choice = shell_menu::run(session, id);
                this.update_in(cx, |pane, window, cx| {
                    pane.apply_choice(purpose, choice, window, cx)
                })
                .log_err();
            },
        )
        .detach();
    }

    // What an entry does, by what the menu was opened for.
    fn apply_choice(
        &mut self,
        purpose: MenuPurpose,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match purpose {
            MenuPurpose::Listing { .. } => self.apply_menu_choice(choice, window, cx),
            MenuPurpose::Place(place) => {
                match choice {
                    Choice::Verb(_) => self.open_place(&place, window, cx),
                    // Unpinning, renaming or deleting changes the list.
                    Choice::Ran => self.refresh_places(),
                    Choice::Dismissed | Choice::Own(_) => {}
                }
                cx.notify();
            }
            MenuPurpose::Columns(column) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::FitColumn) => {
                            if let Some(column) = column {
                                self.fit_column(column);
                            }
                        }
                        Some(Command::FitAllColumns) => {
                            (0..5).for_each(|column| self.fit_column(column))
                        }
                        Some(Command::ColumnType) => self.toggle_column(1),
                        Some(Command::ColumnSize) => self.toggle_column(2),
                        Some(Command::ColumnModified) => self.toggle_column(3),
                        Some(Command::ColumnPath) => self.toggle_column(4),
                        Some(Command::ColumnHeaderFixed) => {
                            let value = if self.fixed_header { "false" } else { "true" };
                            self.write_config("ui", "fixed_header", value.to_string(), cx);
                        }
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::Tag(tag) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::RenameTag) => {
                            let name = super::tags::Tags::get(tag, cx)
                                .map(|tag| tag.name)
                                .unwrap_or_default();
                            self.begin_sidebar_input(
                                super::places::SidebarInputPurpose::RenameTag(tag),
                                name,
                                window,
                                cx,
                            );
                        }
                        Some(Command::DeleteTag) => {
                            super::tags::Tags::delete(tag, cx);
                            if super::tags::tag_of_location(&self.cwd) == Some(tag) {
                                self.go_back(window, cx);
                            }
                        }
                        _ => {
                            if let Some((color, _)) = id
                                .checked_sub(FIRST_TAG_COLOR)
                                .and_then(|index| super::tags::COLORS.get(index as usize))
                            {
                                super::tags::Tags::recolor(tag, *color, cx);
                            } else if let Some(icon) =
                                id.checked_sub(FIRST_TAG_ICON).and_then(|index| {
                                    super::workspace_icons::WorkspaceIcon::ALL.get(index as usize)
                                })
                            {
                                super::tags::Tags::set_icon(tag, *icon, cx);
                            }
                        }
                    }
                }
                cx.notify();
            }
            MenuPurpose::NetworkPlace(address) => {
                if let Choice::Own(id) = choice
                    && Command::from_id(id) == Some(Command::RemoveNetworkPlace)
                {
                    super::network::NetworkPlaces::remove(&address, cx);
                }
                cx.notify();
            }
            // Taking a favorite out only drops the shortcut: the folder
            // itself is never touched. Renaming opens a field in the
            // sidebar; a submenu takes the pane's current folder in.
            MenuPurpose::FavoriteLink(favorite) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::RenameFavorite) => {
                            self.begin_favorite_rename(favorite, window, cx)
                        }
                        Some(Command::RemoveFavorite) => {
                            super::favorites::Favorites::remove(favorite, cx)
                        }
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::FavoriteSubmenu(favorite) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::RenameFavorite) => {
                            self.begin_favorite_rename(favorite, window, cx)
                        }
                        Some(Command::AddFavoriteCurrent) => {
                            super::favorites::Favorites::add_link(Some(favorite), &self.cwd, cx);
                        }
                        Some(Command::RemoveFavorite) => {
                            super::favorites::Favorites::remove(favorite, cx)
                        }
                        _ => {}
                    }
                }
                cx.notify();
            }
            // The directory menu (Ctrl+D): an entry goes to its folder;
            // "add current folder" puts the pane's folder at the top of the
            // list or into one of the submenus.
            MenuPurpose::FavoritesMenu => {
                if let Choice::Own(id) = choice {
                    if let Some(index) = id
                        .checked_sub(FIRST_FAVORITE)
                        .filter(|offset| *offset < FAVORITE_IDS)
                    {
                        if let Some(path) =
                            nth_favorite_path(&super::favorites::Favorites::all(cx), index as usize)
                        {
                            self.change_dir(path, window, cx);
                        }
                    } else if Command::from_id(id) == Some(Command::AddFavoriteCurrent) {
                        super::favorites::Favorites::add_link(None, &self.cwd, cx);
                    } else if let Some(index) = id
                        .checked_sub(FIRST_SUBMENU_TARGET)
                        .filter(|offset| *offset < SUBMENU_TARGETS)
                        && let Some((submenu, _)) =
                            super::favorites::Favorites::submenus(cx).get(index as usize)
                    {
                        super::favorites::Favorites::add_link(Some(*submenu), &self.cwd, cx);
                    }
                }
                cx.notify();
            }
            // A workspace item: opening it, or taking it out of the workspace.
            MenuPurpose::WorkspaceCard { tag, path } => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::OpenWorkspaceCard) => self.change_dir(path, window, cx),
                        Some(Command::RemoveWorkspaceCard) => {
                            super::tags::Tags::remove_path(&path, tag, cx);
                            self.refresh_workspace(cx);
                            self.reload(cx);
                        }
                        _ if id == FIRST_CARD_COLOR => {
                            super::tags::Tags::set_card_color(tag, &path, None, cx)
                        }
                        _ => {
                            if let Some((color, _)) = id
                                .checked_sub(FIRST_CARD_COLOR + 1)
                                .and_then(|index| super::tags::COLORS.get(index as usize))
                            {
                                super::tags::Tags::set_card_color(tag, &path, Some(*color), cx);
                            }
                        }
                    }
                }
                cx.notify();
            }
            MenuPurpose::SpaceTile(path) => {
                if let Choice::Own(id) = choice {
                    match Command::from_id(id) {
                        Some(Command::SpaceOpenLocation) => {
                            self.space_open_location(&path, window, cx)
                        }
                        Some(Command::SpaceDelete) => self.space_delete(&path, cx),
                        _ => {}
                    }
                }
                cx.notify();
            }
            MenuPurpose::Filter => {
                use super::filter::KindFilter;
                if let Choice::Own(id) = choice
                    && let Some(kind) = id
                        .checked_sub(FIRST_KIND)
                        .and_then(|index| KindFilter::ALL.get(index as usize).copied())
                {
                    self.set_kind_filter(kind, cx);
                }
            }
        }
    }

    // "Show more options": the classic Windows menu, with every entry an
    // extension draws itself, as Windows 11 keeps it.
    fn show_classic_menu(
        &mut self,
        purpose: MenuPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let MenuPurpose::Listing {
            target,
            one_folder,
            extended,
            ..
        } = purpose.clone()
        else {
            return;
        };
        let own = match &target {
            Target::Background(_) => self.background_entries(cx),
            _ => Vec::new(),
        };
        let dark = nohrs_ui::theme::theme::is_dark();
        tracing::info!("context_menu more_options requested");
        let (sender, receiver) = async_channel::bounded(1);
        let intercept = intercepted(one_folder);
        let own_first = matches!(target, Target::Background(_));
        let spawn_result = std::thread::Builder::new()
            .name("nohrs-classic-menu".into())
            .spawn(move || {
                let choice = shell_menu::show(&Request {
                    hwnd: hwnd as isize,
                    target: &target,
                    own: &own,
                    own_first,
                    extended,
                    dark,
                    intercept,
                    hide: &["paste"],
                });
                let _ = sender.send_blocking(choice);
            });
        if let Err(error) = spawn_result {
            tracing::error!("could not start the classic context menu thread: {error}");
            return;
        }
        cx.spawn_in(
            window,
            async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
                let Ok(choice) = receiver.recv().await else {
                    return;
                };
                this.update_in(cx, |pane, window, cx| {
                    pane.apply_choice(purpose, choice, window, cx)
                })
                .log_err();
            },
        )
        .detach();
    }

    /// The Windows menu for a sidebar place: Unpin from Quick access, Open
    /// in new window, Properties and the rest, as in Explorer's pane.
    pub(crate) fn open_place_menu(
        &mut self,
        place: super::places::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        self.show_menu(MenuPurpose::Place(place), Vec::new(), hwnd, window, cx);
    }

    /// A tag's menu in the sidebar: rename, colour, delete.
    pub(crate) fn open_tag_menu(&mut self, tag: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let workspace = super::tags::Tags::get(tag, cx);
        let current = workspace.as_ref().map(|tag| tag.color);
        let current_icon = workspace.as_ref().map(|tag| tag.icon());
        let icons = super::workspace_icons::WorkspaceIcon::ALL
            .iter()
            .enumerate()
            .map(|(index, icon)| {
                Entry::radio(
                    FIRST_TAG_ICON + index as u32,
                    icon.label(),
                    current_icon == Some(*icon),
                )
                .with_icon(icon.path())
            })
            .collect();
        let colors = super::tags::COLORS
            .iter()
            .enumerate()
            .map(|(index, (color, name))| {
                Entry::radio(
                    FIRST_TAG_COLOR + index as u32,
                    nohrs_core::i18n::tr(name),
                    current == Some(*color),
                )
            })
            .collect();
        let own = vec![
            Entry::command(Command::RenameTag as u32, t!("Renomear")).with_icon("icons/pencil.svg"),
            Entry::submenu(t!("Alterar ícone"), icons).with_icon("icons/aura-layers.svg"),
            Entry::submenu(t!("Cor"), colors).with_icon("icons/palette-2.svg"),
            Entry::Separator,
            Entry::command(Command::DeleteTag as u32, t!("Excluir espaço de trabalho"))
                .with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::Tag(tag), own, hwnd, window, cx);
    }

    /// A network place's menu in the sidebar.
    pub(crate) fn open_network_place_menu(
        &mut self,
        address: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let own = vec![
            Entry::command(
                Command::RemoveNetworkPlace as u32,
                t!("Remover dos locais de rede"),
            )
            .with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::NetworkPlace(address), own, hwnd, window, cx);
    }

    /// An item's menu on a workspace page: open it, colour it for this run,
    /// or take it out of the workspace. The item itself is untouched.
    pub(crate) fn open_workspace_card_menu(
        &mut self,
        tag: u32,
        path: String,
        is_directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let mut own = vec![
            Entry::command(Command::OpenWorkspaceCard as u32, t!("Abrir"))
                .with_icon("icons/folder-open.svg"),
            Entry::Separator,
        ];
        let current_color = super::tags::Tags::card_color(tag, &path, cx);
        let default_color = if is_directory {
            t!("Seguir a cor do espaço de trabalho")
        } else {
            t!("Seguir a regra de cor do tipo de arquivo")
        };
        let mut colors = vec![Entry::radio(
            FIRST_CARD_COLOR,
            default_color,
            current_color.is_none(),
        )];
        colors.extend(
            super::tags::COLORS
                .iter()
                .enumerate()
                .map(|(index, (color, name))| {
                    Entry::radio(
                        FIRST_CARD_COLOR + 1 + index as u32,
                        nohrs_core::i18n::tr(name),
                        current_color == Some(*color),
                    )
                }),
        );
        own.push(Entry::submenu(t!("Cor do item"), colors).with_icon("icons/palette-2.svg"));
        own.push(Entry::Separator);
        own.push(
            Entry::command(
                Command::RemoveWorkspaceCard as u32,
                t!("Remover do espaço de trabalho"),
            )
            .with_icon("icons/trash-2.svg"),
        );
        self.show_menu(
            MenuPurpose::WorkspaceCard { tag, path },
            own,
            hwnd,
            window,
            cx,
        );
    }

    /// A favorite shortcut's menu in the sidebar: rename, or take the
    /// shortcut out. The folder itself is never touched.
    pub(crate) fn open_favorite_link_menu(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::RenameFavorite as u32, t!("Renomear"))
                .with_icon("icons/pencil.svg"),
            Entry::Separator,
            Entry::command(
                Command::RemoveFavorite as u32,
                t!("Remover das pastas favoritas"),
            )
            .with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::FavoriteLink(id), own, hwnd, window, cx);
    }

    /// A favorite submenu's menu in the sidebar: rename, take the pane's
    /// current folder into it, or delete it with everything it holds.
    pub(crate) fn open_favorite_submenu_menu(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::RenameFavorite as u32, t!("Renomear"))
                .with_icon("icons/pencil.svg"),
            Entry::command(
                Command::AddFavoriteCurrent as u32,
                t!("Adicionar pasta atual"),
            )
            .with_icon("icons/plus.svg"),
            Entry::Separator,
            Entry::command(
                Command::RemoveFavorite as u32,
                t!("Remover das pastas favoritas"),
            )
            .with_icon("icons/trash-2.svg"),
        ];
        self.show_menu(MenuPurpose::FavoriteSubmenu(id), own, hwnd, window, cx);
    }

    // Opens a field in the sidebar holding entry `id`'s name, selected.
    fn begin_favorite_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let name = super::favorites::Favorites::get(id, cx)
            .map(|item| item.name)
            .unwrap_or_default();
        self.sidebar_visible = true;
        self.begin_sidebar_input(
            super::places::SidebarInputPurpose::RenameFavorite(id),
            name,
            window,
            cx,
        );
    }

    /// The directory menu (Ctrl+D), as Total Commander's: the favorite
    /// folders in a popup, submenus the user made up as submenus of it, and
    /// the pane's current folder added to the list from there.
    pub(crate) fn open_favorites_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let mut own = favorite_menu_entries(&super::favorites::Favorites::all(cx), &mut 0);
        if !own.is_empty() {
            own.push(Entry::Separator);
        }
        // "Add the current folder": at the top of the list, or into one of
        // the submenus already made. With no submenu to choose from, the
        // entry is the one command instead of a submenu of one.
        let submenus = super::favorites::Favorites::submenus(cx);
        own.push(if submenus.is_empty() {
            Entry::command(
                Command::AddFavoriteCurrent as u32,
                t!("Adicionar pasta atual"),
            )
            .with_icon("icons/plus.svg")
        } else {
            let mut entries = vec![
                Entry::command(Command::AddFavoriteCurrent as u32, t!("No início da lista")),
                Entry::Separator,
            ];
            for (index, (_, label)) in submenus.iter().take(SUBMENU_TARGETS as usize).enumerate() {
                entries.push(Entry::command(FIRST_SUBMENU_TARGET + index as u32, label));
            }
            Entry::submenu(t!("Adicionar pasta atual"), entries).with_icon("icons/plus.svg")
        });
        self.show_menu(MenuPurpose::FavoritesMenu, own, hwnd, window, cx);
    }

    /// The column header's menu, as Explorer's: fit one column or all, and
    /// which columns to show. `column` is the one right-clicked, if any.
    pub(crate) fn open_column_menu(
        &mut self,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let own = vec![
            Entry::command(Command::FitColumn as u32, t!("Ajustar coluna ao conteúdo"))
                .with_icon("icons/columns.svg")
                .enabled(column.is_some_and(|column| self.column_visible(column))),
            Entry::command(
                Command::FitAllColumns as u32,
                t!("Ajustar todas as colunas ao conteúdo"),
            )
            .with_icon("icons/table.svg"),
            Entry::Separator,
            Entry::check(Command::ColumnName as u32, t!("Nome"), true).enabled(false),
            Entry::check(
                Command::ColumnType as u32,
                t!("Tipo"),
                self.column_visible(1),
            ),
            Entry::check(
                Command::ColumnSize as u32,
                t!("Tamanho"),
                self.column_visible(2),
            ),
            Entry::check(
                Command::ColumnModified as u32,
                t!("Data de modificação"),
                self.column_visible(3),
            ),
            Entry::check(
                Command::ColumnPath as u32,
                t!("Caminho"),
                self.column_visible(4),
            ),
            Entry::Separator,
            // The heading row itself: whether it stays while the rows scroll.
            Entry::check(
                Command::ColumnHeaderFixed as u32,
                t!("Cabeçalho fixo"),
                self.fixed_header,
            ),
        ];
        self.show_menu(MenuPurpose::Columns(column), own, hwnd, window, cx);
    }

    /// The bottom bar's filter menu: one entry per kind, the current one
    /// ticked; picking one shows only that kind.
    pub(crate) fn open_filter_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::filter::KindFilter;
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        let current = self.kind_filter;
        let mut own: Vec<Entry> = Vec::new();
        for (index, kind) in KindFilter::ALL.into_iter().enumerate() {
            let icon = match kind {
                KindFilter::All => "icons/layout-dashboard.svg",
                KindFilter::Folders => "icons/folder.svg",
                KindFilter::Files => "icons/file.svg",
                KindFilter::Images => "icons/image.svg",
                KindFilter::Videos => "icons/film.svg",
                KindFilter::Audio => "icons/music.svg",
                KindFilter::Documents => "icons/file-text.svg",
                KindFilter::Archives => "icons/archive.svg",
                KindFilter::Programs => "icons/app-window.svg",
            };
            own.push(
                Entry::check(
                    FIRST_KIND + index as u32,
                    kind.menu_label(),
                    kind == current,
                )
                .with_icon(icon),
            );
            // "Tudo", then folders and files, then the kinds of file.
            if matches!(kind, KindFilter::All | KindFilter::Files) {
                own.push(Entry::Separator);
            }
        }
        self.show_menu(MenuPurpose::Filter, own, hwnd, window, cx);
    }

    /// The view flyout of the empty space's menu.
    fn view_entries(&self) -> Vec<Entry> {
        let theme = theme_mode();
        vec![
            Entry::radio(
                Command::ViewGrid as u32,
                t!("Ícones"),
                !self.columns_mode && self.view_mode == ViewMode::Grid,
            ),
            Entry::radio(
                Command::ViewCompact as u32,
                t!("Lista"),
                !self.columns_mode && self.view_mode == ViewMode::Compact,
            ),
            Entry::radio(
                Command::ViewTree as u32,
                t!("Árvore"),
                !self.columns_mode && self.view_mode == ViewMode::Tree,
            ),
            Entry::radio(
                Command::ViewList as u32,
                t!("Detalhes"),
                !self.columns_mode && self.view_mode == ViewMode::List,
            ),
            Entry::radio(
                Command::ViewColumns as u32,
                t!("Colunas"),
                self.columns_mode,
            )
            .with_icon("icons/columns.svg"),
            Entry::Separator,
            // The folder's size, drawn instead of listed.
            Entry::radio(
                Command::ViewSpaceMap as u32,
                t!("Mapa de espaço"),
                self.space_map_open(),
            )
            .with_icon("icons/treemap.svg"),
            Entry::Separator,
            Entry::check(
                Command::ToggleDirectoryExpand as u32,
                t!("Expandir diretórios"),
                self.directory_expanded,
            ),
            Entry::Separator,
            Entry::check(
                Command::ToggleHidden as u32,
                t!("Itens ocultos"),
                self.show_hidden,
            ),
            Entry::Separator,
            Entry::submenu(
                t!("Tema"),
                vec![
                    Entry::radio(
                        Command::ThemeDark as u32,
                        t!("Escuro"),
                        theme == ThemeMode::Dark,
                    ),
                    Entry::radio(
                        Command::ThemeLight as u32,
                        t!("Claro"),
                        theme == ThemeMode::Light,
                    ),
                    Entry::radio(
                        Command::ThemeSystem as u32,
                        t!("Igual ao Windows"),
                        theme == ThemeMode::System,
                    ),
                ],
            )
            .with_icon("icons/palette-2.svg"),
        ]
    }

    /// The sort flyout: the key, the direction, and the grouping.
    fn sort_entries(&self) -> Vec<Entry> {
        let sort = |command, label, key| Entry::radio(command as u32, label, self.sort_key == key);
        let group = |command, label, by| Entry::radio(command as u32, label, self.group_by == by);
        vec![
            sort(Command::SortName, t!("Nome"), SortKey::Name),
            sort(Command::SortType, t!("Tipo"), SortKey::Type),
            sort(Command::SortSize, t!("Tamanho"), SortKey::Size),
            sort(
                Command::SortModified,
                t!("Data de modificação"),
                SortKey::Modified,
            ),
            Entry::Separator,
            Entry::radio(
                Command::SortAscending as u32,
                t!("Crescente"),
                self.sort_asc,
            ),
            Entry::radio(
                Command::SortDescending as u32,
                t!("Decrescente"),
                !self.sort_asc,
            ),
            Entry::Separator,
            Entry::submenu(
                t!("Agrupar por"),
                vec![
                    group(Command::GroupNone, t!("Nenhum"), GroupBy::None),
                    Entry::Separator,
                    group(Command::GroupKind, t!("Tipo"), GroupBy::Kind),
                    group(
                        Command::GroupModified,
                        t!("Data de modificação"),
                        GroupBy::Modified,
                    ),
                    group(
                        Command::GroupModifiedFlat,
                        t!("Data de modificação sem grupos"),
                        GroupBy::ModifiedFlat,
                    ),
                    group(Command::GroupSize, t!("Tamanho"), GroupBy::Size),
                ],
            )
            .with_icon("icons/layers.svg"),
        ]
    }

    fn apply_menu_choice(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Dismissed => {}
            Choice::Own(id) => {
                if let Some(command) = Command::from_id(id) {
                    self.run_command(command, window, cx);
                } else if (FIRST_TAG..FIRST_TAG + TAG_IDS).contains(&id) {
                    let tag = id - FIRST_TAG;
                    let paths = self.selected_paths();
                    super::tags::Tags::toggle(&paths, tag, cx);
                } else if let Some(kind) = id
                    .checked_sub(FIRST_SELECT_KIND)
                    .and_then(|index| SELECT_KINDS.get(index as usize))
                {
                    self.select_kind(*kind, cx);
                }
            }
            Choice::Verb(verb) => match verb.as_str() {
                "copy" => self.copy_selection(cx),
                "cut" => self.cut_selection(cx),
                "delete" => {
                    if super::wfx::is_location(&self.cwd) {
                        self.request_wfx_delete(window, cx);
                    } else {
                        self.trash_selection(cx);
                    }
                }
                "rename" => {
                    if let Some(row) = self.active_row() {
                        self.begin_rename(row, window, cx);
                    }
                }
                "open" | "explore" => {
                    let folder = self.selected_paths().into_iter().next().and_then(|path| {
                        self.filtered_entries
                            .iter()
                            .find(|entry| entry.path == path)
                            .cloned()
                    });
                    if let Some(folder) = folder {
                        self.activate_entry(folder, window, cx);
                    }
                }
                _ => {}
            },
            // The Shell may have created, moved or deleted something ("New",
            // "Send to", an archiver); the listing is read again either way.
            Choice::Ran => self.reload(cx),
        }
        cx.notify();
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Undo => self.undo(cx),
            Command::Redo => self.redo(cx),
            Command::SelectAllRows => {
                self.select_all();
                cx.notify();
            }
            Command::InvertSelectionRows => self.invert_selection(cx),
            Command::ClearSelectionRows => self.clear_selection_and_notify(cx),
            Command::SelectOddFiles => self.select_odd_or_even(true, cx),
            Command::SelectEvenFiles => self.select_odd_or_even(false, cx),
            Command::SelectSameName => self.select_same_name(cx),
            Command::SelectSameExtension => self.select_same_extension(cx),
            Command::SelectToday => self.select_today(cx),
            Command::SelectLastSevenDays => self.select_last_seven_days(cx),
            Command::SelectEmptyFiles => self.select_empty_files(cx),
            Command::DeleteEmptyDirs => {
                let folder = self.active_path.clone();
                if let Some(folder) = folder {
                    self.delete_empty_dirs(folder, cx);
                }
            }
            Command::OrganizeSelectedFiles => {
                self.open_organize_files(super::organize::Scope::Selected, cx);
            }
            Command::OrganizeFolderFiles => {
                self.open_organize_files(super::organize::Scope::Folder, cx);
            }
            Command::HashMd5 => self.copy_hashes(super::hash::Algorithm::Md5, cx),
            Command::HashSha1 => self.copy_hashes(super::hash::Algorithm::Sha1, cx),
            Command::HashSha256 => self.copy_hashes(super::hash::Algorithm::Sha256, cx),
            Command::OpenSelection => self.open_menu_selection(window, cx),
            Command::ViewList => self.set_view_mode(ViewMode::List, cx),
            Command::ViewGrid => self.set_view_mode(ViewMode::Grid, cx),
            Command::ViewTree => self.set_view_mode(ViewMode::Tree, cx),
            Command::ViewCompact => self.set_view_mode(ViewMode::Compact, cx),
            Command::ViewColumns => self.enter_columns_view(cx),
            // The space map measures a local folder with `std::fs`; a plugin
            // directory has no local path to measure.
            Command::ViewSpaceMap | Command::SpaceMapSelection
                if super::wfx::is_location(&self.cwd) =>
            {
                self.set_status(
                    StatusLevel::Info,
                    t!("O mapa de espaço não está disponível em diretórios de plugins.")
                        .to_string(),
                );
                cx.notify();
            }
            Command::ViewSpaceMap => self.toggle_space_map(cx),
            Command::SpaceMapSelection => {
                let folder = self.selected_paths().into_iter().next();
                if let Some(folder) = folder {
                    if super::wfx::is_location(&folder) {
                        self.set_status(
                            StatusLevel::Info,
                            t!("O mapa de espaço não está disponível em diretórios de plugins.")
                                .to_string(),
                        );
                        cx.notify();
                        return;
                    }
                    self.open_space_map_on(folder, cx);
                }
            }
            Command::ToggleDirectoryExpand => {
                self.directory_expanded = !self.directory_expanded;
                self.reload(cx);
            }
            // Written to the config like the theme, so it lasts; the reload
            // that follows is what applies it.
            Command::ToggleHidden => {
                let value = if self.show_hidden { "false" } else { "true" };
                self.write_config("ui", "show_hidden", value.to_string(), cx);
            }
            Command::ThemeDark => self.write_config("theme", "mode", "\"dark\"".into(), cx),
            Command::ThemeLight => self.write_config("theme", "mode", "\"light\"".into(), cx),
            Command::ThemeSystem => self.write_config("theme", "mode", "\"system\"".into(), cx),
            Command::SortName => self.set_sort(SortKey::Name, self.sort_asc, cx),
            Command::SortType => self.set_sort(SortKey::Type, self.sort_asc, cx),
            Command::SortSize => self.set_sort(SortKey::Size, self.sort_asc, cx),
            Command::SortModified => self.set_sort(SortKey::Modified, self.sort_asc, cx),
            Command::SortAscending => self.set_sort(self.sort_key, true, cx),
            Command::SortDescending => self.set_sort(self.sort_key, false, cx),
            Command::Refresh => self.reload(cx),
            Command::Paste => self.paste_into_cwd(window, cx),
            Command::NewFolder => self.create_new_folder(window, cx),
            Command::BatchRename => self.open_batch_rename(window, cx),
            Command::Compress7z | Command::CompressSelection7z => {
                self.compress_selection(super::archive_ops::Format::SevenZip, cx)
            }
            Command::CompressZipStandard => {
                self.compress_selection(super::archive_ops::Format::ZipStandard, cx)
            }
            Command::CompressZipFast => {
                self.compress_selection(super::archive_ops::Format::ZipFast, cx)
            }
            Command::CompressZipMax => {
                self.compress_selection(super::archive_ops::Format::ZipMax, cx)
            }
            Command::CompressTar => self.compress_selection(super::archive_ops::Format::Tar, cx),
            Command::CompressTarGz => {
                self.compress_selection(super::archive_ops::Format::TarGz, cx)
            }
            Command::CompressIso => self.compress_selection(super::archive_ops::Format::Iso, cx),
            Command::ExtractArchive => self.extract_active_and_navigate(window, cx),
            Command::GroupNone => self.set_group_by(GroupBy::None),
            Command::GroupKind => self.set_group_by(GroupBy::Kind),
            Command::GroupModified => self.set_group_by(GroupBy::Modified),
            Command::GroupModifiedFlat => self.set_group_by(GroupBy::ModifiedFlat),
            Command::GroupSize => self.set_group_by(GroupBy::Size),
            Command::Cut => self.cut_selection(cx),
            Command::Copy => self.copy_selection(cx),
            Command::Delete => {
                if super::wfx::is_location(&self.cwd) {
                    self.request_wfx_delete(window, cx);
                } else {
                    self.trash_selection(cx);
                }
            }
            Command::Rename => {
                if let Some(row) = self.active_row() {
                    self.begin_rename(row, window, cx);
                }
            }
            Command::NewTag => {
                // Made, put on the selection, and named in the sidebar.
                let paths = self.selected_paths();
                let name = t!("Novo espaço de trabalho").to_string();
                let id = super::tags::Tags::create(name.clone(), &paths, cx);
                self.sidebar_visible = true;
                self.begin_sidebar_input(
                    super::places::SidebarInputPurpose::RenameTag(id),
                    name,
                    window,
                    cx,
                );
            }
            Command::FitColumn
            | Command::FitAllColumns
            | Command::ColumnName
            | Command::ColumnType
            | Command::ColumnSize
            | Command::ColumnModified
            | Command::ColumnPath
            | Command::ColumnHeaderFixed
            | Command::RenameTag
            | Command::DeleteTag
            | Command::RemoveNetworkPlace
            | Command::RemoveFavorite
            | Command::RenameFavorite
            | Command::AddFavoriteCurrent
            | Command::OpenWorkspaceCard
            | Command::RemoveWorkspaceCard
            | Command::SpaceOpenLocation
            | Command::SpaceDelete
            | Command::MoreOptions => {}
            Command::OpenInNewTab => self.open_selection_in_new_tabs(window, cx),
            Command::OpenInOtherPaneTab => self.open_selection_in_other_pane_tabs(cx),
            Command::CopyPath => self.copy_path(cx),
            Command::OpenTerminalHere => {
                let folder = self.menu_open_folder();
                self.open_terminal_here(&folder, cx);
            }
            Command::OpenExplorerHere => {
                let folder = self.menu_open_folder();
                self.open_program_at(OpenIn::FileExplorer, &folder, cx);
            }
            Command::OpenTotalCommander => {
                let folder = self.menu_open_folder();
                self.open_total_commander(&folder, cx);
            }
            Command::OpenWithDialog => self.open_with_dialog(window, cx),
            Command::SearchCurrentFolder => {
                // The standalone search window, seeded with the folder on
                // screen: what Ctrl+Alt+F does, from the menu.
                if !self.cwd.is_empty() {
                    let mut seed = self.cwd.clone();
                    if !seed.ends_with(std::path::MAIN_SEPARATOR) {
                        seed.push(std::path::MAIN_SEPARATOR);
                    }
                    crate::search_window::open_for_folder(seed, cx).log_err();
                }
            }
            Command::Properties => {
                let paths = self.selected_paths();
                if let [path] = paths.as_slice() {
                    self.show_properties(path, window, cx);
                }
            }
            Command::FolderProperties => {
                let folder = self.cwd.clone();
                self.show_properties(&folder, window, cx);
            }
            Command::OpenCommandPrompt => self.open_in(OpenIn::CommandPrompt, cx),
            Command::OpenPowerShell => self.open_in(OpenIn::PowerShell, cx),
            Command::OpenWindowsTerminal => self.open_in(OpenIn::WindowsTerminal, cx),
            Command::OpenFileExplorer => self.open_in(OpenIn::FileExplorer, cx),
        }
    }

    fn open_menu_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries: Vec<_> = self
            .filtered_entries
            .iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .cloned()
            .collect();
        for entry in entries {
            let navigates = entry.kind == "dir" || super::archive::is_archive_file(&entry.path);
            let picking = crate::file_dialog::picking().is_some();
            self.activate_entry(entry, window, cx);
            if navigates || picking {
                break;
            }
        }
    }

    pub(crate) fn write_config(
        &mut self,
        section: &'static str,
        key: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let path = config::paths::config_file();
        let write =
            cx.background_spawn(async move { config::set_value(&path, section, key, &value) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            if let Err(error) = write.await {
                this.update(cx, |pane, cx| {
                    pane.set_status(
                        StatusLevel::Error,
                        tf!(
                            "Não foi possível salvar {section}.{key}: {error}",
                            section = section,
                            key = key,
                            error = error
                        ),
                    );
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
    }
}

// "Copiar (Ctrl+C)", with whatever keys the command has now.
fn labelled(label: &str, action: Action) -> &'static str {
    interned(nohrs_core::shortcuts::with_keys(label, action))
}

fn quick_actions() -> Vec<QuickAction> {
    vec![
        QuickAction {
            id: Command::Cut as u32,
            icon: "icons/scissors.svg",
            label: labelled(t!("Recortar"), Action::Cut),
        },
        QuickAction {
            id: Command::Copy as u32,
            icon: "icons/copy.svg",
            label: labelled(t!("Copiar"), Action::Copy),
        },
        QuickAction {
            id: Command::Rename as u32,
            icon: "icons/pencil.svg",
            label: labelled(t!("Renomear"), Action::Rename),
        },
        QuickAction {
            id: Command::Delete as u32,
            icon: "icons/trash-2.svg",
            label: labelled(t!("Excluir"), Action::Trash),
        },
    ]
}

#[cfg(test)]
#[path = "context_menu_tests.rs"]
mod interaction_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_ids_round_trip_and_stay_below_the_shell_range() {
        for command in Command::ALL {
            assert_eq!(Command::from_id(command as u32), Some(command));
            assert!((command as u32) < 0x1000);
        }
        assert_eq!(Command::from_id(0), None);
    }
}
