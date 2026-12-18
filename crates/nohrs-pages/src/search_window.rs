//! Standalone Everything-style search window.
//!
//! This view deliberately keeps only the small hit records returned by the
//! indexer. It does not walk the filesystem or duplicate the Explorer index.
//!
//! It is also a small file manager of its own: opening a folder lands in the
//! app's Explorer instead of Explorer.exe, a right-click offers the basic file
//! operations against the Explorer's own clipboard, `Alt+Q` previews the
//! selection, and `Alt+<digit|letter>` activates a result by position. The
//! results can be multi-selected with Ctrl/Shift and dragged out to any
//! window that takes dropped files, as the Explorer lists them.
//!
//! Filters narrow a search to what they match: `@` in the field lists them,
//! and one picked there (or in the list beside the results) shows as a
//! coloured button under the field, with an `×` on hover and Backspace in an
//! empty field taking it off (see [`crate::search_filters`]). The programs of
//! the Start Menu are listed after the best match, and the places gone to
//! often come first.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AppContext, Bounds, ClipboardItem, Context, Div, Entity, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Render,
    Point, ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, WeakEntity,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, img, point, px, rgb, rgba,
    size, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Icon, IconName, Root};
use nohrs_core::config::{Search, SearchFilter};
use nohrs_core::shortcuts::Chord;
use nohrs_services::fs::ops;
use nohrs_services::fs::trash::Ledger;
use nohrs_services::launch::{StartMenuApp, on_shell_thread, start_menu_app};
use nohrs_ui::theme::theme;
use serde::{Deserialize, Serialize};

use crate::explorer::IndexedSearchHit;
use crate::explorer::everything::{self, WholeComputerError, WholeComputerHit};
use crate::explorer::file_ops::{self, ClipMode};
use crate::explorer::type_style::{TypeColorRules, TypeStyle};
use crate::search_filters::{self, FilterDialog, Outcome};

mod double_ctrl;

const WIDTH: f32 = 1180.0;
const HEIGHT: f32 = 650.0;
const LIMIT: usize = 20_000;
const DEBOUNCE: Duration = Duration::from_millis(70);
/// How long a typed search has to stand before it is kept in the history:
/// long enough that the prefixes typed on the way to a word are not.
const HISTORY_DELAY: Duration = Duration::from_millis(900);
/// How many recent searches the history keeps and its menu lists.
const MAX_HISTORY: usize = 12;
/// How long to wait before asking again while the whole-computer index is
/// still being read or walked.
const INDEX_POLL: Duration = Duration::from_millis(400);
/// How many times a search may ask for the index before giving up on it: the
/// first whole-computer search of a run reads the saved table back from disk,
/// which takes seconds, and the indexer service's cold first build on a large
/// machine takes minutes — the window shows how many names it has read so far
/// while it waits, so the budget covers the whole build (6 minutes).
const PREPARE_TRIES: usize = 900;
/// Width of the preview pane `Alt+Q` opens on the right.
const PREVIEW_WIDTH: f32 = 360.0;
/// Width of the list of filters on the left.
const FILTERS_WIDTH: f32 = 190.0;
/// How much of a text file the preview reads. A preview that renders a whole
/// log file is slower than the search that found it.
const TEXT_PREVIEW_BYTES: u64 = 32 * 1024;
/// Lines of a text file shown in the preview.
const TEXT_PREVIEW_LINES: usize = 160;
/// Entries counted for a folder's preview before the count is called "2000+".
const FOLDER_PREVIEW_LIMIT: usize = 2000;
/// Images larger than this are described instead of decoded: the preview pane
/// is a few hundred pixels wide, and decoding a huge photo at full size costs
/// far more memory than the preview is worth.
const MAX_PREVIEW_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
/// How far the pointer travels with the left button held before a press on a
/// result becomes a drag out, as the explorer's listing uses (Windows'
/// `SM_CXDRAG`, 4 px each way, rounded up for high-DPI screens).
const DRAG_THRESHOLD: f32 = 6.0;

/// Width of the "键" column.
const KEY_WIDTH: f32 = 22.0;
/// Width of the icon column.
const ICON_WIDTH: f32 = 20.0;
/// Width of the draggable space between two columns.
const DIVIDER_WIDTH: f32 = 8.0;
/// Horizontal padding of the header and the rows.
const ROW_INSET: f32 = 12.0;
const MIN_NAME_WIDTH: f32 = 120.0;
const MAX_NAME_WIDTH: f32 = 720.0;
const MIN_SIZE_WIDTH: f32 = 56.0;
const MAX_SIZE_WIDTH: f32 = 220.0;
const MIN_MODIFIED_WIDTH: f32 = 100.0;
const MAX_MODIFIED_WIDTH: f32 = 280.0;
const DEFAULT_NAME_WIDTH: f32 = 230.0;
const DEFAULT_SIZE_WIDTH: f32 = 90.0;
const DEFAULT_MODIFIED_WIDTH: f32 = 160.0;

/// A column whose width a header divider changes.
#[derive(Clone, Copy)]
enum ResizeColumn {
    Name,
    Size,
    Modified,
}

/// The widths the header and the rows share; the path column takes the rest.
#[derive(Clone, Copy)]
struct ColumnWidths {
    name: f32,
    size: f32,
    modified: f32,
}

/// A divider being dragged.
struct ColumnResize {
    column: ResizeColumn,
    start_x: Pixels,
    start_width: f32,
}

/// A left press on a result that may turn into a drag out once the pointer
/// moves past [`DRAG_THRESHOLD`]. The key, not the row index, so a reorder or a
/// late program batch cannot point the drag at another row.
struct ResultDragCandidate {
    key: RowKey,
    origin: Point<Pixels>,
}

/// What the result list is ordered by, once a heading has been clicked. The
/// names are how the choice is kept between openings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SortKey {
    Name,
    Path,
    Size,
    Modified,
    /// The kind of file the name's extension says it is.
    Kind,
}

/// What tells a result apart from the others, for a selection to follow it
/// when the list is reordered or program rows are added: whether it is a
/// program, its path and its name.
type RowKey = (bool, String, String);

fn row_key(result: &SearchResult) -> RowKey {
    (
        result.app.is_some(),
        result.hit.path.clone(),
        result.name.clone(),
    )
}

fn same_row(result: &SearchResult, key: &RowKey) -> bool {
    result.app.is_some() == key.0 && result.hit.path == key.1 && result.name == key.2
}

impl SortKey {
    /// What the sort menu calls the key.
    fn label(self) -> &'static str {
        match self {
            Self::Name => "名称",
            Self::Path => "路径",
            Self::Size => "大小",
            Self::Modified => "修改日期",
            Self::Kind => "类型",
        }
    }
}

/// Where folders sit among the files when the list is sorted by a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FolderPlacement {
    Top,
    Mixed,
    Bottom,
}

impl FolderPlacement {
    fn label(self) -> &'static str {
        match self {
            Self::Top => "置顶",
            Self::Mixed => "混排",
            Self::Bottom => "置底",
        }
    }
}

/// What the results are drawn in groups under, each group with a heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupBy {
    Match,
    Kind,
    Modified,
    Folder,
    Size,
    None,
}

impl GroupBy {
    /// Every choice, in the order the menu lists them.
    const ALL: [Self; 6] = [
        Self::Match,
        Self::Kind,
        Self::Modified,
        Self::Folder,
        Self::Size,
        Self::None,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Match => "匹配程度",
            Self::Kind => "类型",
            Self::Modified => "修改日期",
            Self::Folder => "所在文件夹",
            Self::Size => "大小",
            Self::None => "(无)",
        }
    }

    /// What the menu says the grouping does.
    fn detail(self) -> &'static str {
        match self {
            Self::Match => "跳转、最佳匹配、应用、文件夹、文件",
            Self::Kind => "文件夹、文档、图片…分开列出",
            Self::Modified => "今天、昨天、上周…",
            Self::Folder => "同一文件夹里的结果放在一起",
            Self::Size => "从巨大到极小",
            Self::None => "一个列表，只按排序",
        }
    }
}

/// Accelerators run digits first and then letters with `q` left out: `Alt+Q`
/// toggles the preview, so it cannot also open the 27th result.
const ACCELERATOR_DIGITS: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];
const ACCELERATOR_LETTERS: [char; 25] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'r', 's', 't',
    'u', 'v', 'w', 'x', 'y', 'z',
];

/// The accelerator for the result at `index`, if it is within reach.
fn accelerator(index: usize) -> Option<char> {
    ACCELERATOR_DIGITS.get(index).copied().or_else(|| {
        let letter = index.checked_sub(ACCELERATOR_DIGITS.len())?;
        ACCELERATOR_LETTERS.get(letter).copied()
    })
}

/// The single character a row shows for its accelerator, the way Everything's
/// "键" column does: the modifier is explained once, not repeated on every row.
fn accelerator_label(character: char) -> String {
    character.to_ascii_uppercase().to_string()
}

/// The result position a pressed accelerator names, if the key is one.
fn accelerator_index(key: &str) -> Option<usize> {
    let mut characters = key.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    if let Some(index) = ACCELERATOR_DIGITS
        .iter()
        .position(|digit| *digit == character)
    {
        return Some(index);
    }
    ACCELERATOR_LETTERS
        .iter()
        .position(|letter| *letter == character)
        .map(|index| index + ACCELERATOR_DIGITS.len())
}

#[derive(Clone, Debug)]
struct SearchResult {
    hit: IndexedSearchHit,
    name: String,
    directory: String,
    /// A program of the Start Menu, started through the Shell; `None` for a
    /// file or folder the index answered with.
    app: Option<StartMenuApp>,
    /// How the index ranked the hit: its class of match, how noisy it was and
    /// how recent; `0` for a program.
    score: u32,
    /// Where the index put this hit. Once a heading has reordered the list,
    /// this is the only way back to the order the index answers in.
    arrived: usize,
}

/// What the preview pane is showing.
#[derive(Clone)]
enum PreviewKind {
    Loading,
    Folder { children: Option<usize> },
    Image,
    Text { text: String, truncated: bool },
    Other { reason: String },
}

struct Preview {
    path: PathBuf,
    kind: PreviewKind,
    size: u64,
    modified: u32,
}

/// An open inline rename: the path it started from and the field holding the
/// typed name.
struct RenameState {
    original_path: PathBuf,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// A resizable, standalone window for searching the resident filename index.
pub struct SearchWindow {
    input: Entity<InputState>,
    results: Vec<SearchResult>,
    selected: Option<usize>,
    /// Every picked result, by row key. A plain click leaves one row here;
    /// Ctrl/Cmd-clicks and Shift ranges add to it, and a drag carries all the
    /// files and folders in it. `selected` stays the lead row the keyboard and
    /// the preview follow.
    selection: HashSet<RowKey>,
    /// Where a Shift range grows from, by row key so a reorder keeps it.
    selection_anchor: Option<RowKey>,
    /// A left press on a result that may become a drag out.
    drag_candidate: Option<ResultDragCandidate>,
    query: String,
    status: String,
    generation: u64,
    _input_subscription: Subscription,
    _search_task: Option<Task<()>>,
    scroll_handle: UniformListScrollHandle,
    /// Whether `Alt+Q` has the preview pane open.
    preview_visible: bool,
    preview: Option<Preview>,
    /// Bumped on every load and on every selection change, so a slow read can
    /// never land on top of a newer selection.
    preview_generation: u64,
    renaming: Option<RenameState>,
    /// The same ledger the Explorer writes, for the right-click Delete.
    trash_ledger: Ledger,
    /// What the list is ordered by once a heading has been clicked.
    sort: Option<(SortKey, bool)>,
    /// Where folders sit among the files when a sort key is picked.
    folder_placement: FolderPlacement,
    /// What the results are grouped under.
    group: GroupBy,
    /// The highlight that travels to the row the pointer is over, as the
    /// explorer's listing draws it.
    hover_highlight: crate::moving_highlight::Highlight,
    widths: ColumnWidths,
    resizing: Option<ColumnResize>,
    /// The menu a right click opened, if any.
    menu: Option<crate::drawn_menu::Menu>,
    /// The result the open menu acts on.
    menu_index: Option<usize>,
    /// The filter the open menu acts on, in the list.
    filter_index: Option<usize>,
    /// The dialog about the filters, while one is open over the window.
    dialog: Option<Entity<FilterDialog>>,
    /// The order a filter switched on asks the list to be in, for as long as
    /// it is on. A click on a heading ends it.
    filter_sort: Option<(SortKey, bool)>,
    /// The filter switched on, by name: it shows as a button beside the field
    /// and narrows the search to what it names. One at a time.
    active: Option<String>,
}

impl crate::drawn_menu::MenuHost for SearchWindow {
    fn menu(&self) -> Option<&crate::drawn_menu::Menu> {
        self.menu.as_ref()
    }

    fn set_menu(&mut self, menu: Option<crate::drawn_menu::Menu>) {
        // The result the menu acts on outlives the menu: it is closed before
        // `choose` runs, and that is where the index is read.
        self.menu = menu;
    }

    fn choose(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if (MENU_OPEN..=MENU_COPY_NAME).contains(&id) {
            let Some(index) = self.menu_index.take() else {
                return;
            };
            match id {
                MENU_OPEN => self.open_result(index, cx),
                MENU_REVEAL => self.reveal_result(index, cx),
                MENU_COPY => self.copy_result(index, false, cx),
                MENU_CUT => self.copy_result(index, true, cx),
                MENU_TRASH => self.trash_result(index, cx),
                MENU_RENAME => self.begin_rename(index, window, cx),
                MENU_COPY_PATH => self.copy_path(index, cx),
                MENU_COPY_NAME => self.copy_name(index, cx),
                _ => {}
            }
        } else if (FILTER_EDIT..=FILTER_ALL).contains(&id) {
            let index = self.filter_index.take();
            match id {
                FILTER_EDIT => self.edit_filter(index, None, window, cx),
                FILTER_COPY => self.copy_filter(index, cx),
                FILTER_DELETE => self.delete_filter(index, cx),
                FILTER_ADD_TO => self.add_filter_from_search(window, cx),
                FILTER_FIND => self.find_filter(window, cx),
                FILTER_ORGANIZE => self.organize_filters(window, cx),
                _ => self.switch_filter(None, cx),
            }
        } else if id == AT_ORGANIZE {
            self.organize_filters(window, cx);
        } else if (AT_FIRST..AT_ORGANIZE).contains(&id) {
            let index = usize::try_from(id - AT_FIRST).ok();
            if let Some(index) = index {
                self.toggle_filter(index, cx);
            }
        } else if (SORT_RELEVANCE..=SORT_PATH).contains(&id) {
            self.pick_sort(id, cx);
        } else if (SORT_ASCENDING..=SORT_DESCENDING).contains(&id) {
            self.set_sort_direction(id == SORT_ASCENDING, cx);
        } else if (FOLDERS_TOP..=FOLDERS_BOTTOM).contains(&id) {
            self.set_folder_placement(id, cx);
        } else if (GROUP_MATCH..=GROUP_NONE).contains(&id) {
            self.set_group(id, cx);
        } else if id == APPS_FIRST {
            self.set_apps_first(!prefs(cx).apps_first, cx);
        } else if id == PRIORITY_CHINESE {
            self.set_priority_chinese(!prefs(cx).priority_chinese, cx);
        } else if (PRIORITY_EXT_FIRST..PRIORITY_EXT_LAST).contains(&id) {
            let index = (id - PRIORITY_EXT_FIRST) as usize;
            if let Some(extension) = priority_extension_pool(&prefs(cx)).get(index).cloned() {
                self.toggle_priority_extension(&extension, cx);
            }
        } else if id == PRIORITY_SETTINGS {
            open_search_settings(cx);
        } else if (HISTORY_FIRST..HISTORY_CLEAR).contains(&id) {
            let index = (id - HISTORY_FIRST) as usize;
            if let Some(text) = history_entries(cx).get(index).cloned() {
                record_history(&text, cx);
                self.seed_query(text, window, cx);
            }
        } else if id == HISTORY_CLEAR {
            clear_history(cx);
        } else if id == HISTORY_SETTINGS {
            open_search_settings(cx);
        } else {
            match id {
                FUNNEL_ALL => self.switch_filter(None, cx),
                FUNNEL_FIND => self.find_filter(window, cx),
                FUNNEL_ORGANIZE => self.organize_filters(window, cx),
                FUNNEL_ADD_TO => self.add_filter_from_search(window, cx),
                FUNNEL_BAR => set_filters_bar(true, cx),
                FUNNEL_SETTINGS => open_search_settings(cx),
                _ => {
                    let index = id
                        .checked_sub(FUNNEL_FIRST)
                        .and_then(|index| usize::try_from(index).ok());
                    self.switch_filter(index, cx);
                }
            }
        }
        cx.notify();
    }
}

/// The ids of the rows of the result menu.
const MENU_OPEN: u32 = 1;
const MENU_REVEAL: u32 = 2;
const MENU_COPY: u32 = 3;
const MENU_CUT: u32 = 4;
const MENU_TRASH: u32 = 5;
const MENU_RENAME: u32 = 6;
const MENU_COPY_PATH: u32 = 7;
const MENU_COPY_NAME: u32 = 8;

/// The rows of the menu the funnel opens: "所有" and then every filter, by
/// its place in the list.
const FUNNEL_ALL: u32 = 100;
const FUNNEL_FIRST: u32 = 101;
const FUNNEL_FIND: u32 = 300;
const FUNNEL_ORGANIZE: u32 = 301;
const FUNNEL_ADD_TO: u32 = 302;
const FUNNEL_BAR: u32 = 303;
const FUNNEL_SETTINGS: u32 = 304;

/// The rows of the menu a right click opens on a filter.
const FILTER_EDIT: u32 = 400;
const FILTER_COPY: u32 = 401;
const FILTER_DELETE: u32 = 402;
const FILTER_ADD_TO: u32 = 403;
const FILTER_FIND: u32 = 404;
const FILTER_ORGANIZE: u32 = 405;
const FILTER_ALL: u32 = 406;

/// The rows of the menu `@` opens: one per filter of the list, by its place in
/// it, and the organizer last.
const AT_FIRST: u32 = 700;
const AT_ORGANIZE: u32 = 20_000;

/// The rows of the sort menu: one per order, then the direction and the
/// folders' place.
const SORT_RELEVANCE: u32 = 21_000;
const SORT_NAME: u32 = 21_001;
const SORT_MODIFIED: u32 = 21_002;
const SORT_SIZE: u32 = 21_003;
const SORT_KIND: u32 = 21_004;
const SORT_PATH: u32 = 21_005;
const SORT_ASCENDING: u32 = 21_100;
const SORT_DESCENDING: u32 = 21_101;
const FOLDERS_TOP: u32 = 21_200;
const FOLDERS_MIXED: u32 = 21_201;
const FOLDERS_BOTTOM: u32 = 21_202;

/// The rows of the group menu, and the switch that puts programs first.
const GROUP_MATCH: u32 = 22_000;
const GROUP_KIND: u32 = 22_001;
const GROUP_MODIFIED: u32 = 22_002;
const GROUP_FOLDER: u32 = 22_003;
const GROUP_SIZE: u32 = 22_004;
const GROUP_NONE: u32 = 22_005;
const APPS_FIRST: u32 = 22_100;
const PRIORITY_CHINESE: u32 = 22_101;
const PRIORITY_SETTINGS: u32 = 22_102;
const PRIORITY_EXT_FIRST: u32 = 22_200;
const PRIORITY_EXT_LAST: u32 = 22_300;

/// The rows of the search-history menu beside the field.
const HISTORY_FIRST: u32 = 24_000;
const HISTORY_CLEAR: u32 = 24_500;
const HISTORY_SETTINGS: u32 = 24_501;

/// The rows of the menu a right click opens on a result. A program can only
/// be opened (and its shortcut located, when it is a classic one): it is no
/// file the Explorer could act on.
fn result_menu_rows(result: &SearchResult) -> Vec<crate::drawn_menu::MenuRow> {
    use crate::drawn_menu::MenuRow;
    if result.app.is_some() {
        let mut rows = vec![MenuRow::entry("打开", true, MENU_OPEN)];
        if !result.hit.path.is_empty() {
            rows.push(MenuRow::rule());
            rows.push(MenuRow::entry("复制路径", true, MENU_COPY_PATH));
        }
        return rows;
    }
    vec![
        MenuRow::entry("打开", true, MENU_OPEN),
        MenuRow::entry("在资源管理器中显示", true, MENU_REVEAL),
        MenuRow::rule(),
        MenuRow::entry("复制", true, MENU_COPY),
        MenuRow::entry("剪切", true, MENU_CUT),
        MenuRow::entry("删除", true, MENU_TRASH),
        MenuRow::entry("重命名", true, MENU_RENAME),
        MenuRow::rule(),
        MenuRow::entry("复制路径", true, MENU_COPY_PATH),
        MenuRow::entry("复制名字", true, MENU_COPY_NAME),
    ]
}

/// The rows of the menu the funnel opens: every filter to switch on, and what
/// else can be done with the list.
fn funnel_menu_rows(
    filters: &[nohrs_core::config::SearchFilter],
    bar_hidden: bool,
) -> Vec<crate::drawn_menu::MenuRow> {
    use crate::drawn_menu::MenuRow;
    let mut rows = vec![MenuRow::entry("所有", true, FUNNEL_ALL)];
    rows.extend(
        filters
            .iter()
            .take(usize::try_from(FUNNEL_FIND - FUNNEL_FIRST).unwrap_or(0))
            .enumerate()
            .filter_map(|(index, filter)| {
                // Beyond what an id can tell from the rows after the list,
                // a filter is not listed.
                Some(MenuRow::entry(
                    filter.name.clone(),
                    true,
                    FUNNEL_FIRST + u32::try_from(index).ok()?,
                ))
            }),
    );
    rows.push(MenuRow::rule());
    rows.push(MenuRow::entry("查找筛选器…", true, FUNNEL_FIND));
    rows.push(MenuRow::entry("整理筛选器…", true, FUNNEL_ORGANIZE));
    rows.push(MenuRow::entry("添加到筛选器…", true, FUNNEL_ADD_TO));
    if bar_hidden {
        rows.push(MenuRow::rule());
        rows.push(MenuRow::entry("显示筛选器栏", true, FUNNEL_BAR).with_shortcut("Ctrl+B"));
    }
    rows.push(MenuRow::rule());
    rows.push(MenuRow::entry("搜索设置…", true, FUNNEL_SETTINGS));
    rows
}

/// The rows of the menu a right click opens on a filter of the list.
fn filter_menu_rows() -> Vec<crate::drawn_menu::MenuRow> {
    use crate::drawn_menu::MenuRow;
    vec![
        MenuRow::entry("编辑…", true, FILTER_EDIT),
        MenuRow::entry("复制", true, FILTER_COPY),
        MenuRow::entry("删除", true, FILTER_DELETE),
        MenuRow::rule(),
        MenuRow::entry("添加到筛选器…", true, FILTER_ADD_TO),
        MenuRow::entry("查找筛选器…", true, FILTER_FIND),
        MenuRow::entry("整理筛选器…", true, FILTER_ORGANIZE),
        MenuRow::rule(),
        MenuRow::entry("所有", true, FILTER_ALL),
    ]
}

/// The rows of the menu `@` opens: every filter, the one already on marked,
/// and the organizer after them.
fn at_menu_rows(filters: &[SearchFilter], active: Option<&str>) -> Vec<crate::drawn_menu::MenuRow> {
    use crate::drawn_menu::MenuRow;
    let chosen: Vec<usize> = match active {
        Some(name) => search_filters::named_by(name, filters),
        // With no narrowing filter on, "所有" is the one selected.
        None => filters
            .iter()
            .enumerate()
            .filter(|(_, filter)| is_all_filter(filter))
            .map(|(index, _)| index)
            .collect(),
    };
    let mut rows: Vec<MenuRow> = filters
        .iter()
        .enumerate()
        .map(|(index, filter)| {
            let label = if chosen.contains(&index) {
                format!("✓ {}", filter.name)
            } else {
                filter.name.clone()
            };
            MenuRow::entry(
                label,
                true,
                AT_FIRST + u32::try_from(index).unwrap_or_default(),
            )
        })
        .collect();
    rows.push(MenuRow::rule());
    rows.push(MenuRow::entry("整理筛选器…", true, AT_ORGANIZE));
    rows
}

/// Whether `filter` is the "所有" filter: the built-in one that narrows
/// nothing and stands for the whole list. A filter the user gave a search of
/// its own is an ordinary filter, even if it keeps the name.
fn is_all_filter(filter: &SearchFilter) -> bool {
    filter.name.trim() == "所有" && filter.search.trim().is_empty()
}

/// The filter to open with: the one the last window left on, when it is still
/// in the list and narrows something; otherwise "所有" (no filter).
fn restored_filter(saved: Option<&str>, filters: &[SearchFilter]) -> Option<String> {
    let name = saved?;
    let filter = search_filters::named_by(name, filters)
        .first()
        .and_then(|index| filters.get(*index))?;
    (!is_all_filter(filter)).then(|| filter.name.clone())
}

/// Keeps the window's state when it is closed from its title bar; Esc and the
/// toggle's close save it before removing the window themselves, and the
/// filter and sort changes save it as they happen, so a quit while the window
/// is up leaves nothing unsaved either.
fn install_hooks(window: &mut Window, cx: &mut Context<SearchWindow>) {
    let weak = cx.weak_entity();
    window.on_window_should_close(cx, move |_, cx| {
        weak.update(cx, |view, cx| {
            view.keep_state(cx);
            let query = view.query.trim().to_string();
            record_history(&query, cx);
        })
        .ok();
        true
    });
}

impl SearchWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>, trash_ledger: Ledger) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            // The syntax is Everything's: `regex:` for an expression, a
            // typed `D:\...` for a folder's tree, `@` for a filter.
            state.set_placeholder(
                "搜索文件、文件夹和程序…（@ 选筛选器、regex: 正则，或输入 D:\\ 路径）",
                window,
                cx,
            );
        });
        let subscription = cx.subscribe(&input, |this, state, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let query = state.read(cx).text().to_string();
            this.start_search(query, cx);
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let kept = remembered(cx);
        let filters = search_filters::all(cx);
        let active = restored_filter(kept.filter.as_deref(), &filters);
        install_hooks(window, cx);
        Self {
            input,
            results: Vec::new(),
            selected: None,
            selection: HashSet::new(),
            selection_anchor: None,
            drag_candidate: None,
            query: String::new(),
            status: "输入名称即可搜索整个电脑".to_string(),
            generation: 0,
            _input_subscription: subscription,
            _search_task: None,
            scroll_handle: UniformListScrollHandle::new(),
            preview_visible: false,
            preview: None,
            preview_generation: 0,
            renaming: None,
            trash_ledger,
            // The order the list was left in last time, when a heading had
            // been picked.
            sort: kept.sort.map(|saved| (saved.key, saved.ascending)),
            folder_placement: FolderPlacement::Mixed,
            group: GroupBy::Match,
            hover_highlight: crate::moving_highlight::MovingHighlight::shared(true),
            widths: ColumnWidths {
                name: DEFAULT_NAME_WIDTH,
                size: DEFAULT_SIZE_WIDTH,
                modified: DEFAULT_MODIFIED_WIDTH,
            },
            resizing: None,
            menu: None,
            menu_index: None,
            filter_index: None,
            dialog: None,
            filter_sort: None,
            active,
        }
    }

    /// The text in the search field, for the tests that drive the window.
    #[cfg(test)]
    pub(crate) fn field_text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Puts `text` in the search field, as if typed, and searches for it.
    ///
    /// `Ctrl+Alt+F` uses it to start from the folder in use: the field then
    /// holds the folder's path and the caret sits at its end, ready for the
    /// name to add.
    pub(crate) fn seed_query(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.focus(window, cx);
        });
    }

    /// Searches for `query` as the field holds it, narrowed by the filters
    /// switched on under it.
    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.query = query.clone();
        self.results.clear();
        self.selected = None;
        self.selection.clear();
        self.selection_anchor = None;
        self.drag_candidate = None;
        self.preview = None;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let filters = search_filters::all(cx);
        // A filter renamed or deleted while it was on is no filter anymore, and
        // "所有" is the bare list rather than something to narrow with.
        let kept = self.active.clone();
        self.active = restored_filter(kept.as_deref(), &filters);
        if self.active != kept {
            self.keep_state(cx);
        }
        let applied = search_filters::applied(&query, self.active.as_deref(), &filters);
        self.filter_sort = applied
            .sort
            .map(|(sort, descending)| (SortKey::of(sort), !descending));
        // Nothing typed and no filter that narrows anything: there is nothing
        // to search for yet.
        if applied
            .alternatives
            .iter()
            .all(|(text, _)| text.trim().is_empty())
        {
            self.status = "输入名称即可搜索整个电脑（@ 添加筛选器）".to_string();
            cx.notify();
            return;
        }
        // A filter narrows to files and folders: programs are offered for a
        // plain search only.
        let programs = prefs(cx).show_apps && self.active.is_none();
        self.status = "正在读取电脑索引…".to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            // Read beside the search, which may wait for the index for seconds.
            let programs =
                programs.then(|| cx.spawn(async move |cx| search_filters::apps(cx).await));
            // On a cold start the index is read back from the cache (or walked
            // again) and there is nothing to search for a moment. The window
            // keeps asking until it is ready rather than failing the query.
            for _ in 0..PREPARE_TRIES {
                let prepared = match this.update(cx, |_, cx| everything::prepare(cx)) {
                    Ok(prepared) => prepared,
                    Err(_) => return,
                };
                if !prepared.ready() {
                    // The service's first build reports how many names it has
                    // read so far: show that instead of an idle waiting text.
                    let poll = cx
                        .background_spawn(async { everything::mft::index_status() })
                        .await;
                    if let everything::mft::IndexStatusPoll::Updated(Ok(status)) = poll
                        && (!status.ready || status.refreshing)
                        && status.entries > 0
                    {
                        this.update(cx, |this, cx| {
                            if this.generation == generation
                                && this.status.starts_with("正在读取电脑索引")
                            {
                                this.status =
                                    format!("正在读取电脑索引… 已读取 {} 个名称", status.entries);
                                cx.notify();
                            }
                        })
                        .ok();
                    }
                    cx.background_executor().timer(INDEX_POLL).await;
                    continue;
                }
                let alternatives = applied.alternatives.clone();
                let outcome = cx
                    .background_spawn(async move { search_everywhere(prepared, &alternatives) })
                    .await;
                match outcome {
                    Ok(hits) => {
                        // The files go up as soon as the index answers; the
                        // Start Menu joins when (and if) its reading finishes,
                        // so a slow Shell never holds back a search.
                        this.update(cx, |this, cx| {
                            if this.generation == generation {
                                this.apply_hits(hits, None, cx);
                            }
                        })
                        .ok();
                        if let Some(reading) = programs
                            && let Some(programs) = reading.await
                        {
                            this.update(cx, |this, cx| {
                                if this.generation == generation {
                                    this.show_programs(programs, cx);
                                }
                            })
                            .ok();
                        }
                        return;
                    }
                    Err(WholeComputerError::NotReady) => {
                        cx.background_executor().timer(INDEX_POLL).await;
                    }
                    Err(WholeComputerError::Failed(error)) => {
                        this.update(cx, |this, cx| {
                            if this.generation == generation {
                                this.selected = None;
                                this.status = error;
                                cx.notify();
                            }
                        })
                        .ok();
                        return;
                    }
                }
            }
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.status = "电脑索引还在建立，稍后再试".to_string();
                    cx.notify();
                }
            })
            .ok();
        });
        self._search_task = Some(task);
        // A search the user lets stand for a moment is kept in the history;
        // prefixes typed on the way to it are not, because the next keystroke
        // bumps the generation before the timer fires.
        let history_query = self.query.trim().to_string();
        if !history_query.is_empty() {
            let kept = self.generation;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HISTORY_DELAY).await;
                this.update(cx, |this, cx| {
                    if this.generation == kept {
                        record_history(&history_query, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Puts a finished whole-computer search on screen: in the rank the index
    /// gave, with the places gone to often first within each class of match.
    /// `programs` is the Start Menu list when it was already at hand; a search
    /// reads it beside the index, passes `None` here and merges it later with
    /// [`Self::show_programs`].
    fn apply_hits(
        &mut self,
        hits: Vec<WholeComputerHit>,
        programs: Option<Arc<Vec<StartMenuApp>>>,
        cx: &mut Context<Self>,
    ) {
        let truncated = hits.len() >= LIMIT;
        self.results = hits
            .iter()
            .enumerate()
            .map(|(arrived, hit)| SearchResult::file(arrived, hit))
            .collect();
        // The index's key is the smaller the better: an exact name before a
        // prefix, a prefix before a word inside, the person's own folders
        // before the system's, the recent before the old. Stable, so that
        // hits the index ranked alike stay in the order they came in — also
        // when several filters forked the search.
        self.results.sort_by_key(|result| result.score);
        self.rank_by_visits(cx);
        if let Some(programs) = programs {
            self.insert_programs(&programs, cx);
        }
        self.finish_results(truncated, true, cx);
    }

    /// Adds the programs the words named when the Start Menu reading finishes:
    /// the hits are already on screen, so only the program rows, the order and
    /// the status change. The selection stays on the result it was on.
    fn show_programs(&mut self, programs: Arc<Vec<StartMenuApp>>, cx: &mut Context<Self>) {
        let truncated = self
            .results
            .iter()
            .filter(|result| result.app.is_none())
            .count()
            >= LIMIT;
        if self.insert_programs(&programs, cx) {
            self.finish_results(truncated, false, cx);
        }
    }

    /// Puts the programs the typed words name into the result list: right
    /// after the best match, or before everything when programs go first.
    /// Returns whether a program matched and was put in.
    fn insert_programs(&mut self, programs: &[StartMenuApp], cx: &App) -> bool {
        let named = search_filters::matching_apps(programs, &everything::typed_words(&self.query));
        if named.is_empty() {
            return false;
        }
        // The row the selection was on, to find it again once the programs
        // have taken their places around it.
        let selected = self
            .selected
            .and_then(|index| self.results.get(index))
            .map(row_key);
        // One batch of programs per list, however many times the list changes.
        self.results.retain(|result| result.app.is_none());
        // With nothing to follow, the first place is the only place.
        let at = if prefs(cx).apps_first || self.results.is_empty() {
            0
        } else {
            1
        };
        self.results
            .splice(at..at, named.into_iter().map(SearchResult::program));
        if let Some(key) = selected {
            self.selected = self
                .results
                .iter()
                .position(|result| same_row(result, &key));
        }
        true
    }

    /// Order, status, selection and preview of the result list, once all its
    /// rows are in. `reset_selection` puts the selection on the first row, as
    /// a fresh answer does; a late program batch leaves it where the user had
    /// it.
    fn finish_results(&mut self, truncated: bool, reset_selection: bool, cx: &mut Context<Self>) {
        // Where each result stands now is the order to come back to when no
        // heading has picked another.
        for (position, result) in self.results.iter_mut().enumerate() {
            result.arrived = position;
        }
        self.sort_results(cx);
        self.status = if self.results.is_empty() {
            "没有匹配的结果".to_string()
        } else if truncated {
            format!("{} 个结果（已显示前 {} 个）", self.results.len(), LIMIT)
        } else {
            format!("{} 个结果", self.results.len())
        };
        // A result list is keyboard-driven: without a selection there is
        // nothing for Enter, Alt+Q or the accelerators to act on.
        if self.results.is_empty() {
            self.selected = None;
            self.selection.clear();
            self.selection_anchor = None;
        } else if reset_selection || self.selected.is_none() {
            self.selected = Some(0);
            self.selection.clear();
            if let Some(key) = self.key_of(0) {
                self.selection.insert(key.clone());
                self.selection_anchor = Some(key);
            }
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        } else {
            self.prune_selection();
        }
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Within each class of match, the places gone to often come first; the
    /// index's own order stands within both groups.
    fn rank_by_visits(&mut self, cx: &App) {
        if !prefs(cx).remember_visits {
            return;
        }
        let visits = visits(cx);
        let mut start = 0;
        while let Some(first) = self.results.get(start) {
            let class = first.score >> 8;
            let end = start
                + self.results[start..]
                    .iter()
                    .take_while(|result| result.score >> 8 == class)
                    .count();
            self.results[start..end].sort_by_key(|result| !visits.is_frequent(&result.hit.path));
            start = end;
        }
    }

    /// The order the list is in: the one a filter asks for while one is typed,
    /// else the one a heading or the sort menu picked; none is the index's own.
    fn ordering(&self) -> Option<(SortKey, bool)> {
        self.filter_sort.or(self.sort)
    }

    /// Orders the list: under the headings the group menu picked, or flat, and
    /// by the sort key inside them. Folders go where the folder menu says; the
    /// groups already tell folders from files, so that is a flat-list matter.
    fn sort_results(&mut self, cx: &App) {
        let rules = priority(cx);
        let selected = self
            .selected
            .and_then(|index| self.results.get(index))
            .map(row_key);
        let ordering = self.ordering();
        if self.group == GroupBy::None {
            let placement = self.folder_placement;
            let front = rules.active();
            self.results.sort_by(|left, right| {
                let priority = if front {
                    rules.of_result(right).cmp(&rules.of_result(left))
                } else {
                    std::cmp::Ordering::Equal
                };
                let folders = match placement {
                    FolderPlacement::Mixed => std::cmp::Ordering::Equal,
                    FolderPlacement::Top => right.hit.is_dir.cmp(&left.hit.is_dir),
                    FolderPlacement::Bottom => left.hit.is_dir.cmp(&right.hit.is_dir),
                };
                priority
                    .then_with(|| folders)
                    .then_with(|| ordered(ordering, left, right))
            });
        } else {
            let group = self.group;
            self.results.sort_by(|left, right| {
                group_of(group, left, &rules)
                    .cmp(&group_of(group, right, &rules))
                    .then_with(|| ordered(ordering, left, right))
            });
        }
        if let Some(key) = selected {
            self.selected = self
                .results
                .iter()
                .position(|result| same_row(result, &key));
        }
    }

    /// The lines the list is drawn with, in order: a heading over each group
    /// when the group menu asks for one, and one line per result.
    fn list_rows(&self, rules: &Priority) -> Vec<ListRow> {
        if self.group == GroupBy::None {
            return (0..self.results.len()).map(ListRow::Result).collect();
        }
        let mut rows = Vec::with_capacity(self.results.len() + 4);
        let mut last: Option<String> = None;
        for (index, result) in self.results.iter().enumerate() {
            let title = group_title(self.group, result, rules);
            if last.as_deref() != Some(title.as_str()) {
                rows.push(ListRow::Heading(title.clone()));
                last = Some(title);
            }
            rows.push(ListRow::Result(index));
        }
        rows
    }

    /// The line of the list the result at `index` is drawn on, which the
    /// groups push down.
    fn row_of_result(&self, index: usize, rules: &Priority) -> usize {
        if self.group == GroupBy::None {
            return index;
        }
        // The heading of the result's own group sits above it too.
        let mut headings = 0;
        let mut last: Option<String> = None;
        for result in self.results.iter().take(index + 1) {
            let title = group_title(self.group, result, rules);
            if last.as_deref() != Some(title.as_str()) {
                headings += 1;
                last = Some(title);
            }
        }
        index + headings
    }

    /// Sorts by `key`: up first, down on the next click, and a third one back
    /// to the order the index answers in. The choice is kept for the next
    /// opening, so a heading that only flipped would leave no way back.
    fn toggle_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        // A click on a heading is the user's own order; a filter's ends.
        self.filter_sort = None;
        self.sort = match self.sort {
            Some((current, ascending)) if current == key => ascending.then_some((key, false)),
            _ => Some((key, true)),
        };
        self.sort_results(cx);
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_preview(cx);
        self.keep_state(cx);
        cx.notify();
    }

    /// Keeps the sort and the filter as they stand now, for the next opening
    /// of the window. Written whenever either changes and when the window
    /// closes.
    fn keep_state(&self, cx: &mut App) {
        let mut data = remembered(cx);
        data.sort = self
            .sort
            .map(|(key, ascending)| SavedSort { key, ascending });
        data.filter = self.active.clone();
        let store = cx.global_mut::<RememberedStore>();
        store.data = data;
        let Some(path) = store.path.clone() else {
            return;
        };
        if let Err(error) = write_remembered(&path, &store.data) {
            tracing::warn!(%error, "the search window's state was not kept");
        }
    }

    /// Takes the order the sort menu picked: relevance is the index's own.
    fn pick_sort(&mut self, id: u32, cx: &mut Context<Self>) {
        // The menu is the user's own order; a filter's ends.
        self.filter_sort = None;
        self.sort = match id {
            SORT_RELEVANCE => None,
            SORT_NAME => Some((SortKey::Name, true)),
            SORT_MODIFIED => Some((SortKey::Modified, true)),
            SORT_SIZE => Some((SortKey::Size, true)),
            SORT_KIND => Some((SortKey::Kind, true)),
            _ => Some((SortKey::Path, true)),
        };
        self.after_sort(cx);
    }

    /// Turns the order the list is in around.
    fn set_sort_direction(&mut self, ascending: bool, cx: &mut Context<Self>) {
        let key = self.ordering().map_or(SortKey::Name, |(key, _)| key);
        self.filter_sort = None;
        self.sort = Some((key, ascending));
        self.after_sort(cx);
    }

    /// Puts the folders where the folder menu says, among the files.
    fn set_folder_placement(&mut self, id: u32, cx: &mut Context<Self>) {
        self.folder_placement = match id {
            FOLDERS_TOP => FolderPlacement::Top,
            FOLDERS_BOTTOM => FolderPlacement::Bottom,
            _ => FolderPlacement::Mixed,
        };
        self.after_sort(cx);
    }

    /// Groups the results under the headings the group menu picked.
    fn set_group(&mut self, id: u32, cx: &mut Context<Self>) {
        self.group = match id {
            GROUP_KIND => GroupBy::Kind,
            GROUP_MODIFIED => GroupBy::Modified,
            GROUP_FOLDER => GroupBy::Folder,
            GROUP_SIZE => GroupBy::Size,
            GROUP_NONE => GroupBy::None,
            _ => GroupBy::Match,
        };
        self.after_sort(cx);
    }

    /// Runs after a pick in the sort or group menu: the list is ordered again,
    /// from the top, and the sort is kept for the next opening.
    fn after_sort(&mut self, cx: &mut Context<Self>) {
        self.sort_results(cx);
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_preview(cx);
        self.keep_state(cx);
        cx.notify();
    }

    /// The switch of the group menu: programs first, and the setting saved so
    /// that the next search starts that way too.
    fn set_apps_first(&mut self, first: bool, cx: &mut Context<Self>) {
        if let Some(mut current) = cx.try_global::<Prefs>().cloned() {
            current.apps_first = first;
            cx.set_global(current);
            cx.refresh_windows();
        }
        write_search_setting("apps_first", first.to_string(), cx);
        self.rearrange_programs(first);
        self.after_sort(cx);
    }

    /// Puts names written in Han characters first, now and in the config.
    fn set_priority_chinese(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(mut current) = cx.try_global::<Prefs>().cloned() {
            current.priority_chinese = on;
            cx.set_global(current);
            cx.refresh_windows();
        }
        write_search_setting("priority_chinese", on.to_string(), cx);
        self.after_sort(cx);
    }

    /// Switches one suffix of the priority list on or off.
    fn toggle_priority_extension(&mut self, extension: &str, cx: &mut Context<Self>) {
        let mut next = prefs(cx).priority_extensions;
        if let Some(at) = next
            .iter()
            .position(|known| known.eq_ignore_ascii_case(extension))
        {
            next.remove(at);
        } else {
            next.push(extension.to_lowercase());
        }
        self.set_priority_extensions(next, cx);
    }

    /// Keeps `next` as the suffixes that go first, now and in the config.
    fn set_priority_extensions(&mut self, next: Vec<String>, cx: &mut Context<Self>) {
        if let Some(mut current) = cx.try_global::<Prefs>().cloned() {
            current.priority_extensions = next.clone();
            cx.set_global(current);
            cx.refresh_windows();
        }
        write_search_setting("priority_extensions", toml_strings(&next), cx);
        self.after_sort(cx);
    }

    /// Moves the programs already in the list to where the switch says they
    /// are, without asking the index again.
    fn rearrange_programs(&mut self, first: bool) {
        let mut programs = Vec::new();
        self.results.retain(|result| match &result.app {
            Some(app) => {
                programs.push(app.clone());
                false
            }
            None => true,
        });
        if !programs.is_empty() {
            let at = if first || self.results.is_empty() {
                0
            } else {
                1
            };
            let arranged = programs.into_iter().map(SearchResult::program);
            self.results.splice(at..at, arranged);
        }
        for (position, result) in self.results.iter_mut().enumerate() {
            result.arrived = position;
        }
    }

    /// The rows of the sort menu, with the order the list is in marked.
    fn sort_menu_rows(&self) -> Vec<crate::drawn_menu::MenuRow> {
        use crate::drawn_menu::MenuRow;
        let current = self.ordering();
        let is = |key: SortKey| current.is_some_and(|(chosen, _)| chosen == key);
        let ascending = current.is_none_or(|(_, ascending)| ascending);
        vec![
            MenuRow::heading("排序方式"),
            MenuRow::described_choice(
                "相关性",
                "跳转和最佳匹配在前，其余按匹配度",
                current.is_none(),
                SORT_RELEVANCE,
            ),
            MenuRow::described_choice("名称", "按文件名的字母顺序", is(SortKey::Name), SORT_NAME),
            MenuRow::described_choice(
                "修改日期",
                "按最后一次修改的时间",
                is(SortKey::Modified),
                SORT_MODIFIED,
            ),
            MenuRow::described_choice("大小", "按文件占用空间的大小", is(SortKey::Size), SORT_SIZE),
            MenuRow::described_choice(
                "类型",
                "按文件种类，如 PDF、图片",
                is(SortKey::Kind),
                SORT_KIND,
            ),
            MenuRow::described_choice(
                "路径",
                "同一位置的文件排在一起",
                is(SortKey::Path),
                SORT_PATH,
            ),
            MenuRow::rule(),
            MenuRow::submenu(
                "方向",
                vec![
                    MenuRow::choice("升序", ascending, SORT_ASCENDING),
                    MenuRow::choice("降序", !ascending, SORT_DESCENDING),
                ],
            )
            .with_shortcut(if ascending { "升序" } else { "降序" }),
            MenuRow::submenu(
                "文件夹",
                vec![
                    MenuRow::choice(
                        "置顶",
                        self.folder_placement == FolderPlacement::Top,
                        FOLDERS_TOP,
                    ),
                    MenuRow::choice(
                        "混排",
                        self.folder_placement == FolderPlacement::Mixed,
                        FOLDERS_MIXED,
                    ),
                    MenuRow::choice(
                        "置底",
                        self.folder_placement == FolderPlacement::Bottom,
                        FOLDERS_BOTTOM,
                    ),
                ],
            )
            .with_shortcut(self.folder_placement.label()),
        ]
    }

    /// The rows of the group menu, with the grouping in use marked.
    fn group_menu_rows(&self, cx: &App) -> Vec<crate::drawn_menu::MenuRow> {
        use crate::drawn_menu::MenuRow;
        let mut rows = vec![MenuRow::heading("分组依据")];
        rows.extend(GroupBy::ALL.into_iter().map(|group| {
            MenuRow::described_choice(
                group.label(),
                group.detail(),
                self.group == group,
                group_menu_id(group),
            )
        }));
        rows.push(MenuRow::rule());
        rows.push(MenuRow::submenu("排在最前", self.priority_menu_rows(cx)));
        rows
    }

    /// The rules that put results ahead of everything else: programs, names
    /// with Han characters, and the suffixes the configuration lists.
    fn priority_menu_rows(&self, cx: &App) -> Vec<crate::drawn_menu::MenuRow> {
        use crate::drawn_menu::MenuRow;
        let prefs = prefs(cx);
        let mut rows = vec![
            MenuRow::switch("应用", prefs.apps_first, APPS_FIRST),
            MenuRow::switch("中文名字", prefs.priority_chinese, PRIORITY_CHINESE),
            MenuRow::rule(),
            MenuRow::heading("后缀格式"),
        ];
        for (index, extension) in priority_extension_pool(&prefs).into_iter().enumerate() {
            let on = prefs
                .priority_extensions
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&extension));
            rows.push(MenuRow::switch(
                extension,
                on,
                PRIORITY_EXT_FIRST + index as u32,
            ));
        }
        rows.push(MenuRow::rule());
        rows.push(MenuRow::entry("自定义…", true, PRIORITY_SETTINGS));
        rows
    }

    /// The recent searches under the field's triangle: the latest first, with
    /// clearing and the settings link beneath them.
    fn history_menu_rows(&self, cx: &App) -> Vec<crate::drawn_menu::MenuRow> {
        use crate::drawn_menu::MenuRow;
        let mut rows = vec![MenuRow::heading("搜索历史")];
        let entries = if prefs(cx).history {
            history_entries(cx)
        } else {
            Vec::new()
        };
        if !prefs(cx).history {
            rows.push(MenuRow::entry("搜索历史已关闭", false, 0));
        } else if entries.is_empty() {
            rows.push(MenuRow::entry("暂无搜索记录", false, 0));
        } else {
            rows.extend(
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        MenuRow::entry(entry.clone(), true, HISTORY_FIRST + index as u32)
                    }),
            );
            rows.push(MenuRow::rule());
            rows.push(MenuRow::entry("清除搜索历史", true, HISTORY_CLEAR));
        }
        rows.push(MenuRow::rule());
        rows.push(MenuRow::entry("搜索设置…", true, HISTORY_SETTINGS));
        rows
    }

    fn begin_column_resize(&mut self, column: ResizeColumn, position: Pixels) {
        let start_width = match column {
            ResizeColumn::Name => self.widths.name,
            ResizeColumn::Size => self.widths.size,
            ResizeColumn::Modified => self.widths.modified,
        };
        self.resizing = Some(ColumnResize {
            column,
            start_x: position,
            start_width,
        });
    }

    /// Follows the pointer while a divider is held. Returns whether a divider
    /// was being dragged, so the caller knows to repaint.
    fn drag_column(&mut self, position: Pixels) -> bool {
        let Some(resize) = &self.resizing else {
            return false;
        };
        let column = resize.column;
        let start_x = resize.start_x;
        let start_width = resize.start_width;
        let delta = f32::from(position - start_x);
        match column {
            ResizeColumn::Name => {
                self.widths.name = (start_width + delta).clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
            }
            // The path column is flexible, so a divider on the left edge of a
            // fixed column widens that column as it is dragged left.
            ResizeColumn::Size => {
                self.widths.size = (start_width - delta).clamp(MIN_SIZE_WIDTH, MAX_SIZE_WIDTH);
            }
            ResizeColumn::Modified => {
                self.widths.modified =
                    (start_width - delta).clamp(MIN_MODIFIED_WIDTH, MAX_MODIFIED_WIDTH);
            }
        }
        true
    }

    fn end_column_resize(&mut self) -> bool {
        self.resizing.take().is_some()
    }

    /// The row key of the result at `index`, when there is one.
    fn key_of(&self, index: usize) -> Option<RowKey> {
        self.results.get(index).map(row_key)
    }

    /// Drops picked keys and the anchor whose rows are no longer listed, and
    /// keeps the lead row when the list changed under it.
    fn prune_selection(&mut self) {
        let live: HashSet<RowKey> = self.results.iter().map(row_key).collect();
        self.selection.retain(|key| live.contains(key));
        if self
            .selection_anchor
            .as_ref()
            .is_some_and(|anchor| !live.contains(anchor))
        {
            self.selection_anchor = None;
        }
        if self.selected.is_none() {
            self.selected = self
                .results
                .iter()
                .position(|result| self.selection.contains(&row_key(result)));
        } else if self
            .selected
            .is_some_and(|index| index >= self.results.len())
        {
            self.selected = None;
        }
    }

    /// Scrolls the list to the row of result `index`, only when off screen.
    fn scroll_result_into_view(&mut self, index: usize, cx: &App) {
        let row = self.row_of_result(index, &priority(cx));
        self.scroll_handle
            .scroll_to_item_with_offset(row, ScrollStrategy::Top, 0);
    }

    /// Moves the keyboard selection to `index`, scrolling it into view. A plain
    /// move leaves only that result picked and anchors the Shift range there.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        let index = index.min(self.results.len() - 1);
        self.selected = Some(index);
        self.selection.clear();
        if let Some(key) = self.key_of(index) {
            self.selection.insert(key.clone());
            self.selection_anchor = Some(key);
        }
        self.drag_candidate = None;
        self.scroll_result_into_view(index, cx);
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Toggles the result at `index` in the selection (Ctrl/Cmd-click), making
    /// it the lead row and the anchor the next Shift range grows from.
    fn toggle_selection(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.key_of(index) else {
            return;
        };
        if !self.selection.remove(&key) {
            self.selection.insert(key.clone());
        }
        self.selection_anchor = Some(key);
        self.selected = Some(index);
        self.drag_candidate = None;
        self.scroll_result_into_view(index, cx);
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Extends the selection from the anchor to `index` (Shift-click or
    /// Shift+arrow), leaving the anchor where it was.
    fn extend_selection(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        let index = index.min(self.results.len() - 1);
        let anchor = self
            .selection_anchor
            .as_ref()
            .and_then(|key| self.results.iter().position(|result| same_row(result, key)));
        let Some(anchor) = anchor else {
            self.select(index, cx);
            return;
        };
        let (low, high) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        let keys: Vec<RowKey> = self.results[low..=high].iter().map(row_key).collect();
        self.selection.clear();
        self.selection.extend(keys);
        self.selected = Some(index);
        self.drag_candidate = None;
        self.scroll_result_into_view(index, cx);
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Notes a left press on `index`: it becomes a drag out once the pointer
    /// moves past the threshold, carrying the whole selection when the pressed
    /// row is part of it and just that row otherwise.
    fn press_result(&mut self, index: usize, position: Point<Pixels>) {
        let Some(result) = self.results.get(index) else {
            return;
        };
        self.drag_candidate = Some(ResultDragCandidate {
            key: row_key(result),
            origin: position,
        });
    }

    /// Starts the drag out once a pressed result has moved past the threshold.
    fn drag_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(candidate) = &self.drag_candidate else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag_candidate = None;
            return;
        }
        let moved = event.position - candidate.origin;
        if f32::from(moved.x).abs() < DRAG_THRESHOLD && f32::from(moved.y).abs() < DRAG_THRESHOLD {
            return;
        }
        let Some(candidate) = self.drag_candidate.take() else {
            return;
        };
        if self.renaming.is_some() {
            return;
        }
        let paths = self.drag_paths(&candidate.key);
        if paths.is_empty() {
            return;
        }
        self.start_drag_out(paths, window, cx);
    }

    /// The paths a drag from the pressed row carries: every picked file or
    /// folder when the pressed row is in the selection, else just that row.
    /// Programs have no file on disk to hand to the Shell; stale index rows and
    /// empty paths are left out so the Shell can build its data object.
    fn drag_paths(&self, pressed: &RowKey) -> Vec<PathBuf> {
        let in_selection = self.selection.contains(pressed);
        let mut paths = Vec::new();
        for result in &self.results {
            if result.app.is_some() {
                continue;
            }
            let chosen = if in_selection {
                self.selection.contains(&row_key(result))
            } else {
                same_row(result, pressed)
            };
            if !chosen || result.hit.path.is_empty() {
                continue;
            }
            let path = PathBuf::from(&result.hit.path);
            if path.exists() {
                paths.push(path);
            }
        }
        paths
    }

    /// Hands `paths` to the Shell's OLE drag, the same drag the listing starts:
    /// any window that takes dropped files (Explorer, Premiere, a browser) can
    /// take them. Runs in a task because the drag keeps its own message loop
    /// until the drop.
    fn start_drag_out(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let outcome = crate::explorer::drag::drag_paths(hwnd, &paths);
            this.update(cx, |this, cx| {
                if let Err(error) = outcome {
                    this.status = format!("无法拖拽到其他程序：{error}");
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens the result the way a double-click does: a program of the Start
    /// Menu through the Shell, a folder in LumaFiles, a file with the program
    /// Windows associates with it.
    fn open_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(result) = self.results.get(index) else {
            return;
        };
        // The query that led to a result being opened is one to offer again.
        record_history(self.query.trim(), cx);
        if let Some(app) = &result.app {
            self.start_program(app.clone(), cx);
            return;
        }
        let path = PathBuf::from(&result.hit.path);
        // A place gone to is what has it come first the next time.
        remember_visit(&path, result.hit.is_dir, cx);
        if !result.hit.is_dir {
            cx.open_with_system(&path);
            return;
        }
        if !crate::explorer_link::request(path.clone()) {
            // No Explorer window to show it in (launcher-only run); the system
            // handler is the only thing left that can open a folder.
            self.status = "没有可用的 轻寻文件 窗口，改为在资源管理器中打开".to_string();
            cx.open_with_system(&path);
            cx.notify();
        }
    }

    /// Starts a program of the Start Menu off the window's thread: the Shell
    /// can take a moment to answer, and it answers on a thread of its own.
    fn start_program(&mut self, app: StartMenuApp, cx: &mut Context<Self>) {
        let name = app.name.clone();
        let task = cx.background_spawn(async move {
            on_shell_thread("search-window-launch", move || start_menu_app(&app))
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            this.update(cx, |this, cx| {
                this.status = match &outcome {
                    Ok(_) => format!("已启动 {name}"),
                    Err(error) => format!("无法启动 {name}：{error}"),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Switches the filter at `index` of the list on, or every filter off
    /// (`None`): it shows as a button beside the field, and the search runs
    /// again over the words the field holds.
    fn switch_filter(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        match index {
            Some(index) => self.add_filter(index, cx),
            None => {
                if self.active.is_some() {
                    self.active = None;
                    self.keep_state(cx);
                    self.search_again(cx);
                }
            }
        }
    }

    /// Switches the filter at `index` on, or off when it is the one on.
    fn toggle_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        let filters = search_filters::all(cx);
        let Some(filter) = filters.get(index) else {
            return;
        };
        let wanted = if is_all_filter(filter) || self.is_on(index, &filters) {
            None
        } else {
            Some(filter.name.clone())
        };
        if self.active != wanted {
            self.active = wanted;
            self.keep_state(cx);
            self.search_again(cx);
        }
    }

    /// Switches the filter at `index` on in place of the one that is on.
    fn add_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        let filters = search_filters::all(cx);
        let Some(filter) = filters.get(index) else {
            return;
        };
        let wanted = if is_all_filter(filter) {
            None
        } else {
            Some(filter.name.clone())
        };
        if self.active != wanted {
            self.active = wanted;
            self.keep_state(cx);
            self.search_again(cx);
        }
    }

    /// Whether the filter at `index` is the one shown as selected: the filter
    /// switched on, or "所有" when none narrows the search.
    fn is_on(&self, index: usize, filters: &[SearchFilter]) -> bool {
        match self.active.as_deref() {
            Some(name) => search_filters::named_by(name, filters).contains(&index),
            None => filters.get(index).is_some_and(is_all_filter),
        }
    }

    /// Takes the filter named `name` off, as the × on its button does.
    fn remove_filter(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.active.as_deref() == Some(name) {
            self.active = None;
            self.keep_state(cx);
            self.search_again(cx);
        }
    }

    /// Takes the last filter off, as Backspace in an empty field does.
    fn remove_last_filter(&mut self, cx: &mut Context<Self>) {
        if self.active.take().is_some() {
            self.keep_state(cx);
            self.search_again(cx);
        }
    }

    /// Searches again over the words the field holds.
    fn search_again(&mut self, cx: &mut Context<Self>) {
        let query = self.query.clone();
        self.start_search(query, cx);
    }

    /// Opens one filter for writing: the one at `index`, or a new one that
    /// starts from `prefill`.
    fn edit_filter(
        &mut self,
        index: Option<usize>,
        prefill: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filters = search_filters::all(cx);
        self.open_dialog(window, cx, |window, cx| {
            FilterDialog::editor(&filters, index, prefill, window, cx)
        });
    }

    fn find_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(window, cx, FilterDialog::picker);
    }

    fn organize_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(window, cx, FilterDialog::organizer);
    }

    /// "添加到筛选器…": a new filter whose search is what the field holds,
    /// without the filters already switched on under it.
    fn add_filter_from_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.query.trim().to_string();
        let prefill = (!search.is_empty()).then_some(search);
        self.edit_filter(None, prefill, window, cx);
    }

    /// Puts the search of the filter at `index` on the clipboard.
    fn copy_filter(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let filters = search_filters::all(cx);
        let Some(filter) = index.and_then(|index| filters.get(index)) else {
            return;
        };
        self.copy_text(filter.search.clone(), "筛选器的搜索条件", cx);
    }

    fn delete_filter(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let mut filters = search_filters::all(cx);
        if index.is_none_or(|index| index >= filters.len()) {
            return;
        }
        if let Some(index) = index {
            filters.remove(index);
        }
        search_filters::save(filters, cx);
        // A button for a filter that is no longer there goes with it.
        self.search_again(cx);
    }

    /// Opens a dialog about the filters over the window. When it closes, the
    /// window reads the list again.
    fn open_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        make: impl FnOnce(&mut Window, &mut Context<FilterDialog>) -> FilterDialog,
    ) {
        crate::drawn_menu::close(self, cx);
        let view = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            make(window, cx).when_done(Box::new(move |outcome, window, cx| {
                view.update(cx, |this, cx| this.dialog_closed(outcome, window, cx))
                    .ok();
            }))
        });
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn dialog_closed(
        &mut self,
        outcome: Option<Outcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialog = None;
        self.input.update(cx, |state, cx| state.focus(window, cx));
        match outcome {
            Some(Outcome::Picked(name)) => {
                let filters = search_filters::all(cx);
                self.switch_filter(
                    search_filters::named_by(&name, &filters).first().copied(),
                    cx,
                );
            }
            // A filter may have been added, rewritten or removed: the buttons
            // and the list behind them are read again.
            Some(Outcome::ListChanged) => self.search_again(cx),
            None => {}
        }
        cx.notify();
    }

    fn reveal_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(result) = self.results.get(index) else {
            return;
        };
        // A program is no file of its own unless it is a classic one.
        if result.app.is_some() && result.hit.path.is_empty() {
            return;
        }
        cx.reveal_path(Path::new(&result.hit.path));
    }

    /// Puts the result on the file clipboard, as the Explorer's own Copy and
    /// Cut do, so a Paste here or in Explorer.exe moves/copies it.
    fn copy_result(&mut self, index: usize, cut: bool, cx: &mut Context<Self>) {
        let Some(result) = self
            .results
            .get(index)
            .filter(|result| result.app.is_none())
        else {
            return;
        };
        let paths = vec![result.hit.path.clone()];
        let mode = if cut { ClipMode::Cut } else { ClipMode::Copy };
        match file_ops::write_paths_to_clipboard(mode, &paths, cx) {
            Ok(()) => {
                self.status = if cut {
                    "已剪切 1 项".to_string()
                } else {
                    "已复制 1 项".to_string()
                }
            }
            Err(error) => self.status = format!("无法写入剪贴板：{error}"),
        }
        cx.notify();
    }

    fn copy_text(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status = format!("已复制{label}");
        cx.notify();
    }

    fn copy_path(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(result) = self.results.get(index) else {
            return;
        };
        if result.hit.path.is_empty() {
            return;
        }
        self.copy_text(result.hit.path.clone(), "路径", cx);
    }

    fn copy_name(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(result) = self.results.get(index) else {
            return;
        };
        self.copy_text(result.name.clone(), "名字", cx);
    }

    /// Moves the result to the OS trash, through the same ledger the Explorer
    /// writes so the item can still be restored.
    fn trash_result(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(result) = self
            .results
            .get(index)
            .filter(|result| result.app.is_none())
        else {
            return;
        };
        let paths = vec![PathBuf::from(&result.hit.path)];
        let ledger = self.trash_ledger.clone();
        let task = cx.background_spawn(async move {
            let record = match ledger.to_record() {
                Ok(record) => record,
                Err(error) => return Err(format!("无法记录回收站来源：{error}")),
            };
            match ops::trash_paths(&paths, record).into_iter().next() {
                Some((path, error)) => Err(format!("{}：{error}", path.display())),
                None => Ok(()),
            }
        });
        cx.spawn(async move |this, cx| match task.await {
            Ok(()) => this
                .update(cx, |this, cx| {
                    this.status = "已移到回收站".to_string();
                    this.start_search(this.query.clone(), cx);
                })
                .ok(),
            Err(error) => this
                .update(cx, |this, cx| {
                    this.status = error;
                    cx.notify();
                })
                .ok(),
        })
        .detach();
    }

    /// Starts an inline rename of the result at `index`, over the list.
    fn begin_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self
            .results
            .get(index)
            .filter(|result| result.app.is_none())
        else {
            return;
        };
        let original_path = PathBuf::from(&result.hit.path);
        let name = result.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(name, window, cx);
            state.focus(window, cx);
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                // Clicking anywhere else abandons the rename rather than
                // committing a name the user did not confirm.
                InputEvent::Blur => this.cancel_rename(window, cx),
                _ => {}
            },
        );
        self.renaming = Some(RenameState {
            original_path,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.renaming.take() else {
            return;
        };
        let new_name = state.input.read(cx).value().trim().to_string();
        let original_path = state.original_path;
        let original_name = original_path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        self.input.update(cx, |state, cx| state.focus(window, cx));
        if new_name.is_empty() || new_name == original_name {
            cx.notify();
            return;
        }
        let undo_from = original_path.clone();
        let task = cx.background_spawn(async move {
            // A name already taken by another entry is numbered instead of
            // overwritten, the way the Explorer's own rename does it.
            let final_name = match original_path.parent() {
                Some(parent)
                    if ops::destination_in(parent, OsStr::new(&new_name)).is_ok_and(|target| {
                        ops::would_collide_with_another(&original_path, &target)
                    }) =>
                {
                    ops::unique_name(parent, &new_name)
                }
                _ => new_name.clone(),
            };
            let renamed = ops::rename_in_place(&original_path, &final_name);
            (final_name, renamed)
        });
        cx.spawn(async move |this, cx| {
            let (final_name, renamed) = task.await;
            this.update(cx, |this, cx| match renamed {
                Ok(renamed) => {
                    crate::explorer::undo::record(crate::explorer::undo::Op::Renamed {
                        from: undo_from.clone(),
                        to: renamed,
                    });
                    this.status = format!("已重命名为 {final_name}");
                    this.start_search(this.query.clone(), cx);
                }
                Err(error) => {
                    this.status = format!("重命名失败：{error}");
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reloads the preview pane for the current selection (or clears it when
    /// the pane is closed or nothing is selected).
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let generation = self.preview_generation;
        if !self.preview_visible {
            self.preview = None;
            return;
        }
        let Some(result) = self
            .selected
            .and_then(|index| self.results.get(index))
            .filter(|result| result.app.is_none())
        else {
            // Nothing selected, or a program: it has no file to preview.
            self.preview = None;
            return;
        };
        let path = PathBuf::from(&result.hit.path);
        self.preview = Some(Preview {
            path: path.clone(),
            kind: PreviewKind::Loading,
            size: result.hit.size,
            modified: result.hit.modified,
        });
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { load_preview(path) }).await;
            this.update(cx, |this, cx| {
                if this.preview_generation != generation {
                    return;
                }
                this.preview = Some(loaded);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_preview(&self) -> AnyElement {
        let Some(preview) = &self.preview else {
            return div()
                .w(px(PREVIEW_WIDTH))
                .flex_shrink_0()
                .h_full()
                .border_l_1()
                .border_color(rgb(theme::border()))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child("选择一行以预览")
                .into_any_element();
        };
        let name = preview.path.file_name().map_or_else(
            || preview.path.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let body: AnyElement = match &preview.kind {
            PreviewKind::Loading => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child("正在读取…")
                .into_any_element(),
            PreviewKind::Image => div()
                .flex_1()
                .min_h(px(0.0))
                .p(px(8.0))
                .child(
                    img(preview.path.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            PreviewKind::Text { text, truncated } => div()
                .id("search-preview-text")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .p(px(10.0))
                .text_size(px(12.0))
                .line_height(px(16.0))
                .font_family("Mono")
                .text_color(rgb(theme::fg_secondary()))
                .child(text.clone())
                .when(*truncated, |this| {
                    this.child(
                        div()
                            .pt(px(8.0))
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child("（已截断）"),
                    )
                })
                .into_any_element(),
            PreviewKind::Folder { children } => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(Icon::new(IconName::Folder).size_6())
                .child(div().text_sm().child(name.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(match children {
                            Some(count) if *count >= FOLDER_PREVIEW_LIMIT => {
                                format!("{FOLDER_PREVIEW_LIMIT}+ 个条目")
                            }
                            Some(count) => format!("{count} 个条目"),
                            None => "无法读取文件夹".to_string(),
                        }),
                )
                .into_any_element(),
            PreviewKind::Other { reason } => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .gap(px(8.0))
                .child(Icon::new(IconName::File).size_6())
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(reason.clone()),
                )
                .into_any_element(),
        };
        let metadata = if matches!(preview.kind, PreviewKind::Folder { .. }) {
            String::new()
        } else {
            format!(
                "{} · {}",
                format_bytes(preview.size),
                format_modified(preview.modified)
            )
        };
        div()
            .w(px(PREVIEW_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(theme::border()))
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(34.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(rgb(theme::border()))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_xs()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child("Alt+Q"),
                    ),
            )
            .child(body)
            .when(!metadata.is_empty(), |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_t_1()
                        .border_color(rgb(theme::border()))
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(metadata),
                )
            })
            .into_any_element()
    }

    /// The list of filters beside the results: one click switches a filter on
    /// and off, a right click says what else to do with it, and the × hides
    /// the list (the search field's funnel brings it back).
    fn render_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let filters = search_filters::all(cx);
        let view = cx.entity().downgrade();
        let mut list = div()
            .id("search-filters-list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py(px(4.0));
        for (index, filter) in filters.iter().enumerate() {
            list = list.child(filter_entry(
                index,
                filter.name.clone(),
                filter.color_hex().and_then(theme::parse_color),
                self.is_on(index, &filters),
                &view,
            ));
        }
        div()
            .w(px(FILTERS_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(theme::border()))
            .child(
                div()
                    .h(px(30.0))
                    .pl(px(ROW_INSET))
                    .pr(px(6.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("筛选器"),
                    )
                    .child(
                        div()
                            .id("search-filters-close")
                            .size(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(theme::bg_hover())))
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::drawn_menu::close(this, cx);
                                set_filters_bar(false, cx);
                            }))
                            .child(Icon::new(IconName::Close).size_3()),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    /// The filter switched on, as a coloured button beside the search field:
    /// the × on it takes it off.
    fn render_filter_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div()
            .flex()
            .flex_shrink()
            .min_w(px(0.0))
            .overflow_hidden()
            .items_center()
            .gap(px(6.0));
        let Some(name) = self.active.as_deref() else {
            return row.into_any_element();
        };
        let filters = search_filters::all(cx);
        if let Some(filter) = search_filters::named_by(name, &filters)
            .first()
            .and_then(|index| filters.get(*index))
        {
            row = row.child(filter_button(filter, cx));
        }
        row.into_any_element()
    }

    /// The row above the columns: the order the list is in and the way it is
    /// grouped, each opening its menu.
    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let sort_label = self.ordering().map_or_else(
            || "相关性".to_string(),
            |(key, ascending)| format!("{} {}", key.label(), if ascending { "↑" } else { "↓" }),
        );
        div()
            .h(px(36.0))
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(menu_pill(
                "search-sort-pill",
                "icons/arrow-up-down.svg",
                sort_label,
                true,
                cx,
                |this, position, cx| {
                    let rows = this.sort_menu_rows();
                    crate::drawn_menu::open_at(this, position, rows, cx);
                },
            ))
            .child(menu_pill(
                "search-group-pill",
                "icons/list-tree.svg",
                self.group.label().to_string(),
                self.group != GroupBy::None,
                cx,
                |this, position, cx| {
                    let rows = this.group_menu_rows(cx);
                    crate::drawn_menu::open_at(this, position, rows, cx);
                },
            ))
            .into_any_element()
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        // A filter dialog has the keyboard: its own handler takes Escape, the
        // arrows and a key being recorded, and its fields take the rest.
        if self.dialog.is_some() {
            return;
        }
        // The drawn menu takes the keyboard while it is open: Esc closes it and
        // nothing behind it runs.
        if crate::drawn_menu::is_open(self) {
            if key == "escape" {
                crate::drawn_menu::close(self, cx);
            }
            cx.stop_propagation();
            return;
        }
        // While renaming, the field owns typing, Enter and Escape; only Escape
        // is taken here so it can close the dialog.
        if self.renaming.is_some() {
            if key == "escape" {
                self.cancel_rename(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        // `@` lists the filters; the character itself never reaches the field.
        if is_at_press(&event.keystroke) {
            let filters = search_filters::all(cx);
            let rows = at_menu_rows(&filters, self.active.as_deref());
            crate::drawn_menu::open_at(self, point(px(24.0), px(58.0)), rows, cx);
            cx.stop_propagation();
            return;
        }
        // Backspace in an empty field takes the last filter off, as it takes
        // the last letter off when there is one.
        if key == "backspace" && self.query.is_empty() && self.active.is_some() {
            self.remove_last_filter(cx);
            cx.stop_propagation();
            return;
        }
        // A filter's own keys switch it on before the accelerators read them.
        let chord = Chord {
            ctrl: modifiers.control || modifiers.platform,
            alt: modifiers.alt,
            shift: modifiers.shift,
            key: key.clone(),
        };
        if let Some(index) = search_filters::filter_on_key(&chord, &search_filters::all(cx)) {
            self.toggle_filter(index, cx);
            cx.stop_propagation();
            return;
        }
        // Ctrl+B shows or hides this window's filter bar. The explorer's own
        // Ctrl+B (the sidebar) is read in the explorer window, so whichever
        // window has the focus handles its own chord and neither acts twice.
        if (modifiers.control || modifiers.platform)
            && !modifiers.alt
            && !modifiers.shift
            && key == "b"
        {
            set_filters_bar(!prefs(cx).filters_bar, cx);
            cx.stop_propagation();
            return;
        }
        // The toolbar's two menus are opened by their buttons, not by a chord:
        // `Alt+G` is QuickMain's global hotkey, and a chord taken here would
        // summon that menu as well.
        let handled =
            if modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift {
                if key == "q" {
                    self.preview_visible = !self.preview_visible;
                    self.refresh_preview(cx);
                    cx.notify();
                    true
                } else if let Some(index) = accelerator_index(&key) {
                    if index < self.results.len() {
                        self.select(index, cx);
                        self.open_result(index, cx);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                match key.as_str() {
                    "escape" => {
                        self.keep_state(cx);
                        let query = self.query.trim().to_string();
                        record_history(&query, cx);
                        window.remove_window();
                        true
                    }
                    "up" => {
                        if !self.results.is_empty() {
                            let next = self.selected.map_or(0, |index| index.saturating_sub(1));
                            if modifiers.shift {
                                self.extend_selection(next, cx);
                            } else {
                                self.select(next, cx);
                            }
                        }
                        true
                    }
                    "down" => {
                        if !self.results.is_empty() {
                            let next = match self.selected {
                                Some(index) => (index + 1).min(self.results.len() - 1),
                                None => 0,
                            };
                            if modifiers.shift {
                                self.extend_selection(next, cx);
                            } else {
                                self.select(next, cx);
                            }
                        }
                        true
                    }
                    "enter" => {
                        let index = self.selected.or(if self.results.is_empty() {
                            None
                        } else {
                            Some(0)
                        });
                        if let Some(index) = index {
                            self.open_result(index, cx);
                        }
                        true
                    }
                    _ => false,
                }
            };
        if handled {
            // The field must not also act on a key the list consumed: an arrow
            // would move the text caret as well as the selection.
            cx.stop_propagation();
        }
    }
}

impl SearchResult {
    /// The hit the index answered at `arrived`.
    fn at(arrived: usize, hit: IndexedSearchHit) -> Self {
        let path = Path::new(&hit.path);
        let name = path.file_name().map_or_else(
            || hit.path.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        let directory = path.parent().map_or_else(
            || hit.path.clone(),
            |parent| parent.to_string_lossy().into_owned(),
        );
        Self {
            hit,
            name,
            directory,
            app: None,
            score: 0,
            arrived,
        }
    }

    /// A hit the index answered with, and how it ranked it.
    fn file(arrived: usize, hit: &WholeComputerHit) -> Self {
        let mut result = Self::at(
            arrived,
            IndexedSearchHit {
                path: hit.path.clone(),
                is_dir: hit.is_dir,
                size: hit.size,
                modified: hit.modified,
            },
        );
        result.score = hit.score;
        result
    }

    /// A program of the Start Menu: named as the menu names it, with the
    /// shortcut that starts it for a path. No size and no date of its own.
    fn program(app: StartMenuApp) -> Self {
        let path = app
            .path
            .as_ref()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        let directory = app
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .map_or_else(
                || "开始菜单".to_string(),
                |parent| parent.to_string_lossy().into_owned(),
            );
        Self {
            name: app.name.clone(),
            directory,
            hit: IndexedSearchHit {
                path,
                is_dir: false,
                size: 0,
                modified: 0,
            },
            app: Some(app),
            score: 0,
            arrived: 0,
        }
    }
}

impl SortKey {
    /// The heading a filter's `sort` names.
    fn of(sort: nohrs_core::config::SearchSort) -> Self {
        use nohrs_core::config::SearchSort as Asked;
        match sort {
            Asked::Name => Self::Name,
            Asked::Path => Self::Path,
            Asked::Size => Self::Size,
            Asked::Modified => Self::Modified,
        }
    }
}

/// A line of the result list: a group's heading, or one result by its place in
/// the window's results.
enum ListRow {
    Heading(String),
    Result(usize),
}

/// Two results in the order `ordering` asks for; without one, the order the
/// index answered in.
fn ordered(
    ordering: Option<(SortKey, bool)>,
    left: &SearchResult,
    right: &SearchResult,
) -> std::cmp::Ordering {
    let Some((key, ascending)) = ordering else {
        return left.arrived.cmp(&right.arrived);
    };
    let order = match key {
        SortKey::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
        SortKey::Path => left
            .hit
            .path
            .to_lowercase()
            .cmp(&right.hit.path.to_lowercase()),
        SortKey::Size => left.hit.size.cmp(&right.hit.size),
        SortKey::Modified => left.hit.modified.cmp(&right.hit.modified),
        SortKey::Kind => {
            let (left_kind, _) = file_kind(left);
            let (right_kind, _) = file_kind(right);
            left_kind
                .cmp(&right_kind)
                .then_with(|| extension(&left.name).cmp(&extension(&right.name)))
        }
    };
    if ascending { order } else { order.reverse() }
}

/// The heading `result` goes under for `group`, and where that heading sits in
/// the list: the group's own order, then its name for the folders.
fn group_of(group: GroupBy, result: &SearchResult, rules: &Priority) -> (usize, String) {
    if group == GroupBy::None {
        return (0, String::new());
    }
    if rules.of_result(result) {
        return (0, "排在最前".to_string());
    }
    match group {
        GroupBy::None => (0, String::new()),
        GroupBy::Match => {
            let (rank, title) = match_group(result);
            (rank, title.to_string())
        }
        GroupBy::Kind => {
            let (rank, title) = file_kind(result);
            (rank + 1, title.to_string())
        }
        GroupBy::Modified => {
            let (rank, title) = modified_group(result);
            (rank + 1, title.to_string())
        }
        GroupBy::Folder => (1, result.directory.to_lowercase()),
        GroupBy::Size => {
            let (rank, title) = size_group(result);
            (rank + 1, title.to_string())
        }
    }
}

/// What a group's heading says: the folder itself for the folders, so the
/// heading keeps the spelling the path has.
fn group_title(group: GroupBy, result: &SearchResult, rules: &Priority) -> String {
    if group == GroupBy::None {
        return String::new();
    }
    if rules.of_result(result) {
        return "排在最前".to_string();
    }
    match group {
        GroupBy::Folder => result.directory.clone(),
        _ => group_of(group, result, rules).1,
    }
}

/// The row of the group menu that picks `group`.
fn group_menu_id(group: GroupBy) -> u32 {
    match group {
        GroupBy::Match => GROUP_MATCH,
        GroupBy::Kind => GROUP_KIND,
        GroupBy::Modified => GROUP_MODIFIED,
        GroupBy::Folder => GROUP_FOLDER,
        GroupBy::Size => GROUP_SIZE,
        GroupBy::None => GROUP_NONE,
    }
}

/// The classes of match a result can stand in, as the group menu names them.
/// A folder named exactly as typed is a place to go to; the best matches are
/// the files the words name from their start; the rest are what it is made of.
fn match_group(result: &SearchResult) -> (usize, &'static str) {
    let class = result.score >> 8;
    if result.app.is_some() {
        (3, "应用")
    } else if result.hit.is_dir {
        if class <= 1 {
            (1, "跳转")
        } else {
            (4, "文件夹")
        }
    } else if class <= 1 {
        (2, "最佳匹配")
    } else {
        (5, "文件")
    }
}

/// The kinds of file the search knows, in the order the groups list them.
fn file_kind(result: &SearchResult) -> (usize, &'static str) {
    use nohrs_core::config::kinds;
    if result.app.is_some() {
        return (6, "程序");
    }
    if result.hit.is_dir {
        return (0, "文件夹");
    }
    let extension = extension(&result.name);
    let has = |kinds: &[&str]| kinds.iter().any(|kind| *kind == extension);
    if has(kinds::DOCUMENTS) {
        (1, "文档")
    } else if has(kinds::IMAGES) {
        (2, "图片")
    } else if has(kinds::VIDEOS) {
        (3, "视频")
    } else if has(kinds::SOUNDS) {
        (4, "音频")
    } else if has(kinds::ARCHIVES) {
        (5, "压缩包")
    } else if has(kinds::PROGRAMS) {
        (6, "程序")
    } else {
        (7, "其他")
    }
}

/// The lower-cased extension of a name, without the dot.
fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_lowercase())
        .unwrap_or_default()
}

/// The classes of age a result can stand in, newest first.
fn modified_group(result: &SearchResult) -> (usize, &'static str) {
    let now = now_seconds();
    let modified = u64::from(result.hit.modified);
    let days = now.saturating_sub(modified) / 86_400;
    match days {
        0 => (0, "今天"),
        1 => (1, "昨天"),
        2..=7 => (2, "一周内"),
        8..=30 => (3, "一个月内"),
        _ => (4, "更早"),
    }
}

/// The classes of size a result can stand in, largest first. A folder and a
/// program have no size of their own.
fn size_group(result: &SearchResult) -> (usize, &'static str) {
    if result.app.is_some() || result.hit.is_dir {
        return (5, "无大小");
    }
    const KIB: u64 = 1 << 10;
    const MIB: u64 = KIB << 10;
    const GIB: u64 = MIB << 10;
    match result.hit.size {
        size if size >= GIB => (0, "巨大"),
        size if size >= 100 * MIB => (1, "大"),
        size if size >= 10 * MIB => (2, "中"),
        size if size >= MIB => (3, "小"),
        _ => (4, "极小"),
    }
}

/// Seconds since the Unix epoch, as a hit's date counts them.
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or_default()
}

/// Runs every alternative of one search (filters that share a macro fork into
/// one each) and merges what they answered.
fn search_everywhere(
    prepared: everything::WholeComputerSearch,
    alternatives: &[(String, everything::MatchFlags)],
) -> Result<Vec<WholeComputerHit>, WholeComputerError> {
    let mut merged = MergedHits::default();
    for (text, flags) in alternatives {
        merged.extend(prepared.clone().search_with(text, *flags, LIMIT)?);
    }
    Ok(merged.hits)
}

/// The hits of several searches as one list: a hit that two of them found
/// keeps its better rank and the place it came in first.
#[derive(Default)]
struct MergedHits {
    hits: Vec<WholeComputerHit>,
    /// Where in `hits` each path (lower-cased) came in.
    places: HashMap<String, usize>,
}

impl MergedHits {
    fn extend(&mut self, hits: impl IntoIterator<Item = WholeComputerHit>) {
        for hit in hits {
            let key = hit.path.to_lowercase();
            match self.places.get(&key).copied() {
                Some(found) => {
                    if let Some(kept) = self.hits.get_mut(found) {
                        kept.score = kept.score.max(hit.score);
                    }
                }
                None => {
                    self.places.insert(key, self.hits.len());
                    self.hits.push(hit);
                }
            }
        }
    }
}

impl Render for SearchWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The row under the pointer is highlighted the way the explorer's list
        // highlights its own: the highlight travels when the setting says so.
        self.hover_highlight
            .borrow_mut()
            .configure(prefs(cx).animations, 180.0);
        let rules = priority(cx);
        let rows = self.list_rows(&rules);
        let hover = self.hover_highlight.clone();
        let results = self.results.clone();
        let selection = self.selection.clone();
        let view = cx.entity().downgrade();
        let status = self.status.clone();
        let query = self.query.clone();
        let preview_visible = self.preview_visible;
        let preview = if preview_visible {
            Some(self.render_preview())
        } else {
            None
        };
        let rename = self.renaming.as_ref().map(|state| state.input.clone());

        let widths = self.widths;
        let sort = self.ordering();
        let filters_bar = prefs(cx).filters_bar;
        let toolbar = self.toolbar(cx);

        let header = div()
            .h(px(30.0))
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .text_color(rgb(theme::muted()))
            .child(div().w(px(KEY_WIDTH)).child("键"))
            .child(div().w(px(ICON_WIDTH)))
            .child(column_header(
                "名称",
                SortKey::Name,
                Some(widths.name),
                false,
                active_sort(sort, SortKey::Name),
                cx,
            ))
            .child(column_divider(ResizeColumn::Name, cx))
            .child(column_header(
                "路径",
                SortKey::Path,
                None,
                true,
                active_sort(sort, SortKey::Path),
                cx,
            ))
            .child(column_divider(ResizeColumn::Size, cx))
            .child(column_header(
                "大小",
                SortKey::Size,
                Some(widths.size),
                false,
                active_sort(sort, SortKey::Size),
                cx,
            ))
            .child(column_divider(ResizeColumn::Modified, cx))
            .child(column_header(
                "修改时间",
                SortKey::Modified,
                Some(widths.modified),
                false,
                active_sort(sort, SortKey::Modified),
                cx,
            ));

        let mut body = div().flex_1().min_h(px(0.0)).flex();
        if filters_bar {
            body = body.child(self.render_filters(cx));
        }
        body = body.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(toolbar)
                .child(header)
                .child(
                    uniform_list(
                        "indexed-search-results",
                        rows.len(),
                        move |range: Range<usize>, _window, cx: &mut App| {
                            range
                                .filter_map(|index| {
                                    match rows.get(index)? {
                                        ListRow::Heading(title) => Some(group_heading(title)),
                                        ListRow::Result(result_index) => {
                                            let result_index = *result_index;
                                            let result = results.get(result_index)?;
                                            let accelerator =
                                                accelerator(result_index).map(accelerator_label);
                                            // Painted as the explorer's listing paints an entry: the
                                            // user's rules first, the program's palette after them.
                                            let kind =
                                                if result.hit.is_dir { "dir" } else { "file" };
                                            let color = TypeStyle::name_color(
                                                &result.name,
                                                kind,
                                                TypeColorRules::color_for(&result.name, cx),
                                            );
                                            Some(
                                                render_row(
                                                    result,
                                                    result_index,
                                                    selection.contains(&row_key(result)),
                                                    accelerator,
                                                    widths,
                                                    &view,
                                                    color,
                                                    &hover,
                                                )
                                                .into_any_element(),
                                            )
                                        }
                                    }
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .flex_1()
                    .pb(px(12.0))
                    .track_scroll(self.scroll_handle.clone()),
                ),
        );
        if let Some(preview) = preview {
            body = body.child(preview);
        }

        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::bg()))
            .text_color(rgb(theme::fg()))
            .capture_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag_candidate = None;
                    if this.end_column_resize() {
                        cx.notify();
                    }
                    return;
                }
                if this.drag_column(event.position.x) {
                    cx.notify();
                    return;
                }
                this.drag_moved(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.drag_candidate = None;
                    if this.end_column_resize() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.drag_candidate = None;
                    if this.end_column_resize() {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(14.0))
                    .border_b_1()
                    .border_color(rgb(theme::border()))
                    .child(
                        div()
                            .h(px(38.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(rgb(theme::footer_bg()))
                            .border_1()
                            .border_color(rgb(theme::border()))
                            .child(Icon::new(IconName::Search).size_4())
                            .child(self.render_filter_buttons(cx))
                            .child(
                                div().flex_1().child(
                                    Input::new(&self.input).appearance(false).cleanable(true),
                                ),
                            )
                            // The recent searches, under a small triangle.
                            .child(
                                div()
                                    .id("search-history")
                                    .size(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                                    .on_click(cx.listener(
                                        |this, event: &gpui::ClickEvent, _window, cx| {
                                            let rows = this.history_menu_rows(cx);
                                            crate::drawn_menu::open_at(
                                                this,
                                                event.position(),
                                                rows,
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(
                                        Icon::new(Icon::empty())
                                            .path("icons/chevron-down.svg")
                                            .size_3(),
                                    ),
                            )
                            // Every filter, and what else can be done with them.
                            .child(
                                div()
                                    .id("search-funnel")
                                    .size(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                                    .on_click(cx.listener(
                                        |this, event: &gpui::ClickEvent, _window, cx| {
                                            let filters = search_filters::all(cx);
                                            crate::drawn_menu::open_at(
                                                this,
                                                event.position(),
                                                funnel_menu_rows(&filters, !prefs(cx).filters_bar),
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(
                                        Icon::new(Icon::empty()).path("icons/funnel.svg").size_4(),
                                    ),
                            )
                            // The way to the main window's Settings › Search.
                            .child(
                                div()
                                    .id("search-settings")
                                    .size(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                                    .on_click(cx.listener(
                                        |_this, _event: &gpui::ClickEvent, _window, cx| {
                                            open_search_settings(cx);
                                        },
                                    ))
                                    .child(
                                        Icon::new(Icon::empty())
                                            .path("icons/settings.svg")
                                            .size_4(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(32.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .gap(px(20.0))
                    .text_xs()
                    .text_color(rgb(theme::fg_secondary()))
                    .child(if query.is_empty() {
                        "索引搜索".to_string()
                    } else {
                        query
                    })
                    .child(div().flex_1())
                    .child("Alt+键 打开 · Alt+Q 预览 · Ctrl/Shift 多选 · 拖拽打开 · Ctrl+B 筛选栏")
                    .child(div().text_color(rgb(theme::muted())).child(status)),
            )
            .child(body);

        // The menu goes over the list but under any dialog.
        if let Some(menu) = crate::drawn_menu::render(self, window, cx) {
            root = root.child(menu);
        }
        if let Some(rename_input) = rename {
            root = root.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0x00000066))
                    .child(
                        div()
                            .w(px(440.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .p(px(16.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgb(theme::border()))
                            .bg(rgb(theme::bg()))
                            .child(div().text_sm().child("重命名"))
                            .child(
                                div()
                                    .h(px(38.0))
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .rounded(px(7.0))
                                    .bg(rgb(theme::footer_bg()))
                                    .border_1()
                                    .border_color(rgb(theme::border()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .child(Input::new(&rename_input).appearance(false)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child("Enter 确认 · Esc 取消"),
                            ),
                    ),
            );
        }
        // A filter dialog goes over everything else.
        if let Some(dialog) = self.dialog.clone() {
            root = root.child(dialog);
        }

        root
    }
}

/// One filter of the list beside the results: a dot in its colour, then its
/// name in the same text colour as every other row.
fn filter_entry(
    index: usize,
    name: String,
    color: Option<u32>,
    switched_on: bool,
    view: &WeakEntity<SearchWindow>,
) -> impl IntoElement + use<> {
    let dot = theme::type_color(color.unwrap_or_else(theme::accent));
    div()
        .id(("search-filter", index))
        .h(px(30.0))
        .flex_shrink_0()
        .mx(px(6.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(theme::fg()))
        .when(switched_on, |this| this.bg(rgb(theme::accent_subtle())))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .on_click({
            let view = view.clone();
            move |_, _window, cx| {
                view.update(cx, |this, cx| this.toggle_filter(index, cx))
                    .ok();
            }
        })
        .on_mouse_down(MouseButton::Right, {
            let view = view.clone();
            move |event: &MouseDownEvent, _window, cx| {
                view.update(cx, |this, cx| {
                    this.filter_index = Some(index);
                    crate::drawn_menu::open_at(this, event.position, filter_menu_rows(), cx);
                })
                .ok();
            }
        })
        .child(
            div()
                .size(px(8.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .bg(rgb(dot)),
        )
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
}

/// The filter switched on: its name in its own colour, and the × that takes
/// it off once the pointer is over it.
fn filter_button(
    filter: &SearchFilter,
    cx: &mut Context<SearchWindow>,
) -> impl IntoElement + use<> {
    let base = filter
        .color_hex()
        .and_then(theme::parse_color)
        .unwrap_or_else(theme::accent);
    let group = SharedString::from("search-filter-button");
    let name = filter.name.clone();
    div()
        .id("search-filter-button")
        .group(group.clone())
        .h(px(24.0))
        .pl(px(9.0))
        .pr(px(4.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .rounded(px(5.0))
        .text_sm()
        .bg(rgb(theme::type_badge_bg(base)))
        .text_color(rgb(theme::type_color(base)))
        .child(
            div()
                .max_w(px(160.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name.clone()),
        )
        .child(
            div()
                .id("search-filter-remove")
                .size(px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .opacity(0.0)
                .group_hover(group, |style| style.opacity(1.0))
                .on_click(cx.listener(move |this, _, _, cx| this.remove_filter(&name, cx)))
                .child(Icon::new(IconName::Close).size_3()),
        )
}

/// Whether a key press is the `@` that lists the filters: the character typed
/// rather than the key it sits on, since `@` takes a modifier on many layouts.
fn is_at_press(keystroke: &gpui::Keystroke) -> bool {
    keystroke.key_char.as_deref() == Some("@") || keystroke.key == "@"
}

/// The direction a heading is sorted in, when it is the active one.
fn active_sort(sort: Option<(SortKey, bool)>, key: SortKey) -> Option<bool> {
    match sort {
        Some((active, ascending)) if active == key => Some(ascending),
        _ => None,
    }
}

/// A pill above the columns: an icon, a word, and the menu it opens.
fn menu_pill(
    id: &'static str,
    icon: &'static str,
    label: String,
    active: bool,
    cx: &mut Context<SearchWindow>,
    open: impl Fn(&mut SearchWindow, gpui::Point<Pixels>, &mut Context<SearchWindow>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(26.0))
        .px(px(9.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(if active {
            theme::fg()
        } else {
            theme::fg_secondary()
        }))
        .bg(rgb(theme::footer_bg()))
        .border_1()
        .border_color(rgb(if active {
            theme::border_hover()
        } else {
            theme::border()
        }))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                open(this, event.position(), cx);
            }),
        )
        .child(Icon::empty().path(icon).size_3())
        .child(label)
}

/// A group's heading, drawn on the line a result would take.
fn group_heading(title: &str) -> AnyElement {
    div()
        .h(px(42.0))
        .w_full()
        .flex()
        .items_center()
        .px(px(ROW_INSET))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme::muted()))
        .child(title.to_string())
        .into_any_element()
}

/// A heading: clicking it sorts the list by its column, clicking it again
/// flips the direction, and a third click goes back to the index's own order.
fn column_header(
    label: &'static str,
    key: SortKey,
    width: Option<f32>,
    flexible: bool,
    sorted: Option<bool>,
    cx: &mut Context<SearchWindow>,
) -> impl IntoElement {
    let mut cell = div()
        .id(("search-heading", key as usize))
        .h_full()
        .flex()
        .items_center()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_sort(key, cx)));
    if let Some(width) = width {
        cell = cell.w(px(width)).flex_shrink_0();
    }
    if flexible {
        cell = cell.flex_1().min_w(px(0.0));
    }
    cell.child(
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if sorted.is_some() {
                        rgb(theme::fg())
                    } else {
                        rgb(theme::muted())
                    })
                    .child(label),
            )
            .when_some(sorted, |this, ascending| {
                this.child(
                    Icon::new(if ascending {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size_3()
                    .text_color(rgb(theme::accent())),
                )
            }),
    )
}

/// The space between two columns. Dragging it changes a column's width: the
/// name grows to the right, and the fixed columns on the right grow as their
/// divider is pulled left, the path column taking up the difference.
fn column_divider(column: ResizeColumn, cx: &mut Context<SearchWindow>) -> Div {
    div()
        .w(px(DIVIDER_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor_col_resize()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.begin_column_resize(column, event.position.x);
                cx.stop_propagation();
            }),
        )
        .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(theme::border())))
}

/// One result, as the explorer's listing paints an entry: `type_color` is the
/// colour its type gives the row, `None` for a folder.
#[allow(clippy::too_many_arguments)]
fn render_row(
    result: &SearchResult,
    index: usize,
    selected: bool,
    accelerator: Option<String>,
    widths: ColumnWidths,
    view: &WeakEntity<SearchWindow>,
    type_color: Option<u32>,
    hover: &crate::moving_highlight::Highlight,
) -> impl IntoElement + use<> {
    let path = result.directory.clone();
    let name = result.name.clone();
    let program = result.app.is_some();
    // A program has no size and no date: the shortcut it is started by has.
    let size = if program || result.hit.is_dir {
        "—".to_string()
    } else {
        format_bytes(result.hit.size)
    };
    let modified = if program {
        "—".to_string()
    } else {
        format_modified(result.hit.modified)
    };
    // A selected row's name is the plain text colour there, so that the
    // selection shows over the type's colour.
    let name_color = if selected {
        theme::fg()
    } else {
        type_color.unwrap_or_else(theme::fg)
    };
    let rest_color = type_color.unwrap_or_else(theme::fg_secondary);
    let menu_rows = result_menu_rows(result);
    let hover_key = SharedString::from(if result.hit.path.is_empty() {
        result.name.clone()
    } else {
        result.hit.path.clone()
    });
    let highlight = hover.clone();
    let row_key: SharedString = hover_key.clone();
    div()
        .id(("indexed-search-row", index))
        .relative()
        .h(px(42.0))
        .w_full()
        .flex()
        .items_center()
        .px(px(ROW_INSET))
        .rounded(px(6.0))
        .cursor_pointer()
        .when(selected, |this| this.bg(rgb(theme::bg_hover())))
        .on_hover(move |hovered: &bool, window, _cx| {
            crate::moving_highlight::set_hover(&highlight, &row_key, *hovered);
            window.refresh();
        })
        .child(crate::moving_highlight::surface(
            hover,
            hover_key,
            (
                if selected {
                    theme::accent_subtle()
                } else {
                    theme::bg_hover()
                },
                None,
            ),
        ))
        .on_mouse_down(MouseButton::Left, {
            let view = view.clone();
            move |event: &MouseDownEvent, _window, cx| {
                let _ = view.update(cx, |this, _cx| {
                    this.press_result(index, event.position);
                });
            }
        })
        .on_click({
            let view = view.clone();
            move |event: &gpui::ClickEvent, _window, cx| {
                let gpui::ClickEvent::Mouse(mouse) = event else {
                    return;
                };
                if mouse.up.button != MouseButton::Left {
                    return;
                }
                let _ = view.update(cx, |this, cx| {
                    let modifiers = mouse.up.modifiers;
                    if modifiers.shift {
                        this.extend_selection(index, cx);
                    } else if modifiers.platform || modifiers.control {
                        this.toggle_selection(index, cx);
                    } else {
                        this.select(index, cx);
                    }
                    if mouse.up.click_count >= 2 {
                        this.open_result(index, cx);
                    }
                });
            }
        })
        .child(
            div()
                .w(px(KEY_WIDTH))
                .flex_shrink_0()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(accelerator.unwrap_or_default()),
        )
        .child(
            div()
                .w(px(ICON_WIDTH))
                .flex_shrink_0()
                .flex()
                .items_center()
                .child(if program {
                    Icon::new(Icon::empty())
                        .path("icons/app-window.svg")
                        .size_4()
                } else {
                    Icon::new(if result.hit.is_dir {
                        IconName::Folder
                    } else {
                        IconName::File
                    })
                    .size_4()
                }),
        )
        .child(
            div()
                .w(px(widths.name))
                .flex_shrink_0()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(rgb(name_color))
                .child(name),
        )
        .child(div().w(px(DIVIDER_WIDTH)).flex_shrink_0())
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(rgb(rest_color))
                .child(path),
        )
        .child(div().w(px(DIVIDER_WIDTH)).flex_shrink_0())
        .child(
            div()
                .w(px(widths.size))
                .flex_shrink_0()
                .text_xs()
                .text_color(rgb(rest_color))
                .child(size),
        )
        .child(div().w(px(DIVIDER_WIDTH)).flex_shrink_0())
        .child(
            div()
                .w(px(widths.modified))
                .flex_shrink_0()
                .text_xs()
                .text_color(rgb(rest_color))
                .child(modified),
        )
        .on_mouse_down(MouseButton::Right, {
            // Right-clicking a row is also selecting it, so the menu items and
            // the preview always describe the row the menu was opened on.
            let view = view.clone();
            move |event: &MouseDownEvent, _window, cx| {
                view.update(cx, |this, cx| {
                    this.menu_index = Some(index);
                    this.select(index, cx);
                    crate::drawn_menu::open_at(this, event.position, menu_rows.clone(), cx);
                })
                .ok();
            }
        })
}

/// Reads what the preview pane shows. Runs on the background executor: the
/// window is open and searchable while a large file is being read.
fn load_preview(path: PathBuf) -> Preview {
    let metadata = std::fs::metadata(&path);
    let (size, modified) = match &metadata {
        Ok(metadata) => (
            metadata.len(),
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |elapsed| {
                    u32::try_from(elapsed.as_secs()).unwrap_or(u32::MAX)
                }),
        ),
        Err(_) => (0, 0),
    };
    let kind = match &metadata {
        Ok(metadata) if metadata.is_dir() => PreviewKind::Folder {
            children: folder_children(&path),
        },
        Ok(metadata) if metadata.is_file() && is_image(&path) => {
            if metadata.len() > MAX_PREVIEW_IMAGE_BYTES {
                PreviewKind::Other {
                    reason: "图片过大，未预览".to_string(),
                }
            } else {
                PreviewKind::Image
            }
        }
        Ok(_) if path.is_file() => read_text_preview(&path),
        Ok(_) => PreviewKind::Other {
            reason: "无法预览".to_string(),
        },
        Err(error) => PreviewKind::Other {
            reason: format!("无法读取：{error}"),
        },
    };
    Preview {
        path,
        kind,
        size,
        modified,
    }
}

fn folder_children(path: &Path) -> Option<usize> {
    let entries = std::fs::read_dir(path).ok()?;
    let mut count = 0;
    for _ in entries.flatten() {
        count += 1;
        if count >= FOLDER_PREVIEW_LIMIT {
            break;
        }
    }
    Some(count)
}

fn is_image(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
    )
}

fn read_text_preview(path: &Path) -> PreviewKind {
    use std::io::Read as _;

    let Ok(file) = std::fs::File::open(path) else {
        return PreviewKind::Other {
            reason: "无法打开文件".to_string(),
        };
    };
    let mut buffer = Vec::new();
    if let Err(error) = file.take(TEXT_PREVIEW_BYTES).read_to_end(&mut buffer) {
        return PreviewKind::Other {
            reason: format!("读取失败：{error}"),
        };
    }
    if buffer.contains(&0) {
        return PreviewKind::Other {
            reason: "二进制文件，无法预览".to_string(),
        };
    }
    if buffer.is_empty() {
        return PreviewKind::Text {
            text: "（空文件）".to_string(),
            truncated: false,
        };
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut truncated = buffer.len() as u64 >= TEXT_PREVIEW_BYTES;
    let mut shown = String::new();
    for line in text.lines().take(TEXT_PREVIEW_LINES) {
        shown.push_str(line);
        shown.push('\n');
    }
    if text.lines().count() > TEXT_PREVIEW_LINES {
        truncated = true;
    }
    if shown.is_empty() {
        shown.push_str(&text);
    }
    PreviewKind::Text {
        text: shown,
        truncated,
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_modified(seconds: u32) -> String {
    // Same clock as the explorer's 修改时间 column: the index stores seconds
    // since the Unix epoch, which is UTC.
    nohrs_ui::components::file_list::format_date(&u64::from(seconds))
}

/// What the search window keeps from one opening to the next: the state
/// directory's `search-window.json`, beside the batch rename's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    /// The heading the list was ordered by, and whether it was ascending;
    /// `None` is the order the index answers in.
    sort: Option<SavedSort>,
    /// The filter switched on before the window closed, by name; `None` is
    /// "所有" (the bare list). Kept by name, so a filter renamed or deleted
    /// meanwhile opens on "所有" instead of one that is not there.
    filter: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SavedSort {
    key: SortKey,
    ascending: bool,
}

/// The kept state, read once a run and written whenever its sort or filter
/// changes and when the window closes.
struct RememberedStore {
    data: Remembered,
    /// `None` keeps nothing: the tests neither read nor write the file.
    path: Option<PathBuf>,
}

impl gpui::Global for RememberedStore {}

/// The kept state of the search window, reading the file the first time.
fn remembered(cx: &mut App) -> Remembered {
    if !cx.has_global::<RememberedStore>() {
        let path = nohrs_core::config::paths::state_dir().join("search-window.json");
        cx.set_global(store_at(&path));
    }
    cx.global::<RememberedStore>().data.clone()
}

/// The store over the file at `path`, holding what it says now.
fn store_at(path: &Path) -> RememberedStore {
    RememberedStore {
        data: read_remembered(path),
        path: Some(path.to_path_buf()),
    }
}

// Read when the window opens and written when a heading is clicked: a small
// file, too rare a change to hand to a task.
fn read_remembered(path: &Path) -> Remembered {
    read_kept(path, "the search window's kept state")
}

/// One of the window's state files as it is; its default when there is none
/// yet or it says nothing usable, so that the window still opens.
#[allow(clippy::disallowed_methods)]
fn read_kept<T: serde::de::DeserializeOwned + Default>(path: &Path, what: &str) -> T {
    let result = std::fs::read(path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| Ok(serde_json::from_slice::<T>(&bytes)?));
    match result {
        Ok(data) => data,
        Err(error) => {
            // No file yet is the first opening, not a problem.
            if !error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                tracing::warn!(%error, "{what} could not be read");
            }
            T::default()
        }
    }
}

fn write_remembered(path: &Path, data: &Remembered) -> anyhow::Result<()> {
    write_kept(path, data)
}

/// Written beside the file and renamed over it, so a file cut short by a
/// crash is never read.
#[allow(clippy::disallowed_methods)]
fn write_kept<T: serde::Serialize>(path: &Path, data: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, serde_json::to_vec(data)?)?;
    std::fs::rename(temporary, path)?;
    Ok(())
}

/// What the `[search]` section says about the window itself, as the last
/// configuration read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Prefs {
    /// Two presses of Ctrl open the window, whatever program has the focus.
    pub(crate) double_ctrl: bool,
    /// The longest pause between the two presses.
    pub(crate) double_ctrl_interval: Duration,
    /// The Start Menu's programs are listed among the results.
    pub(crate) show_apps: bool,
    /// …before the best match, rather than after it.
    pub(crate) apps_first: bool,
    /// Names written with Han characters come first.
    pub(crate) priority_chinese: bool,
    /// Files with these suffixes come first, as typed in `search.toml`.
    pub(crate) priority_extensions: Vec<String>,
    /// Remember the recent searches for the list beside the field.
    pub(crate) history: bool,
    /// The places gone to often come first in the results.
    pub(crate) remember_visits: bool,
    /// The list of filters is drawn beside the results.
    pub(crate) filters_bar: bool,
    /// The window is kept above other windows.
    pub(crate) topmost: bool,
    /// The interface animates: the highlight of the row under the pointer
    /// travels to it.
    pub(crate) animations: bool,
}

impl gpui::Global for Prefs {}

/// Nothing switched on: what the window runs on before a configuration says
/// otherwise, as in the tests — which so never read a file or the Shell.
fn prefs_off() -> Prefs {
    Prefs {
        double_ctrl: false,
        double_ctrl_interval: Duration::from_millis(300),
        show_apps: false,
        apps_first: false,
        priority_chinese: false,
        priority_extensions: Vec::new(),
        history: false,
        remember_visits: false,
        filters_bar: false,
        topmost: false,
        animations: false,
    }
}

fn prefs(cx: &App) -> Prefs {
    cx.try_global::<Prefs>().cloned().unwrap_or_else(prefs_off)
}

/// Takes the `[search]` section: what the window shows, the filters it
/// searches with, and whether two presses of Ctrl open it. Called when the
/// program starts and whenever the configuration changes.
pub fn apply_config(search: &Search, animations: bool, cx: &mut App) {
    let interval = Duration::from_millis(u64::from(search.double_ctrl_interval));
    cx.set_global(Prefs {
        double_ctrl: search.double_ctrl,
        double_ctrl_interval: interval,
        show_apps: search.show_apps,
        apps_first: search.apps_first,
        priority_chinese: search.priority_chinese,
        priority_extensions: search.priority_extensions.clone(),
        history: search.history,
        remember_visits: search.remember_visits,
        filters_bar: search.filters_bar,
        topmost: search.topmost,
        animations,
    });
    search_filters::set(search.filters.clone(), cx);
    keep_visits(search.remember_visits, cx);
    keep_history(search.history, cx);
    double_ctrl::configure(search.double_ctrl, interval, cx);
    sync_topmost(cx);
    cx.refresh_windows();
}

/// Applies `topmost` to the open search window, for the configuration change
/// that brought the value: the window opens with it already in `show`.
fn sync_topmost(cx: &mut App) {
    let Some(open) = live_window(cx) else {
        return;
    };
    let topmost = prefs(cx).topmost;
    open.handle
        .update(cx, |_root, window, _cx| {
            crate::window_level::set_topmost(window, topmost)
        })
        .ok();
}

/// Where the search window keeps what it writes itself. [`install`] sets it,
/// once, when the program starts; nothing else does, so that the tests
/// write nowhere.
#[derive(Clone)]
struct Files {
    visits: PathBuf,
    history: PathBuf,
}

impl gpui::Global for Files {}

/// What the program does once at its start for the search window: says where
/// it keeps the filters and the places gone to often, and that two presses of
/// Ctrl may be watched. Without it the window still searches, but keeps
/// nothing and is not called by two presses of Ctrl.
pub fn install(cx: &mut App) {
    search_filters::keep_in(nohrs_core::config::paths::search_file(), cx);
    cx.set_global(Files {
        visits: nohrs_core::config::paths::state_dir().join("search-visits.json"),
        history: nohrs_core::config::paths::state_dir().join("search-history.json"),
    });
    double_ctrl::install();
}

/// Writes one `[search]` key, when the program has installed its files; the
/// tests set the global and never touch the user's configuration.
fn write_search_setting(key: &'static str, value: String, cx: &mut App) {
    if !cx.has_global::<Files>() {
        return;
    }
    let write = cx.background_spawn(async move {
        nohrs_core::config::set_value_sparse(
            &nohrs_core::config::paths::search_file(),
            "search",
            key,
            &value,
        )
    });
    cx.spawn(async move |_cx| {
        if let Err(error) = write.await {
            tracing::warn!(%error, "search.{key} was not saved");
        }
    })
    .detach();
}

/// Shows or hides the list of filters, now and in the configuration.
fn set_filters_bar(shown: bool, cx: &mut App) {
    let Some(mut current) = cx.try_global::<Prefs>().cloned() else {
        return;
    };
    current.filters_bar = shown;
    cx.set_global(current);
    cx.refresh_windows();
    write_search_setting("filters_bar", shown.to_string(), cx);
}

/// The suffixes the priority menu offers: the shipped ones first, then any
/// the user added, each once.
fn priority_extension_pool(prefs: &Prefs) -> Vec<String> {
    let mut pool: Vec<String> = DEFAULT_PRIORITY_EXTENSIONS
        .iter()
        .map(|extension| (*extension).to_string())
        .collect();
    for extension in &prefs.priority_extensions {
        if !pool
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
        {
            pool.push(extension.to_lowercase());
        }
    }
    pool
}

/// `items` as an inline TOML array, for writing `search.priority_extensions`.
fn toml_strings(items: &[String]) -> String {
    let values = items
        .iter()
        .map(|item| serde_json::to_string(item).unwrap_or_else(|_| "\"\"".to_string()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

/// Opens the main window's Settings page on its Search section. The IPC call
/// blocks until that window answers, so it runs off this window's UI thread.
fn open_search_settings(cx: &mut App) {
    cx.background_spawn(async move {
        if !crate::ipc::request_open_settings("search") {
            tracing::warn!("search settings were asked for, but the main window did not answer");
        }
    })
    .detach();
}

/// Which results go at the very front of the list, ahead of the rest.
#[derive(Clone, Debug, Default)]
struct Priority {
    apps: bool,
    chinese: bool,
    extensions: Vec<String>,
}

impl Priority {
    fn of(prefs: &Prefs) -> Self {
        Self {
            apps: prefs.apps_first,
            chinese: prefs.priority_chinese,
            extensions: prefs.priority_extensions.clone(),
        }
    }

    /// Whether any rule is switched on at all.
    fn active(&self) -> bool {
        self.apps || self.chinese || !self.extensions.is_empty()
    }

    /// Whether `result` is one of the things put first. Programs follow only
    /// their own switch; the name and suffix rules cover files and folders.
    fn of_result(&self, result: &SearchResult) -> bool {
        if result.app.is_some() {
            return self.apps;
        }
        if self.chinese && result.name.chars().any(crate::explorer::pinyin::is_han) {
            return true;
        }
        if !self.extensions.is_empty()
            && !result.hit.is_dir
            && let Some((_, extension)) = result.name.rsplit_once('.')
            && !extension.is_empty()
            && self
                .extensions
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        {
                return true;
        }
        false
    }
}

fn priority(cx: &App) -> Priority {
    Priority::of(&prefs(cx))
}

/// The suffix formats a fresh configuration puts first.
const DEFAULT_PRIORITY_EXTENSIONS: [&str; 3] = ["exe", "max", "txt"];

/// The searches typed lately, most recent first. Kept in the state
/// directory's `search-history.json`, on this computer only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct History {
    entries: Vec<String>,
}

/// The history remembered, and the file it is kept in; no file keeps nothing,
/// which is the case until a configuration says to remember it.
#[derive(Default)]
struct HistoryStore {
    history: History,
    path: Option<PathBuf>,
}

impl gpui::Global for HistoryStore {}

/// Starts or stops keeping the recent searches. The file is read when keeping
/// starts, and no more than once; with no file named (see [`install`]),
/// nothing is kept.
fn keep_history(remember: bool, cx: &mut App) {
    let file = if remember {
        cx.try_global::<Files>().map(|files| files.history.clone())
    } else {
        None
    };
    match file {
        Some(path) => {
            // Reload when keeping starts again (after being switched off) or
            // when the file changed; a reload of the same file keeps the list
            // already in memory.
            let already = cx
                .try_global::<HistoryStore>()
                .is_some_and(|store| store.path.as_ref() == Some(&path));
            if !already {
                cx.set_global(HistoryStore {
                    history: read_kept(&path, "the search history could not be read"),
                    path: Some(path),
                });
            }
        }
        None => cx.set_global(HistoryStore::default()),
    }
}

/// The recent searches, most recent first.
fn history_entries(cx: &App) -> Vec<String> {
    cx.try_global::<HistoryStore>()
        .map_or_else(Vec::new, |store| store.history.entries.clone())
}

/// Notes `query` as the latest search: first again, once only, and no more
/// than [`MAX_HISTORY`] kept.
fn record_history(query: &str, cx: &mut App) {
    let query = query.trim();
    if query.is_empty() || !cx.has_global::<HistoryStore>() {
        return;
    }
    let store = cx.global_mut::<HistoryStore>();
    let Some(file) = store.path.clone() else {
        return;
    };
    let before = store.history.entries.clone();
    store
        .history
        .entries
        .retain(|entry| !entry.eq_ignore_ascii_case(query));
    store.history.entries.insert(0, query.to_string());
    store.history.entries.truncate(MAX_HISTORY);
    if store.history.entries != before
        && let Err(error) = write_kept(&file, &store.history)
    {
        tracing::warn!(%error, "the search history was not kept");
    }
}

/// Forgets every recent search, for the settings page's clear button.
pub(crate) fn clear_history(cx: &mut App) {
    if !cx.has_global::<HistoryStore>() {
        return;
    }
    let store = cx.global_mut::<HistoryStore>();
    store.history = History::default();
    let Some(file) = store.path.clone() else {
        return;
    };
    // No file is what nothing remembered looks like.
    #[allow(clippy::disallowed_methods)]
    if let Err(error) = std::fs::remove_file(&file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "the search history was not forgotten");
    }
}

/// How much one visit adds to a place's weight.
const VISIT_WEIGHT: u32 = 500;
/// The weight a place needs to come first: two visits.
const OFTEN: u32 = 900;
/// How long half of a place's weight lasts. A place is gone to often for as
/// long as it keeps being gone to.
const HALF_LIFE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// Places kept: the ones gone to most.
const MOST_PLACES: usize = 500;

/// Where the user went, so that the places gone to often come first in the
/// results. Kept in the state directory's `search-visits.json`, on this
/// computer only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Visits {
    /// A folder's path, lower-cased as Windows spells it, and how much it was
    /// gone to.
    folders: std::collections::BTreeMap<String, u32>,
    /// When the weights were last brought down by the time gone by: seconds
    /// since the Unix epoch.
    aged: u64,
}

/// The places remembered, and the file they are kept in; no file keeps
/// nothing, which is the case until a configuration says to remember them.
#[derive(Default)]
struct VisitStore {
    visits: Visits,
    path: Option<PathBuf>,
}

impl gpui::Global for VisitStore {}

/// Starts or stops keeping the places gone to. The file is read when keeping
/// starts, and no more than once; with no file named (see [`install`]),
/// nothing is kept.
fn keep_visits(remember: bool, cx: &mut App) {
    let file = if remember {
        cx.try_global::<Files>().map(|files| files.visits.clone())
    } else {
        None
    };
    match file {
        Some(path) if !cx.has_global::<VisitStore>() => cx.set_global(VisitStore {
            visits: read_kept(&path, "the places gone to could not be read"),
            path: Some(path),
        }),
        Some(_) => {}
        None => cx.set_global(VisitStore::default()),
    }
}

/// The places remembered.
fn visits(cx: &App) -> Visits {
    cx.try_global::<VisitStore>()
        .map_or_else(Default::default, |store| store.visits.clone())
}

/// Notes that the user went to `path`, or to the folder holding it, among the
/// places gone to often.
pub(crate) fn remember_visit(path: &Path, folder: bool, cx: &mut App) {
    if !cx.has_global::<VisitStore>() {
        return;
    }
    let Some(place) = folder.then_some(path).or_else(|| path.parent()) else {
        return;
    };
    let store = cx.global_mut::<VisitStore>();
    let Some(file) = store.path.clone() else {
        return;
    };
    store.visits.record(&place.to_string_lossy(), now_secs());
    store.visits.prune();
    if let Err(error) = write_kept(&file, &store.visits) {
        tracing::warn!(%error, "the places gone to were not kept");
    }
}

/// Forgets every place gone to, for the settings page's "清除记录".
pub(crate) fn clear_visits(cx: &mut App) {
    if !cx.has_global::<VisitStore>() {
        return;
    }
    let store = cx.global_mut::<VisitStore>();
    store.visits = Visits::default();
    let Some(file) = store.path.clone() else {
        return;
    };
    // No file is what nothing remembered looks like.
    #[allow(clippy::disallowed_methods)]
    if let Err(error) = std::fs::remove_file(&file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "the places gone to were not forgotten");
    }
}

/// Now, in the seconds since the Unix epoch.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl Visits {
    /// Whether the folder of `path`, or one above it, is gone to often.
    fn is_frequent(&self, path: &str) -> bool {
        self.weight_of(path) >= OFTEN
    }

    /// The most that any folder at or above `path` was gone to.
    fn weight_of(&self, path: &str) -> u32 {
        let lowered = path.to_lowercase();
        let mut folder: &str = lowered.as_str();
        let mut most = 0;
        loop {
            if let Some(weight) = self.folders.get(folder) {
                most = most.max(*weight);
            }
            match folder.rfind(['\\', '/']) {
                Some(at) => folder = &folder[..at],
                None => return most,
            }
        }
    }

    /// Notes a visit to `folder`: every place is first brought down by the
    /// time gone by, then this one goes up by a visit's worth.
    fn record(&mut self, folder: &str, now: u64) {
        self.age(now);
        let weight = self.folders.entry(folder.to_lowercase()).or_default();
        *weight = weight.saturating_add(VISIT_WEIGHT);
    }

    fn age(&mut self, now: u64) {
        let elapsed = now.saturating_sub(self.aged);
        self.aged = now;
        let half_lives = elapsed as f64 / HALF_LIFE.as_secs() as f64;
        let keep = 0.5f64.powf(half_lives);
        for weight in self.folders.values_mut() {
            *weight = (f64::from(*weight) * keep).round() as u32;
        }
        self.folders.retain(|_, weight| *weight > 0);
    }

    /// Keeps the places gone to most, when more are remembered than are worth
    /// keeping.
    fn prune(&mut self) {
        while self.folders.len() > MOST_PLACES {
            let lightest = self
                .folders
                .iter()
                .min_by_key(|(_, weight)| **weight)
                .map(|(folder, _)| folder.clone());
            let Some(lightest) = lightest else {
                return;
            };
            self.folders.remove(&lightest);
        }
    }
}

#[cfg(test)]
impl Visits {
    /// Places already gone to often, for the tests.
    fn gone(folders: &[&str]) -> Self {
        Self {
            folders: folders
                .iter()
                .map(|folder| (folder.to_lowercase(), OFTEN + 1))
                .collect(),
            aged: 0,
        }
    }
}

/// The search window while it is open: the handle to close or bring forward,
/// and the view to put a folder in when the shortcut names one.
#[derive(Clone)]
pub(crate) struct OpenWindow {
    pub(crate) handle: WindowHandle<Root>,
    pub(crate) view: WeakEntity<SearchWindow>,
}

#[derive(Default)]
struct OpenSearchWindow(Option<OpenWindow>);
impl gpui::Global for OpenSearchWindow {}

/// The open search window, if it is still alive.
pub(crate) fn live_window(cx: &App) -> Option<OpenWindow> {
    let state = cx.try_global::<OpenSearchWindow>()?;
    let open = state.0.as_ref()?;
    cx.windows()
        .iter()
        .any(|window| window.window_id() == open.handle.window_id())
        .then(|| open.clone())
}

/// Opens the search window, or closes it when it is already open.
pub fn toggle(cx: &mut App) -> anyhow::Result<()> {
    if let Some(open) = live_window(cx) {
        cx.set_global(OpenSearchWindow(None));
        open.view
            .update(cx, |view, cx| {
                view.keep_state(cx);
                let query = view.query.trim().to_string();
                record_history(&query, cx);
            })
            .ok();
        cx.defer(move |cx| {
            let _ = open
                .handle
                .update(cx, |_, window, _| window.remove_window());
        });
        return Ok(());
    }
    show(None, cx)
}

/// Opens the search window with `seed` already in its field — `Ctrl+Alt+F`
/// passes the folder in use — or puts `seed` in the field of the open window
/// and brings it forward.
pub fn open_for_folder(seed: String, cx: &mut App) -> anyhow::Result<()> {
    if let Some(open) = live_window(cx) {
        let seeded = seed.clone();
        let shown = open.handle.update(cx, |_, window, cx| {
            if let Err(error) = open
                .view
                .update(cx, |view, cx| view.seed_query(seeded, window, cx))
            {
                tracing::debug!("the search window closed while the folder was put in: {error:#}");
            }
            window.activate_window();
        });
        if shown.is_ok() {
            return Ok(());
        }
    }
    show(Some(seed), cx)
}

fn show(seed: Option<String>, cx: &mut App) -> anyhow::Result<()> {
    let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(SharedString::from("轻寻文件 搜索")),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        // Its own class, so a script can drive the search window without
        // matching the explorer's (`nohrs_core::window_class` names them all).
        window_class: Some(nohrs_core::window_class::SEARCH),
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        display_id: None,
        window_background: gpui::WindowBackgroundAppearance::Opaque,
        app_id: None,
        window_min_size: Some(size(px(720.0), px(400.0))),
        window_decorations: None,
        tabbing_identifier: None,
    };
    let ledger = Ledger::open();
    let mut built = None;
    let handle = cx.open_window(options, |window, cx| {
        let search = cx.new(|cx| SearchWindow::new(window, cx, ledger));
        built = Some(search.downgrade());
        cx.new(|cx| Root::new(search, window, cx))
    })?;
    let Some(view) = built else {
        return Err(anyhow::anyhow!(
            "the search window was built without its view"
        ));
    };
    let topmost = prefs(cx).topmost;
    handle
        .update(cx, |_root, window, _cx| {
            crate::window_level::set_topmost(window, topmost)
        })
        .ok();
    if let Some(seed) = seed {
        handle.update(cx, |_, window, cx| {
            if let Err(error) = view.update(cx, |view, cx| view.seed_query(seed, window, cx)) {
                tracing::debug!("the search window closed while the folder was put in: {error:#}");
            }
        })?;
    }
    cx.set_global(OpenSearchWindow(Some(OpenWindow { handle, view })));
    Ok(())
}

#[cfg(test)]
// Tests build fixture files; there is no UI thread here.
#[allow(clippy::disallowed_methods)]
mod tests {
    use gpui::{
        AppContext as _, Entity, KeyDownEvent, Keystroke, Modifiers, TestAppContext,
        VisualTestContext, WindowHandle, px,
    };

    use std::path::PathBuf;
    use std::sync::Arc;

    use super::{
        ACCELERATOR_DIGITS, ACCELERATOR_LETTERS, DEFAULT_NAME_WIDTH, DEFAULT_SIZE_WIDTH, HALF_LIFE,
        MIN_NAME_WIDTH, MOST_PLACES, MergedHits, Prefs, Remembered, RememberedStore,
        ResizeColumn, SavedSort, SearchResult, SortKey, VisitStore, Visits, accelerator,
        accelerator_index, accelerator_label, clear_history, clear_visits, format_bytes,
        history_entries, is_image, keep_history, prefs, prefs_off, read_kept, read_remembered,
        record_history, remember_visit, store_at, visits as remembered_visits, write_remembered,
        Files, History, HistoryStore, Priority,
    };
    use crate::explorer::IndexedSearchHit;
    use crate::explorer::everything::WholeComputerHit;
    use crate::search_filters;
    use nohrs_services::launch::StartMenuApp;

    /// A search window in a test window, wrapped in the `gpui_component::Root`
    /// it renders inside in the real app, with its result list filled directly:
    /// the tests are about the window's own behaviour, not about the resident
    /// index behind the search.
    struct Harness {
        window: WindowHandle<gpui_component::Root>,
        search: Entity<super::SearchWindow>,
    }

    fn harness(cx: &mut TestAppContext, paths: &[(&str, bool)]) -> Harness {
        // A heading that is clicked keeps its sort for the next opening: these
        // tests must neither read that file nor write it.
        harness_over(
            cx,
            paths,
            RememberedStore {
                data: Remembered::default(),
                path: None,
            },
        )
    }

    /// The same window, opened over the kept state in `store`.
    fn harness_over(
        cx: &mut TestAppContext,
        paths: &[(&str, bool)],
        store: RememberedStore,
    ) -> Harness {
        cx.update(gpui_component::init);
        cx.update(|cx| cx.set_global(store));
        let mut built = None;
        let window = cx.add_window(|window, cx| {
            let search = cx.new(|cx| super::SearchWindow::new(window, cx, super::Ledger::open()));
            built = Some(search.clone());
            gpui_component::Root::new(search, window, cx)
        });
        let search = built.expect("the search view should be built with the window");
        search.update(cx, |view, cx| {
            view.results = paths
                .iter()
                .enumerate()
                .map(|(arrived, (path, is_dir))| {
                    SearchResult::at(
                        arrived,
                        IndexedSearchHit {
                            path: (*path).to_string(),
                            is_dir: *is_dir,
                            size: 0,
                            modified: 0,
                        },
                    )
                })
                .collect();
            view.selected = view.results.first().map(|_| 0);
            if let Some(key) = view.key_of(0) {
                view.selection.insert(key.clone());
                view.selection_anchor = Some(key);
            }
            cx.notify();
        });
        Harness { window, search }
    }

    fn press(harness: &Harness, cx: &mut TestAppContext, key: &str, modifiers: Modifiers) {
        let event = KeyDownEvent {
            keystroke: Keystroke {
                key: key.to_string(),
                modifiers,
                key_char: None,
            },
            is_held: false,
        };
        harness
            .window
            .update(cx, |_root, window, cx| {
                harness
                    .search
                    .update(cx, |view, cx| view.on_key_down(&event, window, cx))
            })
            .expect("the search window should be open");
    }

    fn result_names(harness: &Harness, cx: &mut TestAppContext) -> Vec<String> {
        harness.search.read_with(cx, |view, _| {
            view.results
                .iter()
                .map(|result| result.name.clone())
                .collect()
        })
    }

    // `Ctrl+Alt+F` opens the window with the folder in it; pressing it again
    // puts the new folder in the same window rather than opening a second one.
    #[gpui::test]
    async fn the_folder_shortcut_opens_a_window_and_reuses_an_open_one(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let first = format!("C:{0}SoftDir{0}", std::path::MAIN_SEPARATOR);
        cx.update(|cx| super::open_for_folder(first.clone(), cx))
            .expect("the window opens");
        cx.run_until_parked();
        let open = cx
            .update(|cx| super::live_window(cx))
            .expect("the window is open and remembered");
        open.handle
            .update(cx, |_, _window, cx| {
                let value = open
                    .view
                    .read_with(cx, |view, cx| view.field_text(cx))
                    .expect("the view is alive");
                assert_eq!(value, first, "the field holds the folder it opened with");
            })
            .expect("the window is alive");

        let second = format!("D:{0}Projects{0}", std::path::MAIN_SEPARATOR);
        cx.update(|cx| super::open_for_folder(second.clone(), cx))
            .expect("the open window takes the folder");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            1,
            "no second search window"
        );
        open.handle
            .update(cx, |_, _window, cx| {
                let value = open
                    .view
                    .read_with(cx, |view, cx| view.field_text(cx))
                    .expect("the view is alive");
                assert_eq!(value, second, "the open window switched to the new folder");
            })
            .expect("the window is alive");
    }

    #[test]
    fn formats_sizes_for_result_rows() {
        assert_eq!(format_bytes(12), "12 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
    }

    // `Ctrl+Alt+F` puts the folder in use in the field; the name typed next is
    // then a path below it.
    #[gpui::test]
    async fn a_folder_put_in_the_field_is_what_the_search_starts_from(cx: &mut TestAppContext) {
        let Harness { window, search } = harness(cx, &[]);
        let seed = format!("C:\\SoftDir{}", std::path::MAIN_SEPARATOR);
        window
            .update(cx, |_root, window, cx| {
                search.update(cx, |view, cx| view.seed_query(seed.clone(), window, cx));
            })
            .expect("the search window should be open");
        cx.run_until_parked();
        search.update(cx, |view, cx| {
            assert_eq!(view.field_text(cx), seed, "the field holds the folder");
            assert_eq!(view.query, seed, "and the search starts from it");
        });
    }

    #[test]
    fn result_rows_separate_the_name_from_its_parent_path() {
        let path = std::path::Path::new("parent").join("report.txt");
        let result = super::SearchResult::at(
            0,
            IndexedSearchHit {
                path: path.to_string_lossy().into_owned(),
                is_dir: false,
                size: 12,
                modified: 0,
            },
        );

        assert_eq!(result.name, "report.txt");
        assert_eq!(result.directory, "parent");
    }

    #[gpui::test]
    fn arrows_move_the_selection_and_stop_at_the_ends(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let files: Vec<String> = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .map(|name| {
                let path = directory.path().join(name);
                std::fs::write(&path, "x").unwrap();
                path.to_string_lossy().into_owned()
            })
            .collect();
        let paths: Vec<(&str, bool)> = files.iter().map(|path| (path.as_str(), false)).collect();
        let search = harness(cx, &paths);

        press(&search, cx, "down", Modifiers::default());
        search
            .search
            .read_with(cx, |view, _| assert_eq!(view.selected, Some(1)));
        press(&search, cx, "down", Modifiers::default());
        press(&search, cx, "down", Modifiers::default());
        search
            .search
            .read_with(cx, |view, _| assert_eq!(view.selected, Some(2)));
        press(&search, cx, "up", Modifiers::default());
        search
            .search
            .read_with(cx, |view, _| assert_eq!(view.selected, Some(1)));
    }

    // Shift+arrows grow a range from the anchor the plain move left; a plain
    // move drops the range and re-anchors there.
    #[gpui::test]
    fn shift_arrows_extend_the_selection_from_the_anchor(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let files: Vec<String> = ["a.txt", "b.txt", "c.txt", "d.txt"]
            .iter()
            .map(|name| {
                let path = directory.path().join(name);
                std::fs::write(&path, "x").unwrap();
                path.to_string_lossy().into_owned()
            })
            .collect();
        let paths: Vec<(&str, bool)> = files.iter().map(|path| (path.as_str(), false)).collect();
        let search = harness(cx, &paths);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };

        press(&search, cx, "down", shift);
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(1));
            assert_eq!(view.selection.len(), 2, "the anchor and the moved-to row");
        });
        press(&search, cx, "down", shift);
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(2));
            assert_eq!(view.selection.len(), 3);
        });
        press(&search, cx, "up", shift);
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(1));
            assert_eq!(view.selection.len(), 2);
        });

        press(&search, cx, "down", Modifiers::default());
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(2));
            assert_eq!(view.selection.len(), 1);
            assert!(view.selection.contains(&view.key_of(2).unwrap()));
        });
    }

    // Ctrl-clicks toggle rows and Shift-clicks extend from the anchor; a drag
    // from a picked row carries every picked file or folder, and a drag from
    // outside the selection carries just that row. Programs are left out: the
    // Shell has no file on disk for them to drag.
    #[gpui::test]
    fn picked_rows_toggle_and_drag_as_the_selection(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = directory.path().join(name);
            std::fs::write(&path, "x").unwrap();
            path.to_string_lossy().into_owned()
        };
        let a = file("a.txt");
        let b = file("b.txt");
        let c = file("c.txt");
        let folder = directory.path().join("sub");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let paths: Vec<(&str, bool)> = vec![
            (a.as_str(), false),
            (b.as_str(), false),
            (c.as_str(), false),
            (folder.as_str(), true),
        ];
        let search = harness(cx, &paths);

        search.search.update(cx, |view, cx| view.toggle_selection(1, cx));
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(1));
            assert_eq!(view.selection.len(), 2);
            assert_eq!(
                view.drag_paths(&view.key_of(1).unwrap()),
                vec![PathBuf::from(&a), PathBuf::from(&b)]
            );
        });

        // Shift-clicking the folder takes the range from the anchor (row 1):
        // the first row drops out and the folder comes in.
        search.search.update(cx, |view, cx| view.extend_selection(3, cx));
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(3));
            assert_eq!(view.selection.len(), 3);
            assert_eq!(
                view.drag_paths(&view.key_of(2).unwrap()),
                vec![PathBuf::from(&b), PathBuf::from(&c), PathBuf::from(&folder)]
            );
        });

        // Ctrl-clicking the lead row off keeps it as the lead and the anchor,
        // but it no longer travels with the selection.
        search.search.update(cx, |view, cx| view.toggle_selection(3, cx));
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(3));
            assert_eq!(view.selection.len(), 2);
            assert_eq!(
                view.drag_paths(&view.key_of(3).unwrap()),
                vec![PathBuf::from(&folder)]
            );
            assert_eq!(
                view.drag_paths(&view.key_of(0).unwrap()),
                vec![PathBuf::from(&a)]
            );
        });

        // A program picked with the files is not handed to the Shell, while
        // the picked files still are.
        search
            .search
            .update(cx, |view, _| view.results.push(SearchResult::program(program("Note"))));
        search.search.update(cx, |view, cx| view.toggle_selection(4, cx));
        search.search.read_with(cx, |view, _| {
            assert_eq!(view.selected, Some(4));
            assert_eq!(
                view.drag_paths(&view.key_of(4).unwrap()),
                vec![PathBuf::from(&b), PathBuf::from(&c)]
            );
        });
    }

    #[gpui::test]
    fn alt_q_previews_the_selection_and_alt_q_closes_it(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("notes.txt");
        std::fs::write(&file, "alpha\nbeta\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let search = harness(cx, &[(&path, false)]);
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };

        press(&search, cx, "q", alt);
        // The preview's read runs on the background executor: let the
        // foreground task schedule it, the read finish, and the answer land.
        cx.run_until_parked();
        cx.background_executor.run_until_parked();
        cx.run_until_parked();
        search.search.read_with(cx, |view, _| {
            assert!(view.preview_visible);
            assert!(matches!(
                view.preview.as_ref().map(|preview| &preview.kind),
                Some(super::PreviewKind::Text { text, .. }) if text.contains("alpha")
            ));
        });

        press(&search, cx, "q", alt);
        search.search.read_with(cx, |view, _| {
            assert!(!view.preview_visible);
            assert!(view.preview.is_none());
        });
    }

    #[gpui::test]
    fn clicking_a_heading_sorts_the_list_both_ways(cx: &mut TestAppContext) {
        let harness = harness(
            cx,
            &[
                ("C:/b.txt", false),
                ("C:/a.txt", false),
                ("C:/c.txt", false),
            ],
        );
        harness
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Name, cx));
        assert_eq!(result_names(&harness, cx), ["a.txt", "b.txt", "c.txt"]);
        harness
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Name, cx));
        assert_eq!(result_names(&harness, cx), ["c.txt", "b.txt", "a.txt"]);
        // A third click goes back to the order the results came in.
        harness
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Name, cx));
        assert_eq!(result_names(&harness, cx), ["b.txt", "a.txt", "c.txt"]);
    }

    #[gpui::test]
    fn the_sort_a_heading_picks_is_kept_for_the_next_opening(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().expect("a scratch state directory");
        let path = directory.path().join("search-window.json");
        let first = harness_over(cx, &[], store_at(&path));
        first.search.update(cx, |view, cx| {
            assert_eq!(view.sort, None, "nothing was kept yet");
            view.toggle_sort(SortKey::Size, cx);
            view.toggle_sort(SortKey::Size, cx);
        });
        // The next opening starts where the last one was left.
        let second = harness_over(cx, &[], store_at(&path));
        second.search.read_with(cx, |view, _| {
            assert_eq!(view.sort, Some((SortKey::Size, false)));
        });
        // Back on the index's own order, that is what it keeps.
        second
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Size, cx));
        assert_eq!(read_remembered(&path), Remembered::default());
    }

    #[gpui::test]
    fn results_arriving_on_a_kept_sort_come_out_in_it(cx: &mut TestAppContext) {
        use crate::explorer::everything::WholeComputerHit;

        let newest_first = Remembered {
            sort: Some(SavedSort {
                key: SortKey::Modified,
                ascending: false,
            }),
            filter: None,
        };
        let harness = harness_over(
            cx,
            &[],
            RememberedStore {
                data: newest_first,
                path: None,
            },
        );
        let hits: Vec<WholeComputerHit> = ["C:/old.txt", "C:/new.txt"]
            .into_iter()
            .map(|path| WholeComputerHit {
                path: path.to_string(),
                is_dir: false,
                size: 0,
                modified: u32::from(path.ends_with("new.txt")),
                score: 0,
            })
            .collect();
        harness
            .search
            .update(cx, |view, cx| view.apply_hits(hits, None, cx));
        assert_eq!(result_names(&harness, cx), ["new.txt", "old.txt"]);
        // One click on that heading lets go of it: back to the order they came.
        harness
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Modified, cx));
        assert_eq!(result_names(&harness, cx), ["old.txt", "new.txt"]);
    }

    #[gpui::test]
    fn the_results_are_drawn_in_their_type_colours(cx: &mut TestAppContext) {
        use crate::explorer::type_style::TypeColorRules;
        use nohrs_core::config::FileTypeColorRule;

        // A rule the main program paints by, as `apply_config` installs it.
        cx.update(|cx| {
            TypeColorRules::set(
                vec![FileTypeColorRule {
                    pattern: "*.webp".into(),
                    color: "#eab308".into(),
                }],
                cx,
            );
        });
        let harness = harness(cx, &[("C:/photos/shot.webp", false), ("C:/photos", true)]);
        cx.update_window(harness.window.into(), |_, window, cx| {
            window.draw(cx).clear()
        })
        .unwrap();
    }

    #[test]
    fn the_kept_state_round_trips_and_a_file_that_cannot_be_read_is_ignored() {
        let directory = tempfile::tempdir().expect("a scratch state directory");
        let path = directory.path().join("search-window.json");
        // No file yet is the first opening.
        assert_eq!(read_remembered(&path), Remembered::default());
        let kept = Remembered {
            sort: Some(SavedSort {
                key: SortKey::Modified,
                ascending: false,
            }),
            filter: Some("视频".to_string()),
        };
        write_remembered(&path, &kept).expect("the state is written");
        assert_eq!(read_remembered(&path), kept);
        std::fs::write(&path, b"{\"sort\": \"up\"}").expect("a damaged file");
        assert_eq!(
            read_remembered(&path),
            Remembered::default(),
            "a search still opens when the file says nothing usable"
        );
    }

    #[gpui::test]
    fn dragging_a_divider_resizes_a_column_within_limits(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        harness.search.update(cx, |view, _| {
            view.begin_column_resize(ResizeColumn::Name, px(100.0));
            assert!(view.drag_column(px(150.0)));
            assert_eq!(view.widths.name, DEFAULT_NAME_WIDTH + 50.0);
            assert!(view.end_column_resize());
            // A divider on a fixed column's left edge widens that column as it
            // is dragged left, the flexible path column taking the difference.
            view.begin_column_resize(ResizeColumn::Size, px(200.0));
            assert!(view.drag_column(px(180.0)));
            assert_eq!(view.widths.size, DEFAULT_SIZE_WIDTH + 20.0);
            view.end_column_resize();
            view.begin_column_resize(ResizeColumn::Name, px(0.0));
            view.drag_column(px(-10_000.0));
            assert_eq!(view.widths.name, MIN_NAME_WIDTH);
            assert!(view.end_column_resize());
        });
    }

    #[gpui::test]
    fn escape_closes_the_window(cx: &mut TestAppContext) {
        let search = harness(cx, &[]);
        press(&search, cx, "escape", Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    }

    #[test]
    fn the_wait_for_a_cold_index_covers_the_first_build() {
        // The old 24 seconds was shorter than the service's first build on a
        // large machine; the window must keep waiting while showing progress.
        let budget = super::PREPARE_TRIES as u64 * super::INDEX_POLL.as_millis() as u64;
        assert!(budget >= 300_000, "the wait covers only {budget}ms");
    }

    #[test]
    fn accelerators_cover_digits_then_letters_without_q() {
        assert_eq!(accelerator(0), Some('1'));
        assert_eq!(accelerator(9), Some('0'));
        assert_eq!(accelerator(10), Some('a'));
        // `q` is the preview toggle, not the 27th result.
        assert_eq!(accelerator(10 + 16), Some('r'));
        assert_eq!(
            accelerator(ACCELERATOR_DIGITS.len() + ACCELERATOR_LETTERS.len() - 1),
            Some('z')
        );
        assert_eq!(
            accelerator(ACCELERATOR_DIGITS.len() + ACCELERATOR_LETTERS.len()),
            None
        );
    }

    #[test]
    fn accelerators_map_back_to_their_position() {
        assert_eq!(accelerator_index("1"), Some(0));
        assert_eq!(accelerator_index("0"), Some(9));
        assert_eq!(accelerator_index("a"), Some(10));
        assert_eq!(accelerator_index("z"), Some(34));
        assert_eq!(accelerator_index("q"), None);
        assert_eq!(accelerator_index("ab"), None);
        assert_eq!(accelerator_label('a'), "A");
        assert_eq!(accelerator_label('1'), "1");
    }

    #[test]
    fn preview_treats_image_extensions_case_insensitively() {
        assert!(is_image(std::path::Path::new("a.PNG")));
        assert!(is_image(std::path::Path::new("a.jpeg")));
        assert!(!is_image(std::path::Path::new("a.txt")));
        assert!(!is_image(std::path::Path::new("no-extension")));
    }

    #[test]
    fn preview_reads_the_start_of_a_text_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("notes.txt");
        std::fs::write(&file, "alpha\nbeta\n").unwrap();
        match super::load_preview(file).kind {
            super::PreviewKind::Text { text, truncated } => {
                assert!(text.contains("alpha"));
                assert!(!truncated);
            }
            _ => panic!("a text file should preview as text"),
        }
    }

    /// Hits as the index answers them: `path` ranked `score`, in that order.
    fn hits(ranked: &[(&str, u32)]) -> Vec<WholeComputerHit> {
        ranked
            .iter()
            .map(|(path, score)| WholeComputerHit {
                path: (*path).to_string(),
                is_dir: false,
                size: 0,
                modified: 0,
                score: *score,
            })
            .collect()
    }

    fn program(name: &str) -> StartMenuApp {
        StartMenuApp {
            name: name.to_string(),
            path: None,
            aumid: None,
        }
    }

    #[gpui::test]
    fn programs_the_words_named_are_listed_after_the_best_match_and_before_plain_files(
        cx: &mut TestAppContext,
    ) {
        let harness = harness(cx, &[]);
        let files = || hits(&[("C:/best.txt", 2 << 8), ("C:/rest.txt", 3 << 8)]);
        let named = || Some(Arc::new(vec![program("One Note")]));
        harness.search.update(cx, |view, cx| {
            view.apply_hits(files(), named(), cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            ["best.txt", "rest.txt"],
            "nothing was typed, so no program was named"
        );

        harness.search.update(cx, |view, cx| {
            view.query = "note".to_string();
            view.apply_hits(files(), named(), cx);
        });
        // Neither file is a best match (their names only hold the word), so
        // the grouped list puts the program's class first.
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );
        assert!(
            harness
                .search
                .read_with(cx, |view, _| view.results[0].app.is_some())
        );

        // `[search] apps_first` has them before everything, the best match too.
        cx.update(|cx| {
            cx.set_global(Prefs {
                apps_first: true,
                ..prefs_off()
            })
        });
        harness
            .search
            .update(cx, |view, cx| view.apply_hits(files(), named(), cx));
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );
    }

    // The index answers before the Start Menu is read: the files are on screen
    // at once, and the program rows join when the reading finishes, leaving
    // the selection on the result it was on.
    #[gpui::test]
    fn programs_that_arrive_after_the_hits_join_the_list_where_they_belong(
        cx: &mut TestAppContext,
    ) {
        let harness = harness(cx, &[]);
        let files = || hits(&[("C:/best.txt", 2 << 8), ("C:/rest.txt", 3 << 8)]);
        harness.search.update(cx, |view, cx| {
            view.query = "note".to_string();
            // The Start Menu is still being read: `None` is what the search
            // passes while the files go up.
            view.apply_hits(files(), None, cx);
        });
        assert_eq!(result_names(&harness, cx), ["best.txt", "rest.txt"]);
        // The user already moved down to the second row while the Start Menu
        // is still being read: the program that lands above it must not steal
        // the selection.
        harness.search.update(cx, |view, _| view.selected = Some(1));
        harness.search.update(cx, |view, cx| {
            view.show_programs(Arc::new(vec![program("One Note")]), cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );
        harness.search.read_with(cx, |view, _| {
            let selected = view.selected.expect("a selection");
            assert_eq!(view.results[selected].name, "rest.txt");
            assert!(view.results[0].app.is_some());
        });

        // On the first row, the selection follows the best match down when
        // the program takes the place above it.
        harness.search.update(cx, |view, cx| {
            view.apply_hits(files(), None, cx);
        });
        harness.search.update(cx, |view, cx| {
            view.show_programs(Arc::new(vec![program("One Note")]), cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );
        harness.search.read_with(cx, |view, _| {
            let selected = view.selected.expect("a selection");
            assert_eq!(view.results[selected].name, "best.txt");
        });

        // `apps_first`: the program takes the first row and the best match
        // moves down, with the selection.
        cx.update(|cx| {
            cx.set_global(Prefs {
                apps_first: true,
                ..prefs_off()
            })
        });
        harness.search.update(cx, |view, cx| {
            view.apply_hits(files(), None, cx);
        });
        harness.search.update(cx, |view, cx| {
            view.show_programs(Arc::new(vec![program("One Note")]), cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );
        harness.search.read_with(cx, |view, _| {
            let selected = view.selected.expect("a selection");
            assert_eq!(view.results[selected].name, "best.txt");
        });

        // A second batch (a list redrawn) does not double the program.
        harness.search.update(cx, |view, cx| {
            view.show_programs(Arc::new(vec![program("One Note")]), cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            ["One Note", "best.txt", "rest.txt"]
        );

        // Nothing from the index, but a program matches: it still gets in and
        // the list gets its selection.
        harness.search.update(cx, |view, cx| {
            view.query = "one note".to_string();
            view.apply_hits(Vec::new(), None, cx);
        });
        assert!(result_names(&harness, cx).is_empty());
        harness.search.update(cx, |view, cx| {
            view.show_programs(Arc::new(vec![program("One Note")]), cx);
        });
        assert_eq!(result_names(&harness, cx), ["One Note"]);
        harness
            .search
            .read_with(cx, |view, _| assert_eq!(view.selected, Some(0)));
    }

    #[gpui::test]
    fn places_gone_to_often_come_first_within_their_class_of_match(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                remember_visits: true,
                ..prefs_off()
            });
            cx.set_global(VisitStore {
                visits: Visits::gone(&["C:/often"]),
                path: None,
            });
        });
        let harness = harness(cx, &[]);
        harness.search.update(cx, |view, cx| {
            view.apply_hits(
                hits(&[
                    ("C:/rare/a.txt", 2 << 8),
                    ("C:/often/b.txt", 2 << 8),
                    ("C:/exact.txt", 1 << 8),
                ]),
                None,
                cx,
            );
        });
        assert_eq!(
            result_names(&harness, cx),
            ["exact.txt", "b.txt", "a.txt"],
            "the place gone to often comes first, but after a better match"
        );
    }

    #[gpui::test]
    fn the_index_rank_is_read_best_first(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        // The index's key is the smaller the better: a word-start match before
        // a plain substring, and the recent before the old within both.
        harness.search.update(cx, |view, cx| {
            view.apply_hits(
                hits(&[
                    ("C:/old-word.txt", (2 << 8) | 2),
                    ("C:/recent-late.txt", (3 << 8) | 0),
                    ("C:/recent-word.txt", (2 << 8) | 0),
                    ("C:/old-late.txt", (3 << 8) | 2),
                ]),
                None,
                cx,
            );
        });
        assert_eq!(
            result_names(&harness, cx),
            [
                "recent-word.txt",
                "old-word.txt",
                "recent-late.txt",
                "old-late.txt"
            ]
        );
    }

    #[gpui::test]
    fn ctrl_b_toggles_the_filter_bar_of_the_search_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                filters_bar: false,
                ..prefs_off()
            })
        });
        let harness = harness(cx, &[]);
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        press(&harness, cx, "b", ctrl);
        assert!(
            cx.update(|cx| prefs(cx).filters_bar),
            "Ctrl+B shows the filter bar"
        );
        press(&harness, cx, "b", ctrl);
        assert!(
            !cx.update(|cx| prefs(cx).filters_bar),
            "Ctrl+B hides it again"
        );
        // Without the modifier the letter is left to the field.
        press(&harness, cx, "b", Modifiers::none());
        assert!(!cx.update(|cx| prefs(cx).filters_bar));
    }

    #[gpui::test]
    fn priority_rules_put_chinese_names_and_suffixes_first(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                priority_chinese: true,
                priority_extensions: vec!["max".to_string(), "txt".to_string()],
                ..prefs_off()
            })
        });
        let harness = harness(cx, &[]);
        let mut list = hits(&[
            ("C:/readme.md", 3 << 8),
            ("C:/报告.txt", 3 << 8),
            ("C:/scene.max", 3 << 8),
            ("C:/other.bin", 3 << 8),
            ("C:/notes.txt", 3 << 8),
        ]);
        list.push(WholeComputerHit {
            path: "C:/中文".to_string(),
            is_dir: true,
            size: 0,
            modified: 0,
            score: 3 << 8,
        });
        harness.search.update(cx, |view, cx| {
            view.query = "note".to_string();
            view.apply_hits(list, None, cx);
        });
        assert_eq!(
            result_names(&harness, cx),
            [
                "报告.txt",
                "scene.max",
                "notes.txt",
                "中文",
                "readme.md",
                "other.bin"
            ],
            "the priority group comes first, the rest keeps the index order"
        );
    }

    #[gpui::test]
    fn the_priority_menu_toggles_chinese_names_and_suffixes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                priority_chinese: true,
                priority_extensions: vec!["exe".to_string(), "max".to_string(), "txt".to_string()],
                ..prefs_off()
            })
        });
        let harness = harness(cx, &[]);
        harness.search.read_with(cx, |view, cx| {
            let labels: Vec<String> = view
                .priority_menu_rows(cx)
                .iter()
                .map(|row| row.label.to_string())
                .collect();
            for expected in ["应用", "中文名字", "exe", "max", "txt", "自定义…"] {
                assert!(
                    labels.iter().any(|label| label == expected),
                    "{expected:?} is listed in the priority menu: {labels:?}"
                );
            }
        });
        let choose = |id: u32, cx: &mut TestAppContext| {
            cx.update_window(harness.window.into(), |_, window, cx| {
                harness.search.update(cx, |view, cx| {
                    crate::drawn_menu::MenuHost::choose(view, id, window, cx);
                });
            })
            .expect("the search window should be open");
        };
        choose(super::PRIORITY_CHINESE, cx);
        assert!(!cx.update(|cx| prefs(cx).priority_chinese));
        choose(super::PRIORITY_EXT_FIRST, cx);
        assert_eq!(
            cx.update(|cx| prefs(cx).priority_extensions),
            ["max", "txt"],
            "the exe switch takes exe off the list"
        );
        choose(super::PRIORITY_EXT_FIRST, cx);
        assert_eq!(
            cx.update(|cx| prefs(cx).priority_extensions),
            ["max", "txt", "exe"],
            "and puts it back at the end"
        );
    }

    #[gpui::test]
    fn recent_searches_are_kept_once_each_and_can_be_cleared(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("search-history.json");
        cx.update(|cx| {
            cx.set_global(HistoryStore {
                history: History::default(),
                path: Some(file.clone()),
            });
            for query in ["nx", "spine", "NX", "  nx  ", ""] {
                record_history(query, cx);
            }
        });
        cx.update(|cx| assert_eq!(history_entries(cx), ["nx", "spine"]));
        cx.update(|cx| {
            for index in 0..15 {
                record_history(&format!("query-{index}"), cx);
            }
        });
        cx.update(|cx| {
            let entries = history_entries(cx);
            assert_eq!(entries.len(), super::MAX_HISTORY);
            assert_eq!(entries.first().map(String::as_str), Some("query-14"));
            assert_eq!(entries.last().map(String::as_str), Some("query-3"));
        });
        cx.update(clear_history);
        cx.update(|cx| assert!(history_entries(cx).is_empty()));
        assert!(!file.exists(), "the file is gone with the history");
    }

    #[gpui::test]
    fn switching_history_off_and_on_again_reloads_what_was_kept(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("search-history.json");
        cx.update(|cx| {
            cx.set_global(Files {
                visits: directory.path().join("search-visits.json"),
                history: file.clone(),
            });
            keep_history(true, cx);
            record_history("nx", cx);
            keep_history(false, cx);
            assert!(history_entries(cx).is_empty(), "switched off hides it");
            keep_history(true, cx);
        });
        cx.update(|cx| assert_eq!(history_entries(cx), ["nx"]));
    }

    #[gpui::test]
    fn the_history_menu_lists_recent_searches_under_the_field(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                history: true,
                ..prefs_off()
            });
            cx.set_global(HistoryStore {
                history: History {
                    entries: vec!["nx".to_string(), "逆向".to_string()],
                },
                path: None,
            });
        });
        let harness = harness(cx, &[]);
        harness.search.read_with(cx, |view, cx| {
            let labels: Vec<String> = view
                .history_menu_rows(cx)
                .iter()
                .map(|row| row.label.to_string())
                .collect();
            assert_eq!(labels.first().map(String::as_str), Some("搜索历史"));
            assert!(labels.contains(&"nx".to_string()));
            assert!(labels.contains(&"逆向".to_string()));
            assert!(labels.contains(&"清除搜索历史".to_string()));
            assert!(labels.contains(&"搜索设置…".to_string()));
        });
    }

    #[gpui::test]
    fn a_filter_typed_in_the_field_orders_the_list_until_a_heading_is_clicked(
        cx: &mut TestAppContext,
    ) {
        let harness = harness(cx, &[]);
        harness.search.update(cx, |view, cx| {
            view.filter_sort = Some((SortKey::Name, false));
            view.apply_hits(
                hits(&[
                    ("C:/c.txt", 1 << 8),
                    ("C:/a.txt", 1 << 8),
                    ("C:/b.txt", 1 << 8),
                ]),
                None,
                cx,
            );
        });
        assert_eq!(result_names(&harness, cx), ["c.txt", "b.txt", "a.txt"]);

        // A click on a heading is the user's own order, and it ends the filter's.
        harness
            .search
            .update(cx, |view, cx| view.toggle_sort(SortKey::Name, cx));
        harness.search.read_with(cx, |view, _| {
            assert_eq!(view.filter_sort, None);
            assert_eq!(
                view.sort,
                Some((SortKey::Name, true)),
                "the user's own, kept for the next opening"
            );
        });
        assert_eq!(result_names(&harness, cx), ["a.txt", "b.txt", "c.txt"]);
    }

    #[gpui::test]
    fn a_filter_switched_on_is_a_button_under_the_field_and_a_click_takes_it_off(
        cx: &mut TestAppContext,
    ) {
        let harness = harness(cx, &[]);
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let video = filters
            .iter()
            .position(|filter| filter.name == "视频")
            .expect("the list starts with the built-in filters");
        harness
            .window
            .update(cx, |_root, window, cx| {
                harness.search.update(cx, |view, cx| {
                    view.seed_query("猫 ext:jpg".to_string(), window, cx)
                });
            })
            .expect("the search window should be open");
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(video), cx));
        harness.search.read_with(cx, |view, cx| {
            assert_eq!(view.active.as_deref(), Some("视频"), "it shows as a button");
            assert_eq!(
                view.field_text(cx),
                "猫 ext:jpg",
                "the field keeps the words it had"
            );
        });

        // The one switched on goes off again when it is clicked a second time.
        harness
            .search
            .update(cx, |view, cx| view.toggle_filter(video, cx));
        harness.search.read_with(cx, |view, cx| {
            assert!(view.active.is_none());
            assert_eq!(view.field_text(cx), "猫 ext:jpg");
        });
    }

    #[gpui::test]
    fn another_filter_replaces_the_one_on(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let index = |name: &str| {
            filters
                .iter()
                .position(|filter| filter.name == name)
                .expect("a built-in filter")
        };
        for name in ["视频", "图片"] {
            harness
                .search
                .update(cx, |view, cx| view.switch_filter(Some(index(name)), cx));
        }
        harness.search.read_with(cx, |view, _| {
            assert_eq!(
                view.active.as_deref(),
                Some("图片"),
                "only one filter is on at a time"
            );
        });
        // "所有" is the one that clears it.
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(None, cx));
        harness
            .search
            .read_with(cx, |view, _| assert!(view.active.is_none()));
    }

    // "所有" is the filter selected when the window opens, shown as the row in
    // use; picking a narrowing filter replaces it, and clearing that, clicking
    // the active row again, or picking "所有" goes back to it.
    #[gpui::test]
    fn all_is_the_filter_selected_by_default_and_clearing_returns_to_it(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let index = |name: &str| {
            filters
                .iter()
                .position(|filter| filter.name == name)
                .expect("a built-in filter")
        };
        let all = index("所有");
        let video = index("视频");
        harness.search.read_with(cx, |view, _| {
            assert!(view.active.is_none(), "nothing narrows the list at first");
            assert!(view.is_on(all, &filters), "所有 is selected by default");
            assert!(!view.is_on(video, &filters));
        });

        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(video), cx));
        harness.search.read_with(cx, |view, _| {
            assert_eq!(view.active.as_deref(), Some("视频"));
            assert!(!view.is_on(all, &filters), "only one filter is selected");
            assert!(view.is_on(video, &filters));
        });

        // Choosing "所有" takes the narrowing filter off: it never narrows.
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(all), cx));
        harness.search.read_with(cx, |view, _| {
            assert!(view.active.is_none(), "所有 is the bare list");
            assert!(view.is_on(all, &filters));
        });

        // Clicking the selected filter again goes back to "所有".
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(video), cx));
        harness
            .search
            .update(cx, |view, cx| view.toggle_filter(video, cx));
        harness.search.read_with(cx, |view, _| {
            assert!(view.active.is_none());
            assert!(view.is_on(all, &filters));
        });

        // The `@` menu marks the same one.
        let rows = super::at_menu_rows(&filters, None);
        assert_eq!(rows[0].label, "✓ 所有");
        let rows = super::at_menu_rows(&filters, Some("视频"));
        assert_eq!(rows[0].label, "所有");
    }

    // The filter the window was left on is written as soon as it changes and
    // restored on the next opening; "所有" is what an opening with nothing
    // kept starts with, and a filter that has since gone falls back to it.
    #[gpui::test]
    fn the_filter_left_on_is_kept_for_the_next_opening(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().expect("a scratch state directory");
        let path = directory.path().join("search-window.json");
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let index = |name: &str| {
            filters
                .iter()
                .position(|filter| filter.name == name)
                .expect("a built-in filter")
        };
        let first = harness_over(cx, &[], store_at(&path));
        first
            .search
            .update(cx, |view, cx| view.switch_filter(Some(index("视频")), cx));
        assert_eq!(read_remembered(&path).filter.as_deref(), Some("视频"));

        let second = harness_over(cx, &[], store_at(&path));
        second.search.read_with(cx, |view, _| {
            assert_eq!(
                view.active.as_deref(),
                Some("视频"),
                "the next opening starts on the filter it was left on"
            );
        });

        // Back on "所有": that is what the next opening starts with.
        second
            .search
            .update(cx, |view, cx| view.switch_filter(Some(index("所有")), cx));
        assert_eq!(read_remembered(&path).filter, None);
        let third = harness_over(cx, &[], store_at(&path));
        third.search.read_with(cx, |view, _| {
            assert!(view.active.is_none());
            assert!(view.is_on(index("所有"), &filters));
        });

        // A saved filter that is no longer in the list opens on "所有".
        for gone in ["不在了", "所有"] {
            let harness = harness_over(
                cx,
                &[],
                RememberedStore {
                    data: Remembered {
                        sort: None,
                        filter: Some(gone.to_string()),
                    },
                    path: None,
                },
            );
            harness.search.read_with(cx, |view, _| {
                assert!(view.active.is_none(), "{gone} is not narrowing anything");
            });
        }
    }

    // Closing the window from its title bar saves the state before it goes,
    // even for a change that did not pass through one of the filter methods.
    #[gpui::test]
    fn closing_the_window_keeps_the_state_it_was_on(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().expect("a scratch state directory");
        let path = directory.path().join("search-window.json");
        let harness = harness_over(cx, &[], store_at(&path));
        harness.search.update(cx, |view, _| {
            view.active = Some("图片".to_string());
        });
        assert_eq!(read_remembered(&path).filter, None, "not saved yet");
        let mut visual = VisualTestContext::from_window(harness.window.into(), cx);
        assert!(visual.simulate_close(), "the window closes");
        assert_eq!(
            read_remembered(&path).filter.as_deref(),
            Some("图片"),
            "the closing hook saved the filter it was on"
        );
    }

    #[gpui::test]
    fn the_window_reads_topmost_from_the_config(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut search = nohrs_core::config::Search::default();
            assert!(search.topmost, "the search window is topmost by default");
            super::apply_config(&search, false, cx);
            assert!(super::prefs(cx).topmost);
            search.topmost = false;
            super::apply_config(&search, false, cx);
            assert!(!super::prefs(cx).topmost);
        });
    }

    #[gpui::test]
    fn backspace_in_an_empty_field_takes_the_button_off(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let video = filters
            .iter()
            .position(|filter| filter.name == "视频")
            .expect("a built-in filter");
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(video), cx));
        press(&harness, cx, "backspace", Modifiers::none());
        harness
            .search
            .read_with(cx, |view, _| assert!(view.active.is_none()));

        // With words in the field, Backspace belongs to the field.
        harness
            .search
            .update(cx, |view, cx| view.switch_filter(Some(video), cx));
        harness.search.update(cx, |view, cx| {
            view.query = "猫".to_string();
            cx.notify();
        });
        press(&harness, cx, "backspace", Modifiers::none());
        harness.search.read_with(cx, |view, _| {
            assert_eq!(view.active.as_deref(), Some("视频"));
        });
    }

    #[gpui::test]
    fn at_lists_the_filters_and_the_one_picked_is_switched_on(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let video = filters
            .iter()
            .position(|filter| filter.name == "视频")
            .expect("a built-in filter");
        press(&harness, cx, "@", Modifiers::none());
        harness.search.read_with(cx, |view, _| {
            let menu = view.menu.as_ref().expect("`@` opens the list of filters");
            assert!(
                menu.row_labels()
                    .iter()
                    .any(|label| label.ends_with("视频")),
                "every filter is listed"
            );
        });

        cx.update_window(harness.window.into(), |_, window, cx| {
            harness.search.update(cx, |view, cx| {
                crate::drawn_menu::close(view, cx);
                crate::drawn_menu::MenuHost::choose(
                    view,
                    super::AT_FIRST + u32::try_from(video).expect("a filter of the list"),
                    window,
                    cx,
                );
            });
        })
        .expect("the search window should be open");
        harness.search.read_with(cx, |view, _| {
            assert_eq!(view.active.as_deref(), Some("视频"));
            assert!(view.menu.is_none(), "the list closes behind the pick");
        });
    }

    #[gpui::test]
    fn the_window_draws_the_button_of_the_filter_switched_on(cx: &mut TestAppContext) {
        let harness = harness(cx, &[("C:/notes.txt", false)]);
        harness.search.update(cx, |view, cx| {
            view.active = Some("视频".to_string());
            view.start_search("note".to_string(), cx);
        });
        cx.update_window(harness.window.into(), |_, window, cx| {
            window.draw(cx).clear();
        })
        .expect("the search window should be open");
        // A name no filter has anymore is let go on the next search.
        harness.search.update(cx, |view, cx| {
            view.active = Some("没有这个筛选器".to_string());
            view.start_search("note".to_string(), cx);
        });
        harness
            .search
            .read_with(cx, |view, _| assert!(view.active.is_none()));
    }

    #[gpui::test]
    fn a_filter_written_in_the_dialog_joins_the_list(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        // "添加到筛选器…" starts a filter from what the field holds.
        cx.update_window(harness.window.into(), |_, window, cx| {
            harness.search.update(cx, |view, cx| {
                view.query = "ext:mp4".to_string();
                view.add_filter_from_search(window, cx);
            });
            window.draw(cx).clear();
        })
        .expect("the search window should be open");
        // The name is where a new filter starts: it is what has the focus.
        cx.simulate_input(harness.window.into(), "myvideos");
        cx.simulate_keystrokes(harness.window.into(), "enter");

        let filters = cx.update(|cx: &mut gpui::App| search_filters::all(cx));
        let written = filters
            .iter()
            .find(|filter| filter.name == "myvideos")
            .expect("the filter joins the list");
        assert_eq!(written.search, "ext:mp4");
        harness
            .search
            .read_with(cx, |view, _| assert!(view.dialog.is_none(), "OK closed it"));
    }

    #[gpui::test]
    fn a_filter_picked_in_the_dialog_is_switched_on(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        cx.update_window(harness.window.into(), |_, window, cx| {
            harness
                .search
                .update(cx, |view, cx| view.find_filter(window, cx));
            window.draw(cx).clear();
        })
        .expect("the search window should be open");
        cx.simulate_input(harness.window.into(), "video");
        cx.simulate_keystrokes(harness.window.into(), "enter");

        harness.search.read_with(cx, |view, _| {
            assert_eq!(
                view.active.as_deref(),
                Some("视频"),
                "found through its macro"
            );
            assert!(view.dialog.is_none(), "the picker closed");
        });
    }

    #[gpui::test]
    fn the_window_draws_its_filters_its_programs_and_each_dialog(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Prefs {
                filters_bar: true,
                ..prefs_off()
            })
        });
        let harness = harness(cx, &[("C:/notes.txt", false)]);
        harness.search.update(cx, |view, cx| {
            view.query = "note".to_string();
            view.apply_hits(
                hits(&[("C:/notes.txt", 2 << 8)]),
                Some(Arc::new(vec![program("One Note")])),
                cx,
            );
        });
        for open in ["editor", "organizer", "picker", "none"] {
            cx.update_window(harness.window.into(), |_, window, cx| {
                harness.search.update(cx, |view, cx| match open {
                    "editor" => view.edit_filter(None, Some("ext:mp4".to_string()), window, cx),
                    "organizer" => view.organize_filters(window, cx),
                    "picker" => view.find_filter(window, cx),
                    _ => {}
                });
                window.draw(cx).clear();
            })
            .expect("the search window should be open");
        }
    }

    #[test]
    fn a_place_is_gone_to_often_after_two_visits_and_stops_being_so_in_time() {
        let mut remembered = Visits::default();
        remembered.record("D:/Often", 1_000_000);
        assert!(
            !remembered.is_frequent("d:/often/a.txt"),
            "one visit is not often"
        );
        remembered.record("D:/Often", 1_000_060);
        assert!(
            remembered.is_frequent("D:/Often/note.txt"),
            "the folder itself, whichever case"
        );
        assert!(
            remembered.is_frequent("d:/often/deep/file.txt"),
            "and what is below it"
        );
        assert!(!remembered.is_frequent("D:/Elsewhere/a.txt"));
        assert_eq!(
            remembered.folders.len(),
            1,
            "one place, however it is spelled"
        );

        // Five half-lives later, without another visit: as good as forgotten.
        remembered.record("C:/Once", 1_000_060 + 5 * HALF_LIFE.as_secs());
        assert!(!remembered.is_frequent("D:/Often/note.txt"));
    }

    #[test]
    fn only_the_places_gone_to_most_are_kept() {
        let mut remembered = Visits::default();
        for number in 0..600 {
            remembered.record(&format!("C:/place{number}"), 1_000_000);
        }
        remembered.record("C:/place7", 1_000_001);
        remembered.prune();
        assert_eq!(remembered.folders.len(), MOST_PLACES);
        assert!(remembered.folders.contains_key("c:/place7"));
    }

    #[gpui::test]
    fn visits_are_kept_in_a_file_when_a_configuration_says_so_and_can_be_forgotten(
        cx: &mut TestAppContext,
    ) {
        // Nothing said to remember them: a visit goes nowhere.
        cx.update(|cx| {
            cx.set_global(VisitStore::default());
            remember_visit(std::path::Path::new("C:/nowhere/a.txt"), false, cx);
        });
        assert_eq!(
            cx.update(|cx: &mut gpui::App| remembered_visits(cx)),
            Visits::default()
        );

        let directory = tempfile::tempdir().expect("a scratch state directory");
        let file = directory.path().join("search-visits.json");
        cx.update(|cx| {
            cx.set_global(VisitStore {
                visits: Visits::default(),
                path: Some(file.clone()),
            });
            remember_visit(std::path::Path::new("C:/often/a.txt"), false, cx);
            remember_visit(std::path::Path::new("C:/often"), true, cx);
        });
        let kept = read_kept::<Visits>(&file, "the test's state file");
        assert!(kept.is_frequent("C:/often/b.txt"));

        cx.update(clear_visits);
        assert_eq!(
            cx.update(|cx: &mut gpui::App| remembered_visits(cx)),
            Visits::default()
        );
        assert!(
            !file.exists(),
            "forgetting the places leaves no file behind"
        );
    }

    #[test]
    fn a_hit_two_searches_found_keeps_its_best_rank_and_first_place() {
        let mut merged = MergedHits::default();
        merged.extend(hits(&[("C:/a.txt", 5), ("C:/b.txt", 4)]));
        merged.extend(hits(&[("c:/B.txt", 9), ("C:/c.txt", 3)]));
        let names: Vec<&str> = merged.hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(names, ["C:/a.txt", "C:/b.txt", "C:/c.txt"]);
        assert_eq!(merged.hits[1].score, 9);
    }

    #[test]
    fn preview_counts_a_folder_and_refuses_binary_files() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("one.txt"), "1").unwrap();
        std::fs::write(directory.path().join("two.txt"), "2").unwrap();
        match super::load_preview(directory.path().to_path_buf()).kind {
            super::PreviewKind::Folder { children } => assert_eq!(children, Some(2)),
            _ => panic!("a folder should preview as a folder"),
        }
        let binary = directory.path().join("blob.bin");
        std::fs::write(&binary, [0u8, 1, 2, 3]).unwrap();
        assert!(matches!(
            super::load_preview(binary).kind,
            super::PreviewKind::Other { .. }
        ));
    }

    #[gpui::test]
    fn alt_g_is_left_to_quickmain(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        press(
            &harness,
            cx,
            "g",
            Modifiers {
                alt: true,
                ..Modifiers::none()
            },
        );
        harness.search.read_with(cx, |view, _| {
            assert!(
                view.menu.is_none(),
                "Alt+G is QuickMain's chord; the search window must not take it"
            );
        });
    }

    #[gpui::test]
    fn the_sort_menu_marks_the_order_the_list_is_in(cx: &mut TestAppContext) {
        let harness = harness(cx, &[]);
        harness
            .search
            .update(cx, |view, cx| view.pick_sort(super::SORT_NAME, cx));
        harness.search.read_with(cx, |view, _| {
            let rows = view.sort_menu_rows();
            assert_eq!(rows[0].label, "排序方式");
            let chosen: Vec<&str> = rows
                .iter()
                .filter(|row| matches!(row.marker, crate::drawn_menu::Marker::Chosen(true)))
                .map(|row| row.label.as_ref())
                .collect();
            assert_eq!(chosen, ["名称"]);
            assert!(
                rows.iter().any(|row| row.label == "方向"
                    && row
                        .shortcut
                        .as_ref()
                        .is_some_and(|shortcut| shortcut == "升序")),
                "the direction is written beside its submenu"
            );
        });

        // Relevance is the index's own order, and marks itself.
        harness
            .search
            .update(cx, |view, cx| view.pick_sort(super::SORT_RELEVANCE, cx));
        harness.search.read_with(cx, |view, _| {
            assert!(view.sort.is_none());
            let rows = view.sort_menu_rows();
            let chosen: Vec<&str> = rows
                .iter()
                .filter(|row| matches!(row.marker, crate::drawn_menu::Marker::Chosen(true)))
                .map(|row| row.label.as_ref())
                .collect();
            assert_eq!(chosen, ["相关性"]);
        });
    }

    #[gpui::test]
    fn the_group_menu_groups_by_kind_under_headings(cx: &mut TestAppContext) {
        let harness = harness(
            cx,
            &[
                ("C:/a/report.docx", false),
                ("C:/a/pic.png", false),
                ("C:/a/folder", true),
            ],
        );
        harness
            .search
            .update(cx, |view, cx| view.set_group(super::GROUP_KIND, cx));
        harness.search.read_with(cx, |view, _| {
            let rows = view.list_rows(&Priority::default());
            let shape: Vec<String> = rows
                .iter()
                .map(|row| match row {
                    super::ListRow::Heading(title) => format!("[{title}]"),
                    super::ListRow::Result(index) => view.results[*index].name.clone(),
                })
                .collect();
            assert_eq!(
                shape,
                [
                    "[文件夹]",
                    "folder",
                    "[文档]",
                    "report.docx",
                    "[图片]",
                    "pic.png"
                ]
            );
            // A group's heading is one line of the list, and the row of a
            // result is pushed down by the headings before it.
            assert_eq!(view.row_of_result(0, &Priority::default()), 1);
            assert_eq!(view.row_of_result(1, &Priority::default()), 3);
        });
    }

    #[gpui::test]
    fn folders_are_placed_where_the_sort_menu_says(cx: &mut TestAppContext) {
        let harness = harness(
            cx,
            &[
                ("C:/a/alpha.txt", false),
                ("C:/a/zulu", true),
                ("C:/a/bravo.txt", false),
                ("C:/a/yankee", true),
            ],
        );
        harness.search.update(cx, |view, cx| {
            view.set_group(super::GROUP_NONE, cx);
            view.pick_sort(super::SORT_NAME, cx);
        });
        for (placement, expected) in [
            (
                super::FOLDERS_TOP,
                ["yankee", "zulu", "alpha.txt", "bravo.txt"],
            ),
            (
                super::FOLDERS_BOTTOM,
                ["alpha.txt", "bravo.txt", "yankee", "zulu"],
            ),
            (
                super::FOLDERS_MIXED,
                ["alpha.txt", "bravo.txt", "yankee", "zulu"],
            ),
        ] {
            harness
                .search
                .update(cx, |view, cx| view.set_folder_placement(placement, cx));
            assert_eq!(result_names(&harness, cx), expected);
        }
    }

    #[gpui::test]
    fn the_programs_can_be_spoken_for_first_by_the_switch(cx: &mut TestAppContext) {
        let harness = harness(cx, &[("C:/notes.txt", false)]);
        harness.search.update(cx, |view, cx| {
            view.query = "note".to_string();
            view.apply_hits(
                hits(&[("C:/notes.txt", 3 << 8)]),
                Some(Arc::new(vec![program("One Note")])),
                cx,
            );
        });
        assert_eq!(result_names(&harness, cx), ["One Note", "notes.txt"]);
        harness
            .search
            .update(cx, |view, _| view.rearrange_programs(false));
        assert_eq!(result_names(&harness, cx), ["notes.txt", "One Note"]);
    }
}
