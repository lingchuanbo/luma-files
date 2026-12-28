use nohrs_core::config;
use nohrs_services::fs::listing::FileEntryDto;
use nohrs_services::fs::trash::Ledger as TrashLedger;
use nohrs_services::search::{SearchScope, SearchService};
use nohrs_ui::components::file_list::FileListDelegate;

use gpui::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription, Window, px,
    size,
};
use gpui_component::VirtualListScrollHandle;
use gpui_component::input::InputState;
use gpui_component::list::ListState;
use gpui_component::resizable::ResizableState;
use std::{rc::Rc, sync::Arc, time::Instant};

use super::entries;
use super::types::*;
use super::view::preview::editor::PreviewEditor;

/// State retained while the new-folder modal is open.
pub(crate) struct NewFolderDialogState {
    pub(crate) input: Entity<InputState>,
    pub(crate) _subscription: Subscription,
}

/// State for the file explorer page: the current directory listing, navigation
/// history, sorting and filtering, search, preview, and view layout.
pub struct ExplorerPane {
    /// Absolute path of the currently displayed directory.
    pub cwd: String,
    /// Whether activating a folder opens it in a new tab.
    pub open_folders_in_new_tab: bool,
    /// Navigation history of visited directories for back/forward.
    pub history: Vec<String>,
    /// Index of the current position within `history`.
    pub history_index: usize,
    /// All entries read from `cwd`, before filtering.
    pub entries: Vec<FileEntryDto>,
    /// Entries currently shown after applying hidden/search filters and sorting.
    pub filtered_entries: Vec<FileEntryDto>,
    // Whether the current directory has been loaded. Tracked explicitly rather
    // than via `entries.is_empty()` so an empty (or failed-to-read) directory is
    // not reloaded on every render.
    /// Whether `cwd` has been loaded into `entries` at least once.
    pub loaded: bool,
    /// Bumped by every read of `cwd`; a read answering for an older one was
    /// overtaken and is dropped.
    pub(crate) listing_generation: u64,
    /// Whether a read of `cwd` is still on its way (the folder is slow).
    pub(crate) listing_pending: bool,
    /// The tasks waiting on that read; replacing them cancels them.
    pub(crate) listing_tasks: Vec<gpui::Task<()>>,
    /// How long a read may hold the UI thread before it goes on in the
    /// background (`navigation::LISTING_WAIT`).
    pub(crate) listing_wait: std::time::Duration,
    /// A path to select once the pending read arrives.
    pub(crate) reveal_after_listing: Option<String>,
    /// The folder the rows on screen were read from. A read of the same folder
    /// is a refresh and keeps what the user had open (`navigation::reload`).
    pub(crate) listed_cwd: Option<String>,
    /// Whether child-directory files are shown alongside the current folder's
    /// files instead of showing directory rows.
    pub(crate) directory_expanded: bool,
    /// The sort a folder opens with when it was never changed
    /// (`ui.default_sort`, `ui.default_sort_descending`).
    pub(crate) default_sort_key: SortKey,
    pub(crate) default_sort_asc: bool,
    /// The folder whose remembered view is on screen (`folder_views::folder_key`):
    /// entering another one applies its view, refreshing this one does not.
    pub(crate) view_folder: Option<String>,
    /// Column the listing is sorted by.
    pub sort_key: SortKey,
    /// Whether the sort is ascending.
    pub sort_asc: bool,
    /// Where folders go in the sort (the bottom bar's folder-order button).
    pub(crate) folder_order: super::entries::FolderOrder,
    // The `[ui]` section as last applied. A reload only changes what changed
    // in the file: writing the theme from the menu reloads the config, and
    // that must not undo a sort picked from the column headers or the menu.
    applied_ui: Option<config::Ui>,
    /// What the listing is grouped by (the context menu's Group by).
    pub(crate) group_by: super::grouping::GroupBy,
    /// The runs of `filtered_entries` under each group header; empty when
    /// not grouped. See [`Self::groups`].
    group_runs: Vec<super::grouping::Group>,
    // Whether dotfiles are listed; driven by `ui.show_hidden` (config.md §5).
    /// Whether dotfiles are listed; driven by `ui.show_hidden`.
    pub show_hidden: bool,
    // Whether the sidebar starts with the Windows Quick access section;
    // driven by `ui.show_quick_access`.
    /// Whether the sidebar starts with the Windows Quick access section;
    /// driven by `ui.show_quick_access`.
    pub show_quick_access: bool,
    /// Enabled file system plugin roots (WFX) the sidebar lists; filled once
    /// by [`super::wfx`]'s `ensure_fs_roots`.
    pub(crate) fs_roots: Vec<super::wfx::FsRoot>,
    /// Whether the roots above have been asked for (or are on their way).
    pub(crate) fs_roots_loaded: bool,
    /// The `wfx::roots_generation()` the roots above belong to; a newer
    /// generation (plugin list changed) makes the sidebar ask again.
    pub(crate) fs_roots_generation: u64,
    // Identifier of the active icon pack; driven by `ui.icon_pack`.
    /// Identifier of the active icon pack; driven by `ui.icon_pack`.
    pub icon_pack: String,
    /// Most lines of a name under an icon, 0 = all; driven by `ui.name_lines`.
    pub(crate) name_lines: u32,
    /// How long a wheel glide takes, 0 = none; driven by `ui.scroll_smoothness`.
    pub(crate) scroll_smoothness: u32,
    /// Whether the column headings stay on top while the rows scroll; driven
    /// by `ui.fixed_header`.
    pub(crate) fixed_header: bool,
    /// How names compare when sorting; driven by `ui.sort_method`.
    pub(crate) sort_method: config::SortMethod,
    /// Folders keep their own order for a date or size sort;
    /// `ui.folders_sort_by_name`.
    pub(crate) folders_by_name: bool,
    /// Names and globs the listing never shows; driven by `ui.ignore_list`.
    pub(crate) ignore_list: Vec<String>,
    /// Widest a column may be made, in pixels; 0 = no limit, from
    /// `ui.max_column_width`.
    pub(crate) max_column_width: f32,
    /// Which icons rows draw; driven by `ui.icon_mode`.
    pub(crate) icon_mode: config::IconMode,
    /// Dragging with the mouse copies the files instead of moving them;
    /// `ui.drag_copies`. Off by default: a plain drag moves on the same drive
    /// and copies across drives (Shift moves, Ctrl copies).
    pub(crate) drag_copies: bool,
    /// A permanent delete asks before it runs; `ui.confirm_permanent_delete`.
    pub(crate) confirm_permanent_delete: bool,
    /// Where the Ctrl+D directory menu opens; `ui.directory_menu_position`.
    pub(crate) directory_menu_position: config::DirectoryMenuPosition,
    /// Height of a Details row in pixels; driven by `ui.list_row_height`.
    pub(crate) row_height: f32,
    /// Alternating row backgrounds in Details; driven by `ui.zebra_rows`.
    pub(crate) zebra_rows: bool,
    /// An accent outline around the selected rows; `ui.selection_outline`.
    pub(crate) selection_outline: bool,
    pub(crate) hover_highlight: crate::moving_highlight::Highlight,
    /// What a double click on the listing's empty space does;
    /// `ui.double_click_empty`.
    pub(crate) double_click_empty: config::DoubleClickEmpty,
    /// Which program a double-clicked file opens with, and which key forces the
    /// system default; `explorer.open_with`.
    pub(crate) open_with: config::OpenWith,
    /// Whether cloud-sync badges are drawn; driven by `ui.show_sync_status`.
    pub(crate) show_sync_status: bool,
    /// Whether Git/SVN badges are drawn; driven by `ui.show_vcs_status`.
    pub(crate) show_vcs_status: bool,
    /// The checkout state of the folder on screen, once its scan answered.
    pub(crate) vcs_status: Option<super::status::VcsStatus>,
    /// Cloud state per lowercased path, for the entries on screen.
    pub(crate) sync_states: std::collections::HashMap<String, super::status::SyncState>,
    /// The tasks of the status scan on screen; replacing them cancels them.
    pub(crate) status_tasks: Vec<gpui::Task<()>>,
    /// Bumped by every scan; an answer stamped with an older one is dropped.
    pub(crate) status_generation: u64,
    /// Whole size of the listing on screen, for its scrollbar.
    pub(crate) listing_extent: gpui::Size<gpui::Pixels>,
    /// The wheel glide under way in the listing.
    pub(crate) smooth_scroll: Option<super::smooth_scroll::SmoothScroll>,
    /// Current name-filter query for the in-directory listing.
    pub search_query: String,
    /// Whether the search bar is visible.
    pub search_visible: bool,
    /// Input state backing the search field.
    pub search_input: Entity<InputState>,
    /// Input and event subscription for the new-folder modal, while open.
    pub(crate) new_folder_dialog: Option<NewFolderDialogState>,
    /// The command palette, while it is open over the listing.
    pub(crate) command_palette: Option<super::command_palette::State>,
    /// What the Recycle Bin holds, kept while the pane is at its address
    /// (`recycle_bin::is_location`); unused otherwise.
    pub(crate) recycle_bin: super::recycle_bin::State,
    /// What the shelf holds, kept while the pane is at its address
    /// (`shelf::is_location`); unused otherwise.
    pub(crate) shelf: super::shelf::State,
    /// The organizer preview, while it is open over the listing.
    pub(crate) organize: Option<super::organize::State>,
    /// The embedded preview process, while its window is parked over the
    /// listing.
    pub(crate) embedded_preview: Option<super::embedded_preview::State>,
    /// State of the resizable split between listing and preview.
    pub resizable: Entity<ResizableState>,
    /// The listing's virtualized list entity, once initialized.
    pub list: Option<Entity<ListState<FileListDelegate>>>,
    /// GPUI subscriptions kept alive for the lifetime of the page.
    pub subs: Vec<gpui::Subscription>,
    /// Path of the file currently shown in the preview pane.
    pub preview_path: Option<String>,
    /// Text content of the previewed file, when it is textual.
    pub preview_text: Option<String>,
    /// Paths of all currently selected entries.
    ///
    /// Held as paths rather than row indices: an index-addressed selection stops
    /// meaning anything the moment the visible rows are rebuilt, so sorting or
    /// filtering had to clear it to avoid acting on whichever entries had moved
    /// into those slots. Rows are matched back to it when the listing renders.
    pub selection: std::collections::HashSet<String>,
    /// Path a Shift range selection extends from, or `None` when nothing is
    /// anchored.
    pub selection_anchor: Option<String>,
    /// The active/primary entry that drives the preview and keyboard navigation.
    pub active_path: Option<String>,
    /// Scroll handle for the virtualized listing.
    pub virtual_scroll_handle: VirtualListScrollHandle,
    /// Per-row sizes for the virtualized listing.
    pub item_sizes: Rc<Vec<gpui::Size<gpui::Pixels>>>,
    // Column widths (resizable)
    /// Width of the name column.
    pub col_name_width: f32,
    /// Width of the type column.
    pub col_type_width: f32,
    /// Width of the size column.
    pub col_size_width: f32,
    /// Width of the modified-time column.
    pub col_modified_width: f32,
    /// Width of the full-path column.
    pub col_path_width: f32,
    /// Width of the action column.
    pub col_action_width: f32,
    /// The canonical Shell properties shown as extra columns, in order.
    pub(crate) property_columns: Vec<String>,
    /// The property columns' values, by (column, path), as the Shell spelled
    /// them.
    pub(crate) property_values: std::collections::HashMap<(usize, String), String>,
    /// A (column, path) being read right now, so one frame asks once.
    pub(crate) property_pending: std::collections::HashSet<(usize, String)>,
    /// The content plugin columns shown after the property columns, in order.
    pub(crate) plugin_columns: Vec<super::plugin_column::PluginColumn>,
    /// Values of the plugin columns, by (column, path).
    pub(crate) plugin_values:
        std::collections::HashMap<(usize, String), super::plugin_column::PluginCell>,
    /// Cells whose quick value is being read right now.
    pub(crate) plugin_pending: std::collections::HashSet<(usize, String)>,
    /// Cells whose plugin asked to be asked again with time allowed, and that
    /// slower read is on its way.
    pub(crate) plugin_slow_pending: std::collections::HashSet<(usize, String)>,
    /// The plugin column the listing is ordered by, with its direction; `None`
    /// while one of the listing's own columns is the sort key.
    pub(crate) plugin_sort: Option<(usize, bool)>,
    // The width each column had before it was hidden from the header's menu
    // (0 while it is shown). A hidden column is one of width 0, so every
    // layout that sums or reads the widths already leaves it out.
    pub(crate) hidden_column_widths: [f32; 5],
    // Resize state
    /// The column currently being resized by a drag, if any.
    pub resizing_column: Option<ResizingColumn>,
    /// Focus handle for the explorer page.
    pub focus_handle: FocusHandle,
    /// Whether focus should be requested on the next render.
    pub focus_requested: bool,
    /// Information about the most recent row click, used for double-click detection.
    pub last_click_info: Option<LastClickInfo>,
    /// Whether the listing is shown as a list or a grid.
    pub view_mode: ViewMode,
    /// The Miller-columns view is on instead of `view_mode`.
    pub(crate) columns_mode: bool,
    /// The columns that view shows.
    pub(crate) columns: super::columns_view::Model,
    /// Whether the left quick-access sidebar is shown (toggled with `Cmd/Ctrl+B`).
    pub sidebar_visible: bool,
    /// `D:` instead of the drive's label on a tab rooted at a drive.
    pub show_drive_letter: bool,
    /// What the sidebar lists and which of its nodes are open.
    pub(crate) sidebar: super::places::SidebarState,

    // Search
    /// The full-text search service, when available.
    pub search_service: Option<Arc<SearchService>>,
    /// The directory scope for full-text search.
    pub search_scope: SearchScope,
    /// The kind of items full-text search targets.
    pub search_type: SearchType,
    /// Whether full-text search is case-sensitive.
    pub match_case: bool,
    /// Whether full-text search matches whole words only.
    pub match_whole_word: bool,
    /// Whether the full-text search query is treated as a regular expression.
    pub use_regex: bool,
    /// Results of the active full-text search, when one is displayed.
    pub search_results: Option<Vec<SearchFileResult>>,
    /// Whether a full-text search is currently running.
    pub is_performing_search: bool,
    // Monotonic counter incremented on every search request; used to discard
    // results from a stale in-flight search that completes after a newer one.
    /// Monotonic counter used to discard results from stale in-flight searches.
    pub search_generation: u64,
    /// Paths of search-result files whose match snippets are expanded.
    pub expanded_search_files: std::collections::HashSet<String>,
    // Preview State
    /// Path of the image currently shown in the preview pane.
    pub preview_image_path: Option<String>,
    /// Markdown source shown rendered in the preview pane.
    pub preview_markdown: Option<gpui::SharedString>,
    /// Message shown in the preview pane when a file cannot be previewed.
    pub preview_message: Option<String>,
    /// A picture the preview decoded itself (a Photoshop file, an Affinity
    /// or Illustrator thumbnail), drawn like an image.
    pub(crate) preview_picture: Option<std::sync::Arc<gpui::RenderImage>>,
    /// A line about what the preview shows (a picture's size), in its header.
    pub(crate) preview_caption: Option<String>,
    /// Whether a Markdown file is shown as its source, to be edited.
    pub(crate) preview_editing: bool,
    /// Whether the text in the preview's editor differs from the file's.
    pub(crate) preview_dirty: bool,
    /// Whether the editor's text is the file as written, so saving it
    /// writes only what was typed (a re-indented JSON is not).
    pub(crate) preview_saveable: bool,
    /// Whether the file's lines end in CRLF, which saving keeps.
    pub(crate) preview_crlf: bool,
    /// Watches the editor's changes, to know when there is something to save.
    pub(crate) preview_editor_changes: Option<gpui::Subscription>,
    /// A folder's contents or a zip's entries, shown as a list in the preview.
    pub(crate) preview_listing: Option<std::rc::Rc<super::preview_listing::PreviewListing>>,
    /// The PDF in the preview, its pages arriving as they render.
    pub(crate) preview_pdf: Option<super::pdf::PdfPreview>,
    /// The video or audio file playing in the preview.
    pub(crate) preview_media: Option<super::media::MediaPreview>,
    /// Player volume, 0..=1, and whether it is muted: kept by the pane, not
    /// the player, so the next file plays as loud as the last one did.
    pub(crate) media_volume: f64,
    pub(crate) media_muted: bool,
    /// The selection was set without the preview following it (`reveal`);
    /// the next render opens it.
    pub(crate) preview_selection_pending: bool,
    /// The preview waiting for the row the arrow keys left active to stay put
    /// (`preview::PREVIEW_FOLLOW_DELAY`); replacing it cancels it.
    pub(crate) preview_follow: Option<gpui::Task<()>>,
    /// That wait; a field so tests can drive it with the test clock.
    pub(crate) preview_follow_delay: std::time::Duration,
    /// The read of the file being previewed and the step that shows it.
    /// Replacing it drops the read of a file nobody is looking at any more.
    pub(crate) preview_load: Option<gpui::Task<()>>,
    /// The viewer-plugin preview filling the panel (a borderless popup owned
    /// by the window), when a plugin claimed the file instead of a built-in
    /// previewer.
    pub(crate) preview_plugin: Option<super::plugin_preview::PluginPreview>,
    /// A preview read is in flight: the panel draws the "opening" indicator
    /// until the outcome arrives (a viewer plugin's popup or a built-in view).
    pub(crate) preview_opening: bool,
    /// A plugin preview was stopped because the panel was hidden: showing the
    /// panel again must load the file anew (nothing built-in is left on show).
    pub(crate) preview_plugin_stale: bool,
    /// Fires when that plugin's window goes away; cancelled with the preview.
    pub(crate) preview_plugin_watch: Option<gpui::Task<()>>,
    /// The preview's content area as last painted, in window coordinates: the
    /// slot thread places the plugin's popup on it.
    pub(crate) preview_slot_bounds: super::plugin_slot::BoundsSink,
    /// A drag of a docked panel's edge or grip, or of an edge that splits.
    pub(crate) dock_drag: Option<super::view::panels::DockDrag>,
    /// The area the listing and its docked panels share, measured at paint.
    pub(crate) columns_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    /// Whether the window has room for another pane, so a free edge of the
    /// listing drags one out. Set by the pane group on every render.
    pub(crate) split_available: bool,
    /// Whether this pane shares the window with another pane (a split view):
    /// the header then drops the buttons beside the address bar.
    pub(crate) multi_pane: bool,
    /// Whether this is the active pane of a split: its address bar carries the
    /// accent border.
    pub(crate) pane_active: bool,
    /// Whether the page's terminal is open; while it is not, an edge of the
    /// listing offers it. Set by the page on every render.
    pub(crate) terminal_shown: bool,
    /// The column the PDF preview's pages fill, measured at paint.
    pub(crate) preview_pdf_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    /// The image in the preview decoded from its file at the panel's size
    /// (`picture.rs`), replacing the Shell's lower-quality thumbnail.
    pub(crate) preview_sharp: Option<super::view::preview::SharpPicture>,
    /// The 3D model in the preview, turned by dragging.
    pub(crate) preview_model: Option<super::model3d::ModelPreview>,
    /// What the preview showed before an item of a folder listing was
    /// clicked in it, for its back button. Cleared when the selection in the
    /// listing opens something new.
    pub(crate) preview_back: Vec<String>,
    /// Magnification of the image, video, PDF, waveform or model in the
    /// preview, 1 = fit. Back to 1 for every file opened.
    pub(crate) preview_zoom: f32,
    /// Magnification of a folder or archive listing in the preview. Kept
    /// across folders: it is how large the user wants the items, not a
    /// look at one file.
    pub(crate) preview_listing_zoom: f32,
    /// Scroll of the zoomed content, so a drag can pan it.
    pub(crate) preview_scroll: gpui::ScrollHandle,
    /// Width of the preview's content, measured at paint, which the
    /// listing's grid lays its columns out by.
    pub(crate) preview_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// Last point of a drag panning the zoomed preview.
    pub(crate) preview_pan: Option<gpui::Point<gpui::Pixels>>,
    /// The editor entity backing a text preview.
    pub preview_editor: Option<Entity<PreviewEditor>>,
    // Transient message shown in the footer status bar.
    /// Transient message shown in the footer status bar.
    pub status_message: Option<StatusMessage>,

    // File operations (`docs/explorer-essentials.md` §1)
    /// Where a trashed item's origin is recorded, on platforms with no OS trash
    /// index of their own — or why it cannot be, which has to stop a delete
    /// rather than let one through unrecorded.
    pub(crate) trash_ledger: TrashLedger,
    /// In-progress inline rename of a listing row, if any.
    pub(crate) renaming: Option<super::file_ops::RenameState>,
    /// The path bar while it is a text field (double click on it), if open.
    pub(crate) path_edit: Option<super::path_edit::PathEditState>,
    /// A left press on an entry that may become a drag.
    pub(crate) drag_candidate: Option<super::drag::DragCandidate>,
    /// A left press on an item the preview lists (a folder's contents) that
    /// may become a drag out.
    pub(crate) preview_drag: Option<super::drag::PreviewDragCandidate>,
    /// A selection rectangle being dragged over the listing (`marquee.rs`).
    pub(crate) marquee: Option<super::marquee::Marquee>,
    /// Where each entry was painted, for the rectangle's hit test.
    pub(crate) hit_boxes: super::marquee::HitBoxes,
    /// In-progress paste whose name conflicts are being resolved via the dialog.
    pub(crate) paste_plan: Option<super::file_ops::PastePlan>,
    /// The long operation the progress dialog is showing, if any.
    pub(crate) transfer: Option<ActiveTransfer>,

    // Zoom and the grid it drives
    /// Listing zoom in 0..=1: the list table at the bottom, ever larger tiles
    /// above (see `zoom.rs`). `view_mode` always follows it.
    pub(crate) zoom: f32,
    /// Where `zoom` is heading. The wheel, the keys and the menu move the
    /// target and `tick_zoom` glides `zoom` after it, frame by frame, as File
    /// Pilot does; dragging the slider sets both at once.
    pub(crate) zoom_target: f32,
    /// When the glide last advanced, to step it by elapsed time rather than
    /// by frame count.
    pub(crate) zoom_tick: Option<std::time::Instant>,
    /// Each entry name laid out on one line, kept across frames: a tile
    /// label is wrapped from it at any width without shaping the text again,
    /// which is what lets every row's height follow the zoom as it glides.
    pub(crate) name_layouts: std::collections::HashMap<String, std::sync::Arc<gpui::LineLayout>>,
    /// Bumped by `update_item_sizes`, which every change to the rows on
    /// screen goes through. The row layouts below are kept while it, and the
    /// sizes they were built for, stay the same.
    pub(crate) rows_generation: u64,
    /// The grid's rows and their heights, as last built.
    pub(crate) grid_layout: Option<super::view::listing::grid::GridLayout>,
    /// The list's rows and their sizes, as last built.
    pub(crate) list_layout: Option<super::view::listing::list::ListLayout>,
    /// The grid zoom to return to when the grid is chosen again after the list.
    pub(crate) last_grid_zoom: f32,
    /// Tiles per grid row at the last render, for Up/Down to move by a row.
    pub(crate) grid_columns: usize,
    /// Width the grid had at the last paint; rows are laid out against it.
    pub(crate) grid_width: f32,
    /// Scroll position of the virtualized grid.
    pub(crate) grid_scroll_handle: VirtualListScrollHandle,
    /// Scroll position of the folder or archive listing in the preview. Held
    /// here because `v_virtual_list` without one makes a new handle on every
    /// render, and the listing jumped back to the top on the next frame.
    pub(crate) preview_listing_scroll: VirtualListScrollHandle,
    /// Scroll of the List view's columns.
    pub(crate) compact_scroll_handle: VirtualListScrollHandle,
    /// Height the List view's columns are filled to, measured after layout.
    pub(crate) compact_height: f32,
    /// Names per column in the List view, from that height.
    pub(crate) compact_rows: usize,
    /// Open folders of the Tree view.
    pub(crate) tree: super::tree::TreeState,
    // Filter bar (`filter.rs`)
    /// Whether the filter bar under the header is shown.
    pub(crate) filter_bar_visible: bool,
    /// Kind of entry the listing is narrowed to; kept across folders.
    pub(crate) kind_filter: super::filter::KindFilter,
    /// Name pattern the listing is narrowed to; cleared on leaving a folder.
    pub(crate) name_filter: String,
    /// The filter bar's text field, made the first time the bar is shown
    /// (it needs a `Window`, which the pane's constructor is not handed).
    pub(crate) name_filter_input: Option<Entity<InputState>>,
    /// Thumbnails of the directory on screen.
    pub(crate) thumbnails: super::thumbnails::Thumbnails,
    /// Waveforms of the sound files in the icons view (`ui.audio_waveforms`).
    pub(crate) waveforms: super::waveforms::Waveforms,
    pub(crate) audio_waveforms: bool,
    /// Whether media opened in the preview starts playing (`ui.preview_autoplay`).
    pub(crate) preview_autoplay: bool,
    /// The sound file the mouse rests on, playing or about to (`ui.hover_audio`).
    pub(crate) hover_audio: Option<super::hover_audio::HoverAudio>,
    pub(crate) hover_audio_enabled: bool,
    pub(crate) hover_audio_delay_ms: u32,
    /// The context menu on screen, if any.
    pub(crate) context_menu: Option<super::context_menu::OpenMenu>,
    /// Whether the preview pane is shown (the bottom bar's panel button).
    pub(crate) preview_visible: bool,
    /// Space's quick look is open: the preview drawn large over the pane
    /// (`view::preview::render_quick_look`), whatever the side panel shows.
    pub(crate) quick_look: bool,
    /// Alt+Q in a split: the selected file is previewed large in the *other*
    /// pane, which is what Total Commander's quick view does.
    pub(crate) preview_in_sibling: bool,
    /// The other pane of the split, when there is one.
    pub(crate) sibling_pane: Option<gpui::Entity<ExplorerPane>>,
    /// This pane shows the other pane's selection as a preview, filling it.
    pub(crate) preview_full: bool,
    /// A preview the active pane asked this one to show, taken on its next
    /// render (opening one needs the window, which only render has).
    pub(crate) preview_request: Option<String>,
    /// The side panel's visibility before a preview was sent to the other
    /// pane; put back when that preview closes, so only one preview shows.
    pub(crate) preview_visible_before: bool,
    /// The bottom bar's zoom menu is open.
    pub(crate) zoom_menu_open: bool,
    /// Closes the zoom menu shown by a wheel or key zoom (`flash_zoom_menu`);
    /// `None` while the menu was opened by a click, or is shut.
    pub(crate) zoom_menu_flash: Option<gpui::Task<()>>,
    /// The workspace page being shown: its tag, the cards read for it, and
    /// the read still running. Empty until a workspace is opened.
    pub(crate) workspace: Option<WorkspaceView>,
    /// The space map over the listing: what the folder weighs, drawn as a
    /// treemap of its contents (`space_map`). `None` while the listing shows.
    pub(crate) space: Option<super::space_map::SpaceMap>,
    /// How the space map colours its tiles (`[space_map]` in the config).
    pub(crate) space_map_style: config::SpaceMap,
    /// The program that unpacks archives (`[archive]` in the config).
    pub(crate) archive_tool: config::ArchiveTool,
    /// The `[organize]` rules the organizer preview applies.
    pub(crate) organize_rules: Vec<config::OrganizeRule>,
    /// Total Commander's executable for the context menu (`[explorer]` in the
    /// config): empty = look it up where it usually is installed.
    pub(crate) total_commander: String,
    /// Copies' speed cap in KiB/s from `[explorer]`; zero is no cap.
    pub(crate) copy_speed_limit_kib: u64,
    /// Which rows the right-click menus show and in what order
    /// (`[context_menu]` in the config).
    pub(crate) context_menu_config: config::ContextMenu,
    /// The mouse is on the zoom menu.
    pub(crate) zoom_menu_hovered: bool,
    /// The header's "open in another program" menu is open.
    pub(crate) open_in_menu: bool,
    /// Whether the recent-folders menu under the header's button is open.
    pub(crate) recent_menu: bool,
    /// The pointer is over the path bar: its hover-only buttons are shown.
    pub(crate) address_bar_hovered: bool,
    /// The address bar's hover folder dropdown and level switcher.
    pub(crate) breadcrumb: super::breadcrumb_nav::BreadcrumbState,
    /// The file `reveal` brought forward and when: it glows for a moment so
    /// the eye finds it among its neighbours (`reveal_glow`).
    pub(crate) reveal_highlight: Option<(String, std::time::Instant)>,
    /// The revealed entry still to be scrolled to, and the grid width the
    /// last scroll aimed with (`None` before any). A tab opened for it has
    /// not measured its grid yet: with no width there is one column, and the
    /// row worked out from it is far past the file. The grid scrolls only
    /// once it has a width, and again whenever the width changes, until a
    /// frame finds the width it aimed with.
    pub(crate) reveal_scroll: Option<(usize, Option<f32>)>,
    /// What changes on disk refresh the listing (`folder_watch`).
    pub(crate) folder_watch: Option<super::folder_watch::FolderWatch>,
    /// The zoom menu's slider knob is being dragged.
    pub(crate) zoom_dragging: bool,
    /// Whether the bar under the listing searches subfolders (Ctrl+F) rather
    /// than filtering the folder on screen.
    pub(crate) quick_recursive: bool,
    /// Each search hit's folder, relative to where the search started.
    pub(crate) hit_folders: std::collections::HashMap<String, String>,
    /// The subfolder search in progress or last finished.
    pub(crate) deep_search: Option<super::quick_search::DeepSearch>,
    /// The bar searches the whole computer ("Everything" mode) when set.
    pub(crate) everything: Option<super::everything::EverythingMode>,
    /// Decoded frames of the GIF playing in the preview, and which one it is.
    pub(crate) gif_cache: Option<(String, Entity<gpui::RetainAllImageCache>)>,
    /// The `[compact]` settings, handed over by the pane group each render.
    pub(crate) compact: nohrs_core::config::Compact,
    /// The top edge's slide, shared with the tab row; the group ticks it.
    pub(crate) top_reveal: Option<std::rc::Rc<crate::compact::Reveal>>,
    /// The other edges' slides, ticked here: sidebar, preview, bottom bar.
    pub(crate) left_reveal: std::rc::Rc<crate::compact::Reveal>,
    pub(crate) right_reveal: std::rc::Rc<crate::compact::Reveal>,
    pub(crate) bottom_reveal: std::rc::Rc<crate::compact::Reveal>,
    /// The address bar's own height, measured as it lays out, for its slide.
    pub(crate) header_height: std::rc::Rc<std::cell::Cell<f32>>,
    /// Which bars come out of compact mode's frame on this frame.
    pub(crate) framed: FramedBars,
}

/// Bars drawn as part of compact mode's frame: with no background or
/// separator line of their own, so the frame's colour, and its rounded
/// corners, show through. Set by the pane's render before the bars render.
#[derive(Clone, Copy, Default)]
pub(crate) struct FramedBars {
    pub header: bool,
    pub sidebar: bool,
    pub preview: bool,
    pub bottom: bool,
}

impl Focusable for ExplorerPane {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PaneEvent> for ExplorerPane {}

impl crate::pane_group::PaneItem for ExplorerPane {
    fn tab_title(&self, cx: &gpui::App) -> String {
        // `\\\` is the list of plugin roots itself: name it as the breadcrumb
        // does instead of showing three backslashes in the tab.
        if self.cwd == super::wfx::ROOTS {
            return nohrs_core::t!("Plugins").to_string();
        }
        if self.show_drive_letter {
            let bytes = self.cwd.as_bytes();
            let rooted = bytes.len() >= 2
                && bytes[1] == b':'
                && (bytes.len() == 2 || (bytes.len() == 3 && matches!(bytes[2], b'\\' | b'/')));
            if rooted {
                return self.cwd[..2].to_uppercase();
            }
        }
        if let Some(name) = self.location_name(cx) {
            return name;
        }
        std::path::Path::new(&self.cwd)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.cwd.clone())
    }

    fn set_split_available(&mut self, available: bool) {
        self.split_available = available;
    }

    fn trim_background(&mut self, cx: &mut gpui::App) {
        self.thumbnails.trim_to_last_frame(cx);
        // A tab another one covers no longer paints its preview, so a viewer
        // plugin's popup must not stay over the listing at its old place.
        self.hide_plugin_preview();
    }

    fn release_holdings(&mut self, cx: &mut gpui::App) {
        self.thumbnails.release_all(cx);
        self.hide_plugin_preview();
    }

    fn set_multi_pane(&mut self, multi: bool) {
        // Called on every render of every pane, with the current layout: only
        // the frame the split appears can step on a side preview. A split
        // pane whose sibling shows the preview keeps its own panel aside but
        // must not stop the plugin the sibling is showing.
        let entered_split = multi && !self.multi_pane;
        self.multi_pane = multi;
        if multi {
            // A split previews in the other pane: its own side panel steps
            // aside, and stays aside when the split closes (the split's state
            // is inherited), until Alt+Q turns it back on.
            if entered_split && self.preview_visible {
                self.hide_plugin_preview();
            }
            self.preview_visible = false;
        }
    }

    fn set_pane_active(&mut self, active: bool) {
        self.pane_active = active;
    }

    fn set_sibling_pane(&mut self, sibling: Option<gpui::Entity<ExplorerPane>>) {
        // Only the split going away clears the other pane's preview, not every
        // render of a pane that never had one: a single pane is told it has no
        // sibling on each frame, and taking that for "the split closed" would
        // shut Space's quick look as soon as it opened.
        if sibling.is_none() && self.sibling_pane.is_some() {
            // The split went away: nothing is previewed on the other side, and
            // a pane that was showing that preview goes back to its listing,
            // with the side panel it had before the preview took the pane.
            if self.preview_full {
                self.preview_visible = self.preview_visible_before;
            }
            self.preview_in_sibling = false;
            self.preview_full = false;
            self.preview_request = None;
            self.quick_look = false;
            self.hide_plugin_preview();
        }
        self.sibling_pane = sibling;
    }

    fn attach_compact(
        &mut self,
        settings: &nohrs_core::config::Compact,
        top: &std::rc::Rc<crate::compact::Reveal>,
    ) {
        if settings.enabled && !self.compact.enabled {
            for reveal in [&self.left_reveal, &self.right_reveal, &self.bottom_reveal] {
                reveal.hide_now();
            }
        }
        if self.compact != *settings {
            self.compact = settings.clone();
        }
        if !self
            .top_reveal
            .as_ref()
            .is_some_and(|mine| std::rc::Rc::ptr_eq(mine, top))
        {
            self.top_reveal = Some(top.clone());
        }
    }
}

impl ExplorerPane {
    /// Builds a self-contained pane, creating the window-bound sub-entities
    /// (listing/preview resizable, search input) and focus handle it owns. Used
    /// by the split-view container, which may hold several independent panes.
    pub fn build(
        search_service: Option<Arc<SearchService>>,
        trash_ledger: TrashLedger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let resizable = cx.new(|_| ResizableState::default());
        let search_input = cx.new(|cx| InputState::new(window, cx));
        Self::new(
            resizable,
            search_input,
            search_service,
            trash_ledger,
            cx.focus_handle(),
        )
    }

    /// Creates a new explorer pane rooted at the current working directory,
    /// wired to the given resizable, search input, and optional search service.
    pub fn new(
        resizable: Entity<ResizableState>,
        search_input: Entity<InputState>,
        search_service: Option<Arc<SearchService>>,
        trash_ledger: TrashLedger,
        focus_handle: FocusHandle,
    ) -> Self {
        Self {
            open_folders_in_new_tab: false,
            cwd: std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| ".".into()),
            history: Vec::new(),
            history_index: 0,
            entries: Vec::new(),
            filtered_entries: Vec::new(),
            loaded: false,
            listing_generation: 0,
            listing_pending: false,
            listing_tasks: Vec::new(),
            listing_wait: super::navigation::LISTING_WAIT,
            reveal_after_listing: None,
            listed_cwd: None,
            directory_expanded: false,
            default_sort_key: SortKey::Name,
            default_sort_asc: true,
            view_folder: None,
            sort_key: SortKey::Name,
            sort_asc: true,
            folder_order: Default::default(),
            applied_ui: None,
            group_by: Default::default(),
            group_runs: Vec::new(),
            show_hidden: false,
            show_quick_access: true,
            fs_roots: Vec::new(),
            fs_roots_loaded: false,
            fs_roots_generation: 0,
            icon_pack: "default".to_string(),
            name_lines: 0,
            scroll_smoothness: nohrs_core::config::Ui::default().scroll_smoothness,
            fixed_header: nohrs_core::config::Ui::default().fixed_header,
            sort_method: nohrs_core::config::Ui::default().sort_method,
            folders_by_name: nohrs_core::config::Ui::default().folders_sort_by_name,
            ignore_list: nohrs_core::config::Ui::default().ignore_list,
            max_column_width: 0.0,
            icon_mode: nohrs_core::config::Ui::default().icon_mode,
            drag_copies: false,
            confirm_permanent_delete: true,
            directory_menu_position: nohrs_core::config::Ui::default().directory_menu_position,
            row_height: nohrs_core::config::ListRowHeight::default().row_height(),
            zebra_rows: false,
            selection_outline: false,
            hover_highlight: crate::moving_highlight::MovingHighlight::shared(true),
            double_click_empty: config::DoubleClickEmpty::None,
            open_with: config::OpenWith::default(),
            show_sync_status: false,
            show_vcs_status: false,
            vcs_status: None,
            sync_states: std::collections::HashMap::new(),
            status_tasks: Vec::new(),
            status_generation: 0,
            smooth_scroll: None,
            listing_extent: Default::default(),
            search_query: String::new(),
            search_visible: false,
            search_input,
            new_folder_dialog: None,
            command_palette: None,
            recycle_bin: Default::default(),
            shelf: Default::default(),
            organize: None,
            embedded_preview: None,
            resizable,
            list: None,
            subs: Vec::new(),
            preview_path: None,
            preview_text: None,
            selection: std::collections::HashSet::new(),
            selection_anchor: None,
            active_path: None,
            virtual_scroll_handle: VirtualListScrollHandle::new(),
            item_sizes: Rc::new(Vec::new()),
            col_name_width: config::COL_NAME_WIDTH,
            col_type_width: config::COL_TYPE_WIDTH,
            col_size_width: config::COL_SIZE_WIDTH,
            col_modified_width: config::COL_MODIFIED_WIDTH,
            col_path_width: 0.0,
            col_action_width: config::COL_ACTION_WIDTH,
            hidden_column_widths: [0.0, 0.0, 0.0, 0.0, config::COL_PATH_WIDTH],
            property_columns: Vec::new(),
            property_values: std::collections::HashMap::new(),
            property_pending: std::collections::HashSet::new(),
            plugin_columns: Vec::new(),
            plugin_values: std::collections::HashMap::new(),
            plugin_pending: std::collections::HashSet::new(),
            plugin_slow_pending: std::collections::HashSet::new(),
            plugin_sort: None,
            resizing_column: None,
            focus_handle,
            focus_requested: false,
            last_click_info: None,
            view_mode: ViewMode::List,
            columns_mode: false,
            columns: super::columns_view::Model::default(),
            // Hidden by default; the root pane is revealed by `ExplorerPage::new`,
            // split-created panes stay collapsed (issue #164, §2).
            sidebar_visible: false,
            show_drive_letter: true,
            sidebar: Default::default(),

            // Search
            search_service,
            search_scope: SearchScope::Home,
            search_type: SearchType::All,
            match_case: false,
            match_whole_word: false,
            use_regex: false,
            search_results: None,
            is_performing_search: false,
            search_generation: 0,
            expanded_search_files: std::collections::HashSet::new(),
            preview_editor: None,
            preview_image_path: None,
            preview_markdown: None,
            preview_message: None,
            preview_picture: None,
            preview_caption: None,
            preview_editing: false,
            preview_dirty: false,
            preview_saveable: false,
            preview_crlf: false,
            preview_editor_changes: None,
            preview_listing: None,
            preview_pdf: None,
            preview_media: None,
            media_volume: 1.0,
            preview_selection_pending: false,
            preview_follow: None,
            preview_follow_delay: super::preview::PREVIEW_FOLLOW_DELAY,
            preview_load: None,
            preview_plugin: None,
            preview_opening: false,
            preview_plugin_stale: false,
            preview_plugin_watch: None,
            preview_slot_bounds: super::plugin_slot::BoundsSink::new(),
            dock_drag: None,
            columns_bounds: Default::default(),
            split_available: false,
            multi_pane: false,
            pane_active: false,
            terminal_shown: false,
            preview_pdf_bounds: Default::default(),
            preview_sharp: None,
            preview_model: None,
            preview_back: Vec::new(),
            preview_zoom: 1.0,
            preview_listing_zoom: 1.0,
            preview_scroll: gpui::ScrollHandle::new(),
            preview_width: Default::default(),
            preview_pan: None,
            media_muted: false,
            status_message: None,
            trash_ledger,
            renaming: None,
            path_edit: None,
            drag_candidate: None,
            preview_drag: None,
            marquee: None,
            hit_boxes: Default::default(),
            paste_plan: None,
            transfer: None,
            zoom: 0.0,
            zoom_target: 0.0,
            zoom_tick: None,
            name_layouts: std::collections::HashMap::new(),
            rows_generation: 0,
            grid_layout: None,
            list_layout: None,
            last_grid_zoom: super::zoom::DEFAULT_GRID,
            grid_columns: 1,
            grid_width: 0.0,
            grid_scroll_handle: VirtualListScrollHandle::new(),
            preview_listing_scroll: VirtualListScrollHandle::new(),
            compact_scroll_handle: VirtualListScrollHandle::new(),
            compact_height: 400.0,
            compact_rows: 1,
            tree: Default::default(),
            filter_bar_visible: false,
            kind_filter: Default::default(),
            name_filter: String::new(),
            name_filter_input: None,
            thumbnails: Default::default(),
            waveforms: Default::default(),
            audio_waveforms: false,
            preview_autoplay: false,
            hover_audio: None,
            hover_audio_enabled: true,
            hover_audio_delay_ms: 400,
            context_menu: None,
            preview_visible: true,
            quick_look: false,
            preview_in_sibling: false,
            sibling_pane: None,
            preview_full: false,
            preview_request: None,
            preview_visible_before: true,
            zoom_menu_open: false,
            zoom_menu_flash: None,
            workspace: None,
            space: None,
            space_map_style: config::SpaceMap::default(),
            archive_tool: config::ArchiveTool::default(),
            organize_rules: Vec::new(),
            total_commander: String::new(),
            copy_speed_limit_kib: 0,
            context_menu_config: config::ContextMenu::default(),
            zoom_menu_hovered: false,
            open_in_menu: false,
            recent_menu: false,
            address_bar_hovered: false,
            breadcrumb: Default::default(),
            reveal_highlight: None,
            reveal_scroll: None,
            folder_watch: None,
            zoom_dragging: false,
            quick_recursive: false,
            deep_search: None,
            everything: None,
            hit_folders: Default::default(),
            gif_cache: None,
            compact: Default::default(),
            top_reveal: None,
            left_reveal: Default::default(),
            right_reveal: Default::default(),
            bottom_reveal: Default::default(),
            header_height: std::rc::Rc::new(std::cell::Cell::new(52.0)),
            framed: FramedBars::default(),
        }
    }

    pub(crate) fn set_status(&mut self, level: StatusLevel, text: impl Into<String>) {
        self.status_message = Some(StatusMessage {
            text: text.into(),
            level,
        });
    }

    pub(crate) fn clear_status(&mut self) {
        self.status_message = None;
    }

    /// Toggles the left quick-access sidebar (issue #164, §2). Mirrors the
    /// `toggle_search` open/close pattern.
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        // The window opens with the sidebar as it was left.
        super::view::panels::save_layout("sidebar_visible", self.sidebar_visible.to_string(), cx);
        cx.notify();
    }

    /// Returns the current status text and what it is reporting, for rendering
    /// in the footer status bar.
    pub fn status_for_footer(&self) -> Option<(String, StatusLevel)> {
        self.status_message
            .as_ref()
            .map(|status| (status.text.clone(), status.level))
    }

    pub(crate) fn set_search_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        if self.search_scope != scope {
            self.search_scope = scope;
            cx.notify();
        }
    }

    pub(crate) fn toggle_match_case(&mut self, cx: &mut Context<Self>) {
        self.match_case = !self.match_case;
        cx.notify();
    }

    pub(crate) fn toggle_match_whole_word(&mut self, cx: &mut Context<Self>) {
        self.match_whole_word = !self.match_whole_word;
        cx.notify();
    }

    pub(crate) fn toggle_use_regex(&mut self, cx: &mut Context<Self>) {
        self.use_regex = !self.use_regex;
        cx.notify();
    }

    pub(crate) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        // The columns view is a mode of its own, not a zoom level.
        self.leave_columns_view();
        // Against where the glide is headed, not the view on screen: choosing
        // List again while a glide to Grid is still in List would otherwise
        // be ignored, and the glide would carry on to Grid.
        if super::zoom::view_mode(self.zoom_target) != mode {
            let zoom = match mode {
                ViewMode::List => 0.0,
                ViewMode::Tree => super::zoom::TREE,
                ViewMode::Compact => super::zoom::LIST_MAX,
                ViewMode::Grid => self.last_grid_zoom,
            };
            self.zoom_to(zoom, cx);
        }
    }

    /// Switches views without passing through the intermediate zoom modes.
    pub(crate) fn set_view_mode_immediately(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.leave_columns_view();
        let zoom = match mode {
            ViewMode::List => 0.0,
            ViewMode::Tree => super::zoom::TREE,
            ViewMode::Compact => super::zoom::LIST_MAX,
            ViewMode::Grid => self.last_grid_zoom,
        };
        self.zoom_target = zoom;
        self.zoom_tick = None;
        self.apply_zoom(zoom, cx);
        self.remember_folder_view(cx);
    }

    /// The image cache the preview draws `path` from.
    ///
    /// Only the previewed GIF plays; the grid shows stills. GPUI decodes every
    /// frame at full size and keeps them, so the cache is replaced when the
    /// preview moves to another file, which releases the last one's frames.
    pub(crate) fn preview_image_cache(
        &mut self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Entity<gpui::RetainAllImageCache> {
        match &self.gif_cache {
            Some((held, cache)) if held == path => cache.clone(),
            _ => {
                let cache = gpui::RetainAllImageCache::new(cx);
                self.gif_cache = Some((path.to_string(), cache.clone()));
                cache
            }
        }
    }

    /// Shows or hides the filter bar. Hiding it also drops its filters, so a
    /// listing never stays narrowed by something no longer on screen.
    pub(crate) fn toggle_filter_bar(&mut self, cx: &mut Context<Self>) {
        self.filter_bar_visible = !self.filter_bar_visible;
        if !self.filter_bar_visible {
            self.kind_filter = Default::default();
            self.name_filter.clear();
            self.name_filter_input = None;
        }
        self.apply_filter();
        cx.notify();
    }

    /// Narrows the listing to one kind of entry.
    pub(crate) fn set_kind_filter(
        &mut self,
        kind: super::filter::KindFilter,
        cx: &mut Context<Self>,
    ) {
        if self.kind_filter != kind {
            self.kind_filter = kind;
            self.apply_filter();
            cx.notify();
        }
    }

    /// Drops the name pattern on leaving a folder: it was typed for that
    /// folder's names. The kind filter is a way of browsing and carries over.
    pub(crate) fn clear_name_filter(&mut self) {
        self.name_filter.clear();
        self.name_filter_input = None;
    }

    /// Whether the filter bar is narrowing the listing at all.
    pub(crate) fn is_filtering(&self) -> bool {
        self.kind_filter != Default::default() || !self.name_filter.trim().is_empty()
    }

    /// Selects the entry at `path` and scrolls it into view. A filter hiding
    /// it is dropped first: the entry was asked for by name.
    pub(crate) fn reveal(&mut self, path: &str) {
        if self.listing_pending {
            self.reveal_after_listing = Some(path.to_owned());
            return;
        }
        let find = |pane: &Self| {
            pane.filtered_entries
                .iter()
                .position(|entry| super::same_path(&entry.path, path))
        };
        let index = match find(self) {
            Some(index) => Some(index),
            None if self.is_filtering() => {
                self.kind_filter = Default::default();
                self.clear_name_filter();
                self.apply_filter();
                find(self)
            }
            None => None,
        };
        let Some(index) = index else {
            return;
        };
        self.select_single(index);
        self.reveal_highlight = Some((path.to_owned(), std::time::Instant::now()));
        // Previewed on the next frame, which has the window that opening a
        // preview needs: a file another program sent was selected with the
        // preview still on whatever it showed before.
        self.preview_selection_pending = true;
        self.reveal_scroll = Some((index, None));
        self.scroll_entry_into_view(index);
    }

    /// Scrolls entry `index` to the middle of the listing, in any view.
    pub(crate) fn scroll_entry_into_view(&mut self, index: usize) {
        let (list_row, grid_row) = self.visual_rows_of(index);
        match self.view_mode {
            ViewMode::List | ViewMode::Tree => self
                .virtual_scroll_handle
                .scroll_to_item(list_row, gpui::ScrollStrategy::Center),
            ViewMode::Compact => self.compact_scroll_handle.scroll_to_item(
                index / self.compact_rows.max(1),
                gpui::ScrollStrategy::Center,
            ),
            ViewMode::Grid => self
                .grid_scroll_handle
                .scroll_to_item(grid_row, gpui::ScrollStrategy::Center),
        }
    }

    /// How many entries Up/Down move by: a whole row of tiles in the grid.
    pub(crate) fn row_stride(&self) -> isize {
        match self.view_mode {
            ViewMode::List | ViewMode::Tree | ViewMode::Compact => 1,
            ViewMode::Grid => self.grid_columns.max(1) as isize,
        }
    }

    /// Sets the listing zoom at once, with no glide: for the slider, which
    /// the hand is already moving smoothly.
    pub(crate) fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(0.0, 1.0);
        self.zoom_target = zoom;
        self.zoom_tick = None;
        self.apply_zoom(zoom, cx);
        self.remember_folder_view(cx);
    }

    /// Glides the listing zoom to `target` over the next frames.
    pub(crate) fn zoom_to(&mut self, target: f32, cx: &mut Context<Self>) {
        let target = target.clamp(0.0, 1.0);
        if target != self.zoom_target {
            self.zoom_target = target;
            self.remember_folder_view(cx);
            cx.notify();
        }
    }

    /// Advances the glide toward `zoom_target`, asking for another frame
    /// while it is not there. Called on every render of the pane.
    pub(crate) fn tick_zoom(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        // How long the glide takes to cover about two thirds of the way: the
        // rest eases out, so a burst of wheel notches reads as one movement.
        const TIME_CONSTANT: f32 = 0.07;
        let remaining = self.zoom_target - self.zoom;
        if remaining.abs() < 0.0005 {
            self.zoom_tick = None;
            if remaining != 0.0 {
                self.apply_zoom(self.zoom_target, cx);
            }
            return;
        }
        let now = std::time::Instant::now();
        // The first frame of a glide has no elapsed time to go by; a 60 Hz
        // frame's worth starts it moving at once.
        let elapsed = self
            .zoom_tick
            .map_or(1.0 / 60.0, |last| now.duration_since(last).as_secs_f32())
            .min(0.1);
        self.zoom_tick = Some(now);
        let advanced = 1.0 - (-elapsed / TIME_CONSTANT).exp();
        self.apply_zoom(self.zoom + remaining * advanced, cx);
        window.request_animation_frame();
    }

    // Shows `zoom`, switching between the list and the grid when it crosses
    // the threshold between them.
    fn apply_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if zoom == self.zoom {
            return;
        }
        self.zoom = zoom;
        let previous = self.view_mode;
        self.view_mode = super::zoom::view_mode(zoom);
        if self.view_mode == ViewMode::Grid {
            self.last_grid_zoom = zoom;
        }
        // The Tree view's rows are the listing with open folders spliced in,
        // so entering or leaving it rebuilds them.
        if (previous == ViewMode::Tree) != (self.view_mode == ViewMode::Tree) {
            self.apply_filter();
        }
        cx.notify();
    }

    pub(crate) fn record_click(&mut self, row: usize, click_count: usize) {
        self.last_click_info = Some(LastClickInfo {
            row,
            timestamp: Instant::now(),
            click_count,
        });
    }

    /// Path of the entry shown at row `ix`, if there is one.
    fn path_at(&self, ix: usize) -> Option<&str> {
        self.filtered_entries
            .get(ix)
            .map(|entry| entry.path.as_str())
    }

    /// Row currently showing `path`, if it is visible.
    fn row_of(&self, path: &str) -> Option<usize> {
        self.filtered_entries
            .iter()
            .position(|entry| entry.path == path)
    }

    /// Returns whether the row at `ix` (an index into `filtered_entries`) is
    /// part of the current selection.
    pub fn is_selected(&self, ix: usize) -> bool {
        self.path_at(ix)
            .is_some_and(|path| self.selection.contains(path))
    }

    /// Row of the active/primary entry, if it is visible.
    pub fn active_row(&self) -> Option<usize> {
        self.active_path
            .as_deref()
            .and_then(|path| self.row_of(path))
    }

    /// Replaces the selection with the single row `ix`, making it both the
    /// anchor and the active row (a plain click or arrow-key move).
    pub(crate) fn select_single(&mut self, ix: usize) {
        let Some(path) = self.path_at(ix).map(str::to_string) else {
            return;
        };
        self.selection.clear();
        self.selection.insert(path.clone());
        self.selection_anchor = Some(path.clone());
        self.active_path = Some(path);
    }

    /// Toggles row `ix` in the selection (Cmd/Ctrl+click) and re-anchors there.
    pub(crate) fn toggle_select(&mut self, ix: usize) {
        let Some(path) = self.path_at(ix).map(str::to_string) else {
            return;
        };
        if !self.selection.remove(&path) {
            self.selection.insert(path.clone());
        }
        self.selection_anchor = Some(path.clone());
        self.active_path = Some(path);
    }

    /// Selects the contiguous range between the current anchor and `ix`
    /// (Shift+click / Shift+arrow). Falls back to a single selection when there
    /// is no anchor yet, or when the anchored entry is no longer visible.
    pub(crate) fn select_range_to(&mut self, ix: usize) {
        let anchor = match self
            .selection_anchor
            .as_deref()
            .and_then(|a| self.row_of(a))
        {
            Some(anchor) => anchor,
            None => {
                self.select_single(ix);
                return;
            }
        };
        let (low, high) = if anchor <= ix {
            (anchor, ix)
        } else {
            (ix, anchor)
        };
        let range = (low..=high)
            .filter_map(|row| self.path_at(row).map(str::to_string))
            .collect();
        self.selection = range;
        self.active_path = self.path_at(ix).map(str::to_string);
    }

    /// Selects every visible row.
    pub(crate) fn select_all(&mut self) {
        self.selection = self
            .filtered_entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        self.selection_anchor = self.path_at(0).map(str::to_string);
        self.active_path = self
            .filtered_entries
            .len()
            .checked_sub(1)
            .and_then(|last| self.path_at(last))
            .map(str::to_string);
    }

    /// Clears the selection, anchor, and active row.
    pub(crate) fn clear_selection(&mut self) {
        self.selection.clear();
        self.selection_anchor = None;
        self.active_path = None;
    }

    // Drops selected, anchored, and active paths that the visible rows no longer
    // hold, so a hidden or deleted entry cannot be acted on and cannot come back
    // selected if something later takes its path.
    pub(crate) fn prune_selection(&mut self) {
        let visible: std::collections::HashSet<&str> = self
            .filtered_entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        self.selection
            .retain(|path| visible.contains(path.as_str()));
        let still_visible =
            |path: &Option<String>| path.as_deref().is_some_and(|path| visible.contains(path));
        if !still_visible(&self.selection_anchor) {
            self.selection_anchor = None;
        }
        if !still_visible(&self.active_path) {
            self.active_path = None;
        }
    }

    /// Selects the first row when none is, as the standalone search window
    /// does with its results: a filter or a search narrows the list to what
    /// was asked for, and Enter and the other keys need something to act on.
    /// A selection already on screen is left alone.
    pub(crate) fn select_first_result(&mut self) {
        if self.active_path.is_some() || !self.selection.is_empty() {
            return;
        }
        self.select_single(0);
        self.scroll_entry_into_view(0);
    }

    /// Moves the active row by `delta` rows, clamped to the visible range. With
    /// `extend` (Shift held) the selection grows from the anchor; otherwise the
    /// moved-to row becomes the sole selection. Selecting from an empty state
    /// lands on the first row.
    pub(crate) fn move_active(&mut self, delta: isize, extend: bool) {
        let len = self.filtered_entries.len();
        if len == 0 {
            return;
        }
        let next = match self.active_row() {
            Some(current) => (current as isize + delta).clamp(0, len as isize - 1) as usize,
            None => 0,
        };
        if extend {
            self.select_range_to(next);
        } else {
            self.select_single(next);
        }
        if self.view_mode == ViewMode::Grid {
            let (_, row) = self.visual_rows_of(next);
            self.grid_scroll_handle
                .scroll_to_item(row, gpui::ScrollStrategy::Center);
        }
        if self.view_mode == ViewMode::Compact {
            self.compact_scroll_handle.scroll_to_item(
                next / self.compact_rows.max(1),
                gpui::ScrollStrategy::Center,
            );
        }
    }

    /// Paths of the currently selected rows, in row order. Used by file
    /// operations and drag-and-drop.
    pub fn selected_paths(&self) -> Vec<String> {
        self.filtered_entries
            .iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub(crate) fn update_item_sizes(&mut self) {
        self.rows_generation += 1;
        let total_width = self.total_table_width();

        let sizes = self
            .filtered_entries
            .iter()
            .map(|entry| {
                // Check if there are match snippets for this file AND it's expanded
                let is_expanded = self.expanded_search_files.contains(&entry.path);
                let snippet_count = if is_expanded {
                    self.search_results
                        .as_ref()
                        .and_then(|results| {
                            results
                                .iter()
                                .find(|r| r.path == entry.path)
                                .map(|r| r.matches.len().min(config::MAX_SNIPPETS))
                        })
                        .unwrap_or(0)
                } else {
                    0
                };
                let total_height =
                    self.row_height + (snippet_count as f32 * config::SNIPPET_ROW_HEIGHT);
                size(px(total_width), px(total_height))
            })
            .collect();
        self.item_sizes = Rc::new(sizes);
    }

    pub(crate) fn total_table_width(&self) -> f32 {
        self.col_name_width
            + self.col_type_width
            + self.col_size_width
            + self.col_modified_width
            + self.col_path_width
            + super::property_column::WIDTH * self.property_columns.len() as f32
            + super::plugin_column::WIDTH * self.plugin_columns.len() as f32
            + self.col_action_width
            + config::TABLE_HORIZONTAL_PADDING
    }

    pub(crate) fn listing_table_width(&self) -> f32 {
        self.total_table_width()
    }

    /// Rebuilds the rows on screen from `entries`, sorted. `entries` itself
    /// is never sorted: only counts are read from it, and sorting it first
    /// sorted every folder twice.
    pub(crate) fn apply_filter(&mut self) {
        // The selection is addressed by path, so rebuilding the visible rows
        // keeps it: sorting or filtering no longer throws away what the user
        // picked. `prune_selection` below drops whatever is no longer visible.

        // When explicit search results are displayed, `filtered_entries` is owned
        // by the search path; only refresh row sizes here.
        if self.search_results.is_some() {
            self.prune_selection();
            self.update_item_sizes();
            return;
        }

        let show_hidden = self.show_hidden;
        let kind_filter = self.kind_filter;
        let name_filter = super::filter::NameMatcher::new(&self.name_filter);
        let ignored = self.ignore_list.clone();
        let visible = self
            .entries
            .iter()
            .filter(move |entry| show_hidden || !is_hidden(&entry.name))
            // The ignore list's names and globs are hidden whatever the hidden
            // files setting says: they are the system's own bookkeeping.
            .filter(move |entry| !config::name_is_ignored(&ignored, &entry.name))
            .filter(move |entry| kind_filter.matches(entry))
            .filter(move |entry| name_filter.matches(&entry.name));

        if self.search_query.is_empty() {
            self.filtered_entries = visible.cloned().collect();
        } else {
            // The quick search reads names the way the filter bar does, so a
            // Chinese name can be typed in pinyin initials (`wjj` finds
            // 文件夹).
            let query = super::filter::NameMatcher::new(&self.search_query);
            self.filtered_entries = visible
                .filter(|entry| query.matches(&entry.name))
                .cloned()
                .collect();
        }

        entries::sort_entries_with(
            &mut self.filtered_entries,
            entries::SortSettings {
                key: self.sort_key,
                ascending: self.sort_asc,
                folders: self.folder_order,
                method: self.sort_method,
                folders_by_name: self.folders_by_name,
            },
        );
        let plugin_sort = self.plugin_sort;
        if let Some((column, ascending)) = plugin_sort {
            super::plugin_column::sort_entries(
                &mut self.filtered_entries,
                column,
                ascending,
                self.folder_order,
                &self.plugin_values,
            );
        }
        if self.view_mode == ViewMode::Tree {
            // Groups would pull a folder's children away from it.
            self.group_runs.clear();
            self.splice_tree();
        } else {
            self.group_runs = super::grouping::group_entries(
                &mut self.filtered_entries,
                self.group_by,
                &super::grouping::Clock::now(),
            );
        }
        self.prune_selection();
        self.sync_columns_root();
        self.update_item_sizes();
    }

    /// The group runs, when they describe the entries on screen. Search
    /// results and a folder being read replace `filtered_entries` without
    /// grouping it, so runs that no longer add up to it are ignored rather
    /// than drawn over the wrong rows.
    pub(crate) fn groups(&self) -> &[super::grouping::Group] {
        let covered: usize = self.group_runs.iter().map(|group| group.len).sum();
        if self.search_results.is_none() && covered == self.filtered_entries.len() {
            &self.group_runs
        } else {
            &[]
        }
    }

    /// Groups the listing by `by`, keeping the sort inside each group.
    pub(crate) fn set_group_by(&mut self, by: super::grouping::GroupBy) {
        self.group_by = by;
        self.apply_filter();
    }

    /// Whether the list view shows the ".." row: only for a real folder, and
    /// not while a filter or a search narrows the entries (the parent of a
    /// result set is not a place to go).
    pub(crate) fn has_parent_row(&self) -> bool {
        self.search_query.is_empty()
            && self.search_results.is_none()
            && crate::explorer::navigation::parent_location(&self.cwd).is_some()
    }

    /// The list row that shows entry `index`, once group headers are taken
    /// into account, and the grid row that shows it. A fixed column header is
    /// not one of the scrolling rows, so it does not shift them.
    pub(crate) fn visual_rows_of(&self, index: usize) -> (usize, usize) {
        let groups = self.groups();
        let header = usize::from(!self.fixed_header);
        let list = super::grouping::list_rows_with_parent(
            groups,
            self.filtered_entries.len(),
            self.has_parent_row(),
        )
        .iter()
        .position(|row| *row == super::grouping::ListRow::Entry(index))
        .map_or(index + header, |row| row + header);
        let grid = super::grouping::grid_rows(groups, self.filtered_entries.len(), self.grid_columns)
            .iter()
            .position(|row| matches!(row, super::grouping::GridRow::Tiles { first, end } if (*first..*end).contains(&index)))
            .unwrap_or(index / self.grid_columns.max(1));
        (list, grid)
    }

    /// Apply the `[ui]` config section to this open view, re-sorting and
    /// re-filtering when anything changed. Used both at startup and on hot
    /// reload (config.md §5). Note: `icon_pack` is stored for the row renderer to
    /// consult; there is no icon cache to invalidate yet.
    pub fn apply_config_ui(&mut self, ui: &config::Ui, cx: &mut Context<Self>) {
        let previous = self.applied_ui.replace(ui.clone());
        self.default_sort_key = sort_key_from_config(ui.default_sort);
        self.default_sort_asc = !ui.default_sort_descending;
        let mut changed = false;
        let sort_changed_in_file = previous.as_ref().is_none_or(|previous| {
            (previous.default_sort, previous.default_sort_descending)
                != (ui.default_sort, ui.default_sort_descending)
        });
        // A folder whose sort was chosen keeps it, as in Explorer; the new
        // default reaches every folder still on the default, this one too.
        let remembered = self
            .view_folder
            .is_some()
            .then(|| super::folder_views::FolderViews::get(&self.cwd, cx))
            .flatten()
            .is_some();
        if sort_changed_in_file
            && !remembered
            && (self.sort_key, self.sort_asc) != (self.default_sort_key, self.default_sort_asc)
        {
            self.sort_key = self.default_sort_key;
            self.sort_asc = self.default_sort_asc;
            self.plugin_sort = None;
            changed = true;
        }
        if self.show_hidden != ui.show_hidden {
            self.show_hidden = ui.show_hidden;
            changed = true;
        }
        // The property columns are a different width and different values; what
        // was read for the old set means nothing for the new one.
        let mut property_columns: Vec<String> = ui
            .property_columns
            .iter()
            .map(|column| column.trim().to_string())
            .filter(|column| !column.is_empty())
            .collect();
        if property_columns.is_empty() {
            let single = ui.property_column.trim();
            if !single.is_empty() {
                property_columns.push(single.to_string());
            }
        }
        if self.property_columns != property_columns {
            self.property_columns = property_columns;
            self.property_values.clear();
            self.property_pending.clear();
            self.update_item_sizes();
            changed = true;
        }
        // Same for the plugin columns: a different set is different values,
        // and a sort key naming a column that is gone falls back to the
        // listing's own.
        let plugin_columns = super::plugin_column::parse(&ui.plugin_columns);
        if self.plugin_columns != plugin_columns {
            self.plugin_columns = plugin_columns;
            self.plugin_values.clear();
            self.plugin_pending.clear();
            self.plugin_slow_pending.clear();
            if self
                .plugin_sort
                .is_some_and(|(column, _)| column >= self.plugin_columns.len())
            {
                self.plugin_sort = None;
            }
            self.update_item_sizes();
            changed = true;
        }
        if self.show_quick_access != ui.show_quick_access {
            self.show_quick_access = ui.show_quick_access;
            changed = true;
        }
        if self.icon_pack != ui.icon_pack {
            self.icon_pack = ui.icon_pack.clone();
            changed = true;
        }
        self.scroll_smoothness = ui.scroll_smoothness;
        // The header is either one of the scrolling rows or above them, so the
        // rows' layout and their hit boxes are rebuilt around the choice.
        if self.fixed_header != ui.fixed_header {
            self.fixed_header = ui.fixed_header;
            self.rows_generation += 1;
            cx.notify();
        }
        // A different collation, or folders keeping their own order, re-sorts
        // what is on screen.
        let order_changed =
            self.sort_method != ui.sort_method || self.folders_by_name != ui.folders_sort_by_name;
        self.sort_method = ui.sort_method;
        self.folders_by_name = ui.folders_sort_by_name;
        if order_changed {
            changed = true;
        }
        // A new ignore list re-filters the folder on screen.
        if self.ignore_list != ui.ignore_list {
            self.ignore_list = ui.ignore_list.clone();
            changed = true;
        }
        // A narrower cap pulls the columns made wider than it back in.
        let max_column_width = ui.max_column_width as f32;
        if self.max_column_width != max_column_width {
            self.max_column_width = max_column_width;
            if max_column_width > 0.0 {
                let mut clamped = false;
                for width in [
                    &mut self.col_name_width,
                    &mut self.col_type_width,
                    &mut self.col_size_width,
                    &mut self.col_modified_width,
                    &mut self.col_path_width,
                ] {
                    if *width > max_column_width {
                        *width = max_column_width;
                        clamped = true;
                    }
                }
                if clamped {
                    self.update_item_sizes();
                }
                cx.notify();
            }
        }
        if self.icon_mode != ui.icon_mode {
            self.icon_mode = ui.icon_mode;
            cx.notify();
        }
        self.drag_copies = ui.drag_copies;
        self.confirm_permanent_delete = ui.confirm_permanent_delete;
        self.directory_menu_position = ui.directory_menu_position;
        // The row height is part of the rows' size table, so a change re-measures
        // them; the rest are read while rendering.
        let row_height = ui.list_row_height.row_height();
        if self.row_height != row_height {
            self.row_height = row_height;
            self.update_item_sizes();
            cx.notify();
        }
        self.zebra_rows = ui.zebra_rows;
        self.selection_outline = ui.selection_outline;
        self.double_click_empty = ui.double_click_empty;
        let status_changed = (self.show_sync_status, self.show_vcs_status)
            != (ui.show_sync_status, ui.show_vcs_status);
        self.show_sync_status = ui.show_sync_status;
        self.show_vcs_status = ui.show_vcs_status;
        if status_changed {
            self.refresh_status(false, cx);
        }
        self.preview_autoplay = ui.preview_autoplay;
        self.hover_audio_delay_ms = ui.hover_audio_delay_ms;
        if self.hover_audio_enabled != ui.hover_audio {
            self.hover_audio_enabled = ui.hover_audio;
            self.end_hover_audio();
            cx.notify();
        }
        if self.audio_waveforms != ui.audio_waveforms {
            self.audio_waveforms = ui.audio_waveforms;
            cx.notify();
        }
        if self.name_lines != ui.name_lines {
            self.name_lines = ui.name_lines;
            // Every tile row's height follows its longest name.
            self.rows_generation += 1;
            cx.notify();
        }
        if changed {
            self.apply_filter();
            cx.notify();
        }
    }

    /// The configured filename colour, if a rule matches this entry.
    pub fn file_type_color(&self, file_name: &str) -> Option<u32> {
        self.applied_ui.as_ref()?.file_type_color(file_name)
    }

    /// The colour the listing paints a file's name with: its type's colour,
    /// from the user's rules first and the built-in palette after them.
    /// `None` for folders and links, whose names stay in the plain text
    /// colour.
    pub(crate) fn file_name_color(&self, name: &str, kind: &str) -> Option<u32> {
        if kind != "file" {
            return None;
        }
        super::type_style::TypeStyle::name_color(name, kind, self.file_type_color(name))
    }

    /// Reads the version-control and cloud state of what is on screen and
    /// keeps the answers for the rows to draw.
    ///
    /// Off the foreground thread: a `git status` walks the checkout and the
    /// cloud state stats every entry. Called after each folder read (an edit,
    /// a paste or a delete changes what the badges must say) and when the
    /// settings that show them change. `keep_until_answer` leaves the previous
    /// badges on screen while the new scan runs, so the refresh the disk
    /// watcher fires after a save does not blink them out.
    pub(crate) fn refresh_status(&mut self, keep_until_answer: bool, cx: &mut Context<Self>) {
        // A new scan makes any answer still on its way obsolete.
        self.status_generation += 1;
        self.status_tasks.clear();
        let want_vcs = self.show_vcs_status;
        let want_sync = self.show_sync_status;
        // This PC and the like have no filesystem path to scan.
        let folder = std::path::Path::new(&self.cwd);
        if (!want_vcs && !want_sync) || !folder.is_dir() {
            self.vcs_status = None;
            self.sync_states.clear();
            cx.notify();
            return;
        }
        let generation = self.status_generation;
        let cwd = self.cwd.clone();
        let paths: Vec<String> = self
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        if !keep_until_answer {
            self.vcs_status = None;
            self.sync_states.clear();
            cx.notify();
        }
        let work = cx.background_spawn(async move {
            let vcs = want_vcs
                .then(|| super::status::scan(std::path::Path::new(&cwd)))
                .flatten();
            let sync = if want_sync {
                super::status::scan_sync(&paths)
            } else {
                std::collections::HashMap::new()
            };
            (vcs, sync)
        });
        let task = cx.spawn(async move |this, cx| {
            let (vcs, sync) = work.await;
            this.update(cx, |pane, cx| {
                if pane.status_generation == generation {
                    pane.vcs_status = vcs;
                    pane.sync_states = sync;
                    cx.notify();
                }
            })
            .ok();
        });
        self.status_tasks = vec![task];
    }

    /// The Git/SVN state of `path`, while its badge is being drawn.
    pub(crate) fn vcs_state(&self, path: &str) -> Option<super::status::VcsState> {
        if !self.show_vcs_status {
            return None;
        }
        self.vcs_status.as_ref()?.state_of(path)
    }

    /// The cloud state of `path`, while its badge is being drawn.
    pub(crate) fn sync_state(&self, path: &str) -> Option<super::status::SyncState> {
        if !self.show_sync_status {
            return None;
        }
        let key = super::status::normalize(path);
        self.sync_states.get(&key).copied()
    }

    /// Sorts by `key` in the given direction, as the context menu chooses it.
    pub(crate) fn set_sort(&mut self, key: SortKey, ascending: bool, cx: &mut Context<Self>) {
        self.sort_key = key;
        self.sort_asc = ascending;
        self.plugin_sort = None;
        self.apply_filter();
        self.remember_folder_view(cx);
    }

    pub(crate) fn set_sort_key(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.plugin_sort = None;
        if self.sort_key == key {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_key = key;
            self.sort_asc = true;
        }
        self.apply_filter();
        self.remember_folder_view(cx);
    }

    /// Sorts the listing by one of its plugin columns; clicking the same
    /// heading again turns the direction round. The values are read in the
    /// background; until they arrive (and for rows whose value is not in yet)
    /// the rows keep the listing's own order and move as answers come.
    pub(crate) fn set_plugin_sort(&mut self, column: usize, cx: &mut Context<Self>) {
        if column >= self.plugin_columns.len() {
            return;
        }
        self.plugin_sort = match self.plugin_sort {
            Some((current, ascending)) if current == column => Some((column, !ascending)),
            _ => Some((column, true)),
        };
        self.apply_filter();
        cx.notify();
    }

    /// Puts the rows in plugin order again once more values arrived. The rows
    /// themselves are the same, so the selection and the columns view stay.
    pub(crate) fn resort_by_plugin_column(&mut self, cx: &mut Context<Self>) {
        if self.search_results.is_some() {
            return;
        }
        let Some((column, ascending)) = self.plugin_sort else {
            return;
        };
        entries::sort_entries_with(
            &mut self.filtered_entries,
            entries::SortSettings {
                key: self.sort_key,
                ascending: self.sort_asc,
                folders: self.folder_order,
                method: self.sort_method,
                folders_by_name: self.folders_by_name,
            },
        );
        super::plugin_column::sort_entries(
            &mut self.filtered_entries,
            column,
            ascending,
            self.folder_order,
            &self.plugin_values,
        );
        if self.view_mode == ViewMode::Tree {
            self.group_runs.clear();
            self.splice_tree();
        } else {
            self.group_runs = super::grouping::group_entries(
                &mut self.filtered_entries,
                self.group_by,
                &super::grouping::Clock::now(),
            );
        }
        self.prune_selection();
        self.sync_columns_root();
        self.update_item_sizes();
        cx.notify();
    }

    /// Applies the `[space_map]` config section: how the treemap colours its
    /// tiles. The mosaic keeps its layout, not its palette, so the next frame
    /// repaints with the new colours.
    pub fn apply_config_space_map(&mut self, style: &config::SpaceMap, cx: &mut Context<Self>) {
        if &self.space_map_style != style {
            self.space_map_style = style.clone();
            cx.notify();
        }
    }

    /// Applies the `[archive]` config section: which program "解压到同名文件夹"
    /// hands the file to.
    pub fn apply_config_archive(&mut self, archive: &config::Archive, cx: &mut Context<Self>) {
        if self.archive_tool != archive.tool {
            self.archive_tool = archive.tool;
            cx.notify();
        }
    }

    /// Applies the `[organize]` config section: the rules the organizer preview
    /// uses when it opens next.
    pub fn apply_config_organize(&mut self, organize: &config::Organize, cx: &mut Context<Self>) {
        if self.organize_rules != organize.rules {
            self.organize_rules = organize.rules.clone();
            cx.notify();
        }
    }

    /// Puts on screen the view `cwd` was left with, or the defaults for a
    /// folder never changed — whose zoom is the one the tab already had, so
    /// browsing in icons stays in icons. Does nothing while the folder stays
    /// the same: a refresh keeps whatever is on screen. The listing is sorted
    /// by the read that follows.
    pub(crate) fn enter_folder_view(&mut self, cx: &mut Context<Self>) {
        let key = super::folder_views::folder_key(&self.cwd);
        if self.view_folder.as_deref() == Some(key.as_str()) {
            return;
        }
        self.view_folder = Some(key);
        // A new folder opens in its own saved (or default) order, not in the
        // plugin column the folder before it was sorted by.
        self.plugin_sort = None;
        match super::folder_views::FolderViews::get(&self.cwd, cx) {
            Some(view) => {
                self.sort_key = view.sort.into();
                self.sort_asc = view.ascending;
                let zoom = view.zoom.clamp(0.0, 1.0);
                // At once, not gliding: the folder opens the way it was left.
                self.zoom_target = zoom;
                self.zoom_tick = None;
                self.apply_zoom(zoom, cx);
            }
            None => {
                self.sort_key = self.default_sort_key;
                self.sort_asc = self.default_sort_asc;
                if super::tags::tag_of_location(&self.cwd).is_some() {
                    self.zoom_target = super::zoom::DEFAULT_GRID;
                    self.zoom_tick = None;
                    self.apply_zoom(self.zoom_target, cx);
                    self.remember_folder_view(cx);
                }
            }
        }
    }

    /// Remembers how `cwd` looks now, after the user changed it.
    fn remember_folder_view(&self, cx: &mut Context<Self>) {
        // Before a folder was entered there is nothing to attach it to.
        // A sort by a plugin column is not kept across folders: the folder's
        // remembered view keeps its own sort.
        if self.view_folder.is_none() || self.plugin_sort.is_some() {
            return;
        }
        super::folder_views::FolderViews::remember(
            &self.cwd,
            super::folder_views::FolderView {
                zoom: self.zoom_target,
                sort: self.sort_key.into(),
                ascending: self.sort_asc,
            },
            cx,
        );
    }
}

fn sort_key_from_config(order: config::SortOrder) -> SortKey {
    match order {
        config::SortOrder::Name => SortKey::Name,
        config::SortOrder::Modified => SortKey::Modified,
        config::SortOrder::Size => SortKey::Size,
        config::SortOrder::Kind => SortKey::Type,
    }
}

pub(crate) fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}
/// What a workspace page is showing: the tag it is, the cards read for the
/// folders it holds, and the read still running while they are counted.
pub(crate) struct WorkspaceView {
    pub tag: u32,
    pub cards: Option<std::rc::Rc<Vec<super::view::workspace::Card>>>,
    pub task: Option<gpui::Task<()>>,
}

/// A copy, move, delete, extract or compress still running, and the dialog that
/// shows it: the title names the action, the board the worker updates.
pub(crate) struct ActiveTransfer {
    /// What the dialog calls the run: 复制 / 移动 / 解压 / 压缩 / 删除到回收站 /
    /// 永久删除.
    pub(crate) title: &'static str,
    /// Counters and the Cancel flag, shared with the worker.
    pub(crate) progress: std::sync::Arc<nohrs_services::fs::transfer::TransferProgress>,
    /// Extra work Cancel has to do for a run the progress flag alone cannot
    /// stop — a plugin transfer ends its bridge so a plugin stuck inside one
    /// file answers at once.
    pub(crate) cancel_hook: Option<Box<dyn Fn() + Send + Sync>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_hidden_matches_dotfiles_only() {
        assert!(is_hidden(".gitignore"));
        assert!(is_hidden("..git"));
        assert!(!is_hidden("visible.txt"));
        assert!(!is_hidden(""));
    }

    #[test]
    fn sort_key_from_config_maps_every_order() {
        assert!(sort_key_from_config(config::SortOrder::Name) == SortKey::Name);
        assert!(sort_key_from_config(config::SortOrder::Modified) == SortKey::Modified);
        assert!(sort_key_from_config(config::SortOrder::Size) == SortKey::Size);
        assert!(sort_key_from_config(config::SortOrder::Kind) == SortKey::Type);
    }
}
