//! The Recycle Bin as a place in the window, not a panel over it: the pane's
//! address bar names it (`\\Lixeira`) and the listing's room shows what it
//! holds instead of the listing — every trashed item with where it came from
//! and when, and the only two things one ever wants there: put one back, or
//! throw it away for good.
//!
//! It is a location like This PC: `self.cwd` holds the Shell's parsing name,
//! so the sidebar's place, the history, the tabs, the header's arrows and the
//! address bar all work as they do anywhere else. [`super::navigation::reload`]
//! never reads it as a folder; it asks the trash store and keeps the answer in
//! [`State`], which the listing's room then draws with [`render`].
//!
//! The room has a context menu of its own ([`Menu`]), drawn here rather than
//! handed to the Shell: a row offers restore, permanent deletion, the folder it
//! came from and its path; the empty space offers a refresh, select all, the
//! three orders the column headings also give, restoring everything and
//! emptying the bin.

use std::collections::HashSet;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::{Icon, IconName, WindowExt as _};
use nohrs_core::errors::Error;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::trash::{self, Item};
use nohrs_ui::components::file_list::format_date;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The Shell's parsing name for the Recycle Bin, which is how the sidebar's
/// place reaches it and what the pane holds as its address while it is shown.
pub(crate) const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// The prefix the address bar puts before the place's name, as Total
/// Commander writes its virtual folders: `\\Lixeira`, never a folder of any
/// drive.
const ADDRESS_PREFIX: &str = "\\\\";

/// Whether `location` is the Recycle Bin's address.
pub(crate) fn is_location(location: &str) -> bool {
    location.eq_ignore_ascii_case(RECYCLE_BIN)
}

/// A menu open over the bin: the row it was asked for (`None` when the press
/// was on the room's empty space) and where it was, in window coordinates.
pub(crate) struct Menu {
    target: Option<usize>,
    position: Point<Pixels>,
}

/// What the bin's rows are ordered by. The trash store hands them out newest
/// first; the column headings and the room's menu say otherwise.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Sort {
    /// Newest first, as the store lists them.
    #[default]
    Deleted,
    Name,
    OriginalPath,
}

impl Sort {
    /// The orders the menu offers, as the headings run left to right.
    pub(crate) const ALL: [Sort; 3] = [Sort::Name, Sort::OriginalPath, Sort::Deleted];

    /// What the order is when the key is picked for the first time: names and
    /// paths read A→Z, the deletion time newest first.
    fn starts_ascending(self) -> bool {
        !matches!(self, Sort::Deleted)
    }

    /// The heading's and the menu row's label.
    fn label(self) -> &'static str {
        match self {
            Sort::Name => t!("Nome"),
            Sort::OriginalPath => t!("Local original"),
            Sort::Deleted => t!("Data de exclusão"),
        }
    }

    /// The menu row's element id.
    fn menu_id(self) -> &'static str {
        match self {
            Sort::Name => "recycle-menu-sort-name",
            Sort::OriginalPath => "recycle-menu-sort-place",
            Sort::Deleted => "recycle-menu-sort-deleted",
        }
    }
}

/// Sorts `items` in place. Ties fall back to the id, which the store never
/// repeats, so two items trashed in the same second do not swap places between
/// frames.
fn sort_items(items: &mut [Item], key: Sort, ascending: bool) {
    items.sort_by(|a, b| {
        let order = match key {
            Sort::Name => compare_text(&a.file_name(), &b.file_name()),
            // `to_string_lossy` because a path that is not UTF-8 is still a
            // path to order, and its replacement character reads fine.
            Sort::OriginalPath => compare_text(
                &a.original_path.to_string_lossy(),
                &b.original_path.to_string_lossy(),
            ),
            Sort::Deleted => a.deleted_at_unix.cmp(&b.deleted_at_unix),
        }
        .then_with(|| a.id.cmp(&b.id));
        if ascending { order } else { order.reverse() }
    });
}

/// Compares two texts without case, the way the listing orders names.
fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

/// What the Recycle Bin holds, once its address is the pane's.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) items: Vec<Item>,
    /// The items picked, by [`Item::id`] rather than by row: a reload that
    /// reorders the list must not hand the selection to whichever item moved
    /// into those rows.
    pub(crate) selection: HashSet<String>,
    /// The row the keyboard moves from, also by id.
    pub(crate) active: Option<String>,
    /// The row a Shift click or Shift+Arrow extends from.
    anchor: Option<usize>,
    /// The context menu, while one is open.
    pub(crate) menu: Option<Menu>,
    /// What the rows are ordered by, and which way.
    pub(crate) sort: Sort,
    pub(crate) sort_asc: bool,
    pub(crate) busy: bool,
    /// Whether the trash has answered once; until it has, the room says it is
    /// still reading.
    pub(crate) loaded: bool,
    notice: Option<String>,
}

impl State {
    fn clear(&mut self) {
        self.selection.clear();
        self.active = None;
        self.anchor = None;
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Restore,
    Purge,
}

fn open_store() -> Result<Box<dyn trash::Store>, Error> {
    trash::default_store(|| Err(Error::Other("the trash ledger is not open".to_string())))
}

impl ExplorerPane {
    /// Whether the pane is at the Recycle Bin's address.
    pub(crate) fn in_recycle_bin(&self) -> bool {
        is_location(&self.cwd)
    }

    /// Fills the listing's room with what the trash holds. Called by
    /// [`super::navigation::reload`] in place of the folder read: nothing here
    /// is a folder, so no watch, badge or folder view runs.
    pub(crate) fn show_recycle_bin(&mut self, cx: &mut Context<Self>) {
        // Entering the place is not refreshing it: the last visit's picks and
        // rows belong to that visit.
        let entered = self.listed_cwd.as_deref() != Some(self.cwd.as_str());
        self.loaded = true;
        self.listing_pending = false;
        self.listing_tasks.clear();
        self.listed_cwd = Some(self.cwd.clone());
        self.directory_expanded = false;
        self.entries.clear();
        self.filtered_entries.clear();
        self.selection.clear();
        self.selection_anchor = None;
        self.active_path = None;
        self.vcs_status = None;
        self.sync_states.clear();
        self.clear_preview(cx);
        self.recycle_bin.menu = None;
        if entered {
            self.recycle_bin.clear();
            self.recycle_bin.items.clear();
            self.recycle_bin.loaded = false;
        }
        self.load_recycle_bin(cx);
        cx.notify();
    }

    /// The Recycle Bin's name in this machine's language, as the sidebar's
    /// place reads it.
    pub(crate) fn recycle_bin_name(&self) -> String {
        let shell_name = self
            .sidebar
            .places
            .as_ref()
            .and_then(|places| {
                places
                    .other
                    .iter()
                    .find(|place| is_location(&place.parsing_name))
            })
            .map(|place| place.name.clone());
        shell_name.unwrap_or_else(|| nohrs_core::i18n::tr(nohrs_core::k!("Lixeira")).to_string())
    }

    /// What the address bar shows while the pane is here, and what typing
    /// there takes one back to.
    pub(crate) fn recycle_bin_address(&self) -> String {
        format!("{ADDRESS_PREFIX}{}", self.recycle_bin_name())
    }

    /// Whether `typed` names the Recycle Bin: the address the bar shows (with
    /// either number of leading backslashes), the name on its own, the Shell
    /// parsing name, or the `shell:` form Explorer's address bar takes.
    pub(crate) fn is_recycle_bin_address(&self, typed: &str) -> bool {
        names_location(typed, &self.recycle_bin_name())
    }

    /// Asks the trash what it holds. The answer replaces the rows as a whole,
    /// keeping the selection that is still in the bin.
    pub(crate) fn load_recycle_bin(&mut self, cx: &mut Context<Self>) {
        // The `trash` crate starts COM on its thread: it runs on one of its own.
        let task = cx.background_spawn(async move {
            trash::on_own_thread(|| {
                let mut store = open_store()?;
                store.list()
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                let state = &mut pane.recycle_bin;
                state.loaded = true;
                state.busy = false;
                match result {
                    Ok(items) => {
                        tracing::debug!(count = items.len(), "recycle bin listed");
                        let present: HashSet<String> =
                            items.iter().map(|item| item.id.clone()).collect();
                        state.selection.retain(|id| present.contains(id));
                        if state
                            .active
                            .as_ref()
                            .is_some_and(|id| !present.contains(id))
                        {
                            state.active = None;
                        }
                        state.items = items;
                        // The order the headers and the menu were left at,
                        // over the store's own newest-first list.
                        sort_items(&mut state.items, state.sort, state.sort_asc);
                        state.notice = None;
                    }
                    Err(error) => state.notice = Some(error.to_string()),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// A click on a row: picks it, extends the picks or toggles it, as the
    /// listing does.
    pub(crate) fn click_recycle_row(
        &mut self,
        index: usize,
        shift: bool,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .recycle_bin
            .items
            .get(index)
            .map(|item| item.id.clone())
        else {
            return;
        };
        if shift && let Some(anchor) = self.recycle_bin.anchor {
            let (from, to) = if anchor <= index {
                (anchor, index)
            } else {
                (index, anchor)
            };
            self.recycle_bin.selection.clear();
            for row in from..=to {
                if let Some(item) = self.recycle_bin.items.get(row) {
                    self.recycle_bin.selection.insert(item.id.clone());
                }
            }
        } else if toggle {
            if !self.recycle_bin.selection.remove(&id) {
                self.recycle_bin.selection.insert(id.clone());
            }
            self.recycle_bin.anchor = Some(index);
        } else {
            self.recycle_bin.selection.clear();
            self.recycle_bin.selection.insert(id.clone());
            self.recycle_bin.anchor = Some(index);
        }
        self.recycle_bin.active = Some(id);
        cx.notify();
    }

    /// The arrows: the active row moves by `delta`, and the selection follows
    /// it unless Shift is asking for a range.
    pub(crate) fn move_recycle_active(
        &mut self,
        delta: isize,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let count = self.recycle_bin.items.len();
        if count == 0 {
            return;
        }
        let current = self.recycle_bin.active.as_ref().and_then(|id| {
            self.recycle_bin
                .items
                .iter()
                .position(|item| &item.id == id)
        });
        let next = match current {
            Some(index) => (index as isize + delta).clamp(0, count as isize - 1) as usize,
            None if delta < 0 => count - 1,
            None => 0,
        };
        self.click_recycle_row(next, extend, false, cx);
    }

    pub(crate) fn select_all_recycle_items(&mut self, cx: &mut Context<Self>) {
        self.recycle_bin.selection = self
            .recycle_bin
            .items
            .iter()
            .map(|item| item.id.clone())
            .collect();
        self.recycle_bin.anchor = (!self.recycle_bin.items.is_empty()).then_some(0);
        self.recycle_bin.active = self.recycle_bin.items.first().map(|item| item.id.clone());
        cx.notify();
    }

    pub(crate) fn clear_recycle_selection(&mut self, cx: &mut Context<Self>) {
        if !self.recycle_bin.selection.is_empty() || self.recycle_bin.active.is_some() {
            self.recycle_bin.clear();
            cx.notify();
        }
    }

    /// A right click in the bin: the row's menu, or the room's own menu when
    /// the press was on empty space. A row that is not picked yet is picked
    /// first, as Explorer does, so what the menu acts on is what it is about;
    /// one that is part of the picks keeps them, as the listing does.
    pub(crate) fn open_recycle_menu(
        &mut self,
        target: Option<usize>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = target
            && let Some(id) = self
                .recycle_bin
                .items
                .get(index)
                .map(|item| item.id.clone())
        {
            if !self.recycle_bin.selection.contains(&id) {
                self.recycle_bin.selection.clear();
                self.recycle_bin.selection.insert(id.clone());
                self.recycle_bin.anchor = Some(index);
            }
            self.recycle_bin.active = Some(id);
        }
        self.recycle_bin.menu = Some(Menu { target, position });
        cx.notify();
    }

    pub(crate) fn close_recycle_menu(&mut self, cx: &mut Context<Self>) {
        if self.recycle_bin.menu.take().is_some() {
            cx.notify();
        }
    }

    /// "Mostrar na pasta": goes to the folder the item was trashed from, which
    /// may have been removed since.
    fn show_recycle_item_folder(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_recycle_menu(cx);
        let Some(folder) = self
            .recycle_bin
            .items
            .get(index)
            .and_then(|item| item.original_path.parent())
            .map(|parent| parent.to_string_lossy().into_owned())
        else {
            return;
        };
        if std::path::Path::new(&folder).is_dir() {
            self.change_dir(folder, window, cx);
        } else {
            self.set_status(
                StatusLevel::Error,
                tf!("Pasta não encontrada: {path}", path = folder),
            );
            cx.notify();
        }
    }

    /// "Copiar caminho": the picked items' original paths, one per line.
    fn copy_recycle_paths(&mut self, cx: &mut Context<Self>) {
        self.close_recycle_menu(cx);
        let paths: Vec<String> = self
            .recycle_bin
            .items
            .iter()
            .filter(|item| self.recycle_bin.selection.contains(&item.id))
            .map(|item| item.original_path.display().to_string())
            .collect();
        if paths.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
        cx.notify();
    }

    /// A click on a column heading, or on a sort row of the menu: orders the
    /// rows by that key, or turns the order over when it is the key already in
    /// use.
    pub(crate) fn set_recycle_sort(&mut self, key: Sort, cx: &mut Context<Self>) {
        if self.recycle_bin.sort == key {
            self.recycle_bin.sort_asc = !self.recycle_bin.sort_asc;
        } else {
            self.recycle_bin.sort = key;
            self.recycle_bin.sort_asc = key.starts_ascending();
        }
        sort_items(
            &mut self.recycle_bin.items,
            self.recycle_bin.sort,
            self.recycle_bin.sort_asc,
        );
        cx.notify();
    }

    /// "Restaurar todos": every item in the bin back where it came from.
    pub(crate) fn restore_all_recycle_items(&mut self, cx: &mut Context<Self>) {
        let items = self.recycle_bin.items.clone();
        self.run_recycle_operation(Operation::Restore, items, cx);
    }

    /// The picked items, in the order the trash lists them.
    fn selected_recycle_items(&self) -> Vec<Item> {
        self.recycle_bin
            .items
            .iter()
            .filter(|item| self.recycle_bin.selection.contains(&item.id))
            .cloned()
            .collect()
    }

    /// Enter or a double click: the picked items go back where they came from.
    pub(crate) fn restore_selected_recycle_items(&mut self, cx: &mut Context<Self>) {
        let items = self.selected_recycle_items();
        self.run_recycle_operation(Operation::Restore, items, cx);
    }

    /// Delete: the picked items leave the trash for good, behind a confirm
    /// unless the settings say otherwise — this is the one thing undo cannot
    /// reverse.
    pub(crate) fn purge_selected_recycle_items(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.selected_recycle_items();
        if items.is_empty() {
            return;
        }
        if !self.confirm_permanent_delete {
            self.run_recycle_operation(Operation::Purge, items, cx);
            return;
        }
        let title = if items.len() == 1 {
            tf!("Excluir “{name}” para sempre?", name = items[0].file_name())
        } else {
            tf!("Excluir {count} itens para sempre?", count = items.len())
        };
        self.confirm_emptying(
            window,
            title,
            move |pane, cx| pane.run_recycle_operation(Operation::Purge, items.clone(), cx),
            cx,
        );
    }

    /// "Esvaziar a Lixeira": everything in it, gone for good.
    pub(crate) fn empty_recycle_bin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.recycle_bin.items.clone();
        if items.is_empty() {
            return;
        }
        if !self.confirm_permanent_delete {
            self.run_recycle_operation(Operation::Purge, items, cx);
            return;
        }
        self.confirm_emptying(
            window,
            t!("Esvaziar a Lixeira").to_string(),
            move |pane, cx| pane.run_recycle_operation(Operation::Purge, items.clone(), cx),
            cx,
        );
    }

    fn confirm_emptying(
        &mut self,
        window: &mut Window,
        title: String,
        on_ok: impl Fn(&mut ExplorerPane, &mut Context<ExplorerPane>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let weak = weak.clone();
            let on_ok = on_ok.clone();
            dialog
                .confirm()
                .title(title.clone())
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Excluir"))
                        .ok_variant(ButtonVariant::Danger),
                )
                .child(t!("Isso não pode ser desfeito."))
                .on_ok(move |_, _window, cx| {
                    weak.update(cx, |pane, cx| on_ok(pane, cx)).log_err();
                    true
                })
        });
    }

    fn run_recycle_operation(
        &mut self,
        operation: Operation,
        items: Vec<Item>,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() || self.recycle_bin.busy {
            return;
        }
        self.recycle_bin.busy = true;
        self.recycle_bin.notice = None;
        cx.notify();
        let count = items.len();
        let single = (count == 1).then(|| items[0].clone());
        let task = cx.background_spawn(async move {
            trash::on_own_thread(move || {
                let mut store = open_store()?;
                // Restoring and purging address items by the ids a `list` handed
                // out, so this store has to have listed them: without it every
                // id is unknown to the store and nothing can be acted on.
                store.list()?;
                let mut failures = Vec::new();
                for item in &items {
                    let result = match operation {
                        Operation::Restore => store.restore(item),
                        Operation::Purge => store.purge(item),
                    };
                    if let Err(error) = result {
                        failures.push(format!("{}: {error}", item.original_path.display()));
                    }
                }
                Ok(failures)
            })
            .unwrap_or_else(|error| vec![error.to_string()])
        });
        cx.spawn(async move |this, cx| {
            let failures = task.await;
            this.update(cx, |pane, cx| {
                pane.recycle_bin.busy = false;
                match failures.first() {
                    Some(failure) => pane.set_status(StatusLevel::Error, failure.clone()),
                    None => {
                        let done = match (operation, &single) {
                            (Operation::Restore, Some(item)) => {
                                tf!("Restaurado: {name}", name = item.file_name())
                            }
                            (Operation::Purge, Some(item)) => {
                                tf!("Excluído definitivamente: {name}", name = item.file_name())
                            }
                            (Operation::Restore, None) => {
                                tf!("Restaurado: {name}", name = tf!("{n} itens", n = count))
                            }
                            (Operation::Purge, None) => tf!(
                                "Excluído definitivamente: {name}",
                                name = tf!("{n} itens", n = count)
                            ),
                        };
                        pane.set_status(StatusLevel::Info, done);
                    }
                }
                // The trash is the truth: ask it again rather than splicing what
                // was asked for out of the rows.
                pane.load_recycle_bin(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// Whether `typed` names the place `name` (the bin as the address bar writes
/// it), so the bar takes one back to it. Free of the pane so the spellings it
/// accepts can be tested without one.
fn names_location(typed: &str, name: &str) -> bool {
    let text = typed.trim();
    if text.is_empty() {
        return false;
    }
    if is_location(text) || text.eq_ignore_ascii_case("shell:RecycleBinFolder") {
        return true;
    }
    let bare = text.trim_start_matches('\\');
    !bare.is_empty() && bare.eq_ignore_ascii_case(name)
}

/// A button of the bin's own bars; inert when `enabled` is false.
pub(crate) fn action_button(
    id: &'static str,
    label: String,
    danger: bool,
    enabled: bool,
    on_click: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>) + 'static,
    cx: &mut Context<ExplorerPane>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .text_sm()
        .whitespace_nowrap()
        .map(|this| {
            if danger {
                this.border_color(rgb(theme::danger()))
                    .text_color(rgb(theme::danger()))
            } else {
                this.border_color(rgb(theme::border_hover()))
                    .text_color(rgb(theme::fg()))
            }
        })
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(on_click))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label)
}

/// The listing's room while the pane is at the Recycle Bin: the columns, the
/// trashed items, and nothing of the folder listing (no rows, no scrollbar of
/// its own, no filter).
pub(crate) fn render(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let row_height = page.row_height.max(22.0);
    let selected = page.recycle_bin.selection.clone();
    let active = page.recycle_bin.active.clone();
    let rows: Vec<AnyElement> = page
        .recycle_bin
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let chosen = selected.contains(&item.id);
            let focused = active.as_ref() == Some(&item.id);
            let name = item.file_name();
            let parent = item
                .original_path
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .unwrap_or_default();
            let deleted = u64::try_from(item.deleted_at_unix.max(0)).unwrap_or(0);
            let is_dir = item.is_dir;
            div()
                .id(("recycle-bin-row", index))
                .debug_selector(move || format!("recycle-bin-row-{index}"))
                .h(px(row_height))
                .flex_shrink_0()
                .px(px(22.0))
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .cursor_pointer()
                .border_l_2()
                .border_color(rgb(if focused {
                    theme::accent()
                } else {
                    theme::bg()
                }))
                .when(chosen, |this| this.bg(rgb(theme::accent_subtle())))
                .when(!chosen, |this| {
                    this.hover(|style| style.bg(rgb(theme::bg_hover())))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_pane, _event, _window, cx| cx.stop_propagation()),
                )
                // The row's own menu; its press must not reach the room, whose
                // right click is the bin's menu.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |pane, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pane.open_recycle_menu(Some(index), event.position, cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w(relative(0.42))
                        .flex_shrink()
                        .min_w(px(0.0))
                        .child(
                            Icon::new(if is_dir {
                                IconName::Folder
                            } else {
                                IconName::File
                            })
                            .size_4()
                            .flex_shrink_0()
                            .text_color(rgb(if chosen {
                                theme::accent()
                            } else {
                                theme::muted()
                            })),
                        )
                        .child(
                            div()
                                .min_w(px(0.0))
                                .truncate()
                                .text_color(rgb(theme::fg()))
                                .child(name),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(parent),
                )
                .child(
                    div()
                        .w(px(132.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(format_date(&deleted)),
                )
                .on_click(cx.listener(move |pane, event: &ClickEvent, _window, cx| {
                    let ClickEvent::Mouse(mouse) = event else {
                        return;
                    };
                    if mouse.up.button != MouseButton::Left {
                        return;
                    }
                    let modifiers = mouse.up.modifiers;
                    pane.click_recycle_row(
                        index,
                        modifiers.shift,
                        modifiers.platform || modifiers.control,
                        cx,
                    );
                    if mouse.up.click_count >= 2 {
                        pane.restore_selected_recycle_items(cx);
                    }
                }))
                .into_any_element()
        })
        .collect();
    let empty = page.recycle_bin.items.is_empty() && page.recycle_bin.loaded;
    let loading = !page.recycle_bin.loaded;
    let busy = page.recycle_bin.busy;
    let notice = page.recycle_bin.notice.clone();

    div()
        .id("recycle-bin")
        .debug_selector(|| "recycle-bin".to_string())
        .size_full()
        .flex()
        .flex_col()
        .min_w(px(0.0))
        .bg(rgb(theme::bg()))
        .child(
            // The columns, in the order and widths the rows use.
            div()
                .flex_shrink_0()
                .h(px(32.0))
                .px(px(22.0))
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(rgb(theme::border()))
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(
                    div()
                        .w(relative(0.42))
                        .flex_shrink()
                        .min_w(px(0.0))
                        .child(sort_header(page, "recycle-sort-name", Sort::Name, cx)),
                )
                .child(div().flex_1().min_w(px(0.0)).child(sort_header(
                    page,
                    "recycle-sort-place",
                    Sort::OriginalPath,
                    cx,
                )))
                .child(div().w(px(132.0)).flex_shrink_0().child(sort_header(
                    page,
                    "recycle-sort-deleted",
                    Sort::Deleted,
                    cx,
                ))),
        )
        .when_some(notice, |this, notice| {
            this.child(
                div()
                    .flex_shrink_0()
                    .px(px(22.0))
                    .py(px(6.0))
                    .text_xs()
                    .text_color(rgb(theme::danger()))
                    .child(notice),
            )
        })
        .child(
            div()
                .id("recycle-bin-rows")
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .when(empty || loading, |this| {
                    this.items_center().justify_center()
                })
                .when(!empty && !loading, |this| this.children(rows))
                .when(loading, |this| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::muted()))
                            .child(t!("Carregando…")),
                    )
                })
                .when(empty, |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .child(
                                Icon::new(Icon::empty())
                                    .path(SharedString::from("icons/trash-2.svg"))
                                    .size_8()
                                    .text_color(rgb(theme::muted())),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(theme::muted()))
                                    .child(t!("Nenhum item na Lixeira.")),
                            ),
                    )
                })
                // A press that reaches the room itself, not a row, is on empty
                // space: the picks drop, and a right click there is the bin's
                // own menu.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|pane, _event, _window, cx| pane.clear_recycle_selection(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|pane, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pane.open_recycle_menu(None, event.position, cx);
                    }),
                )
                .when(busy, |this| this.opacity(0.6)),
        )
        .children(menu_layer(page, window, cx))
        .into_any_element()
}

/// A column heading: the bin orders its rows by the key when the heading is
/// clicked, turning the order over on the heading already in use, and an arrow
/// says which way it runs while it is.
fn sort_header(
    page: &ExplorerPane,
    id: &'static str,
    key: Sort,
    cx: &mut Context<ExplorerPane>,
) -> impl IntoElement + use<> {
    let active = page.recycle_bin.sort == key;
    let arrow = if page.recycle_bin.sort_asc {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    div()
        .id(id)
        .h_full()
        .w_full()
        .flex()
        .items_center()
        .gap_1()
        .overflow_hidden()
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|this| this.text_color(rgb(theme::fg())))
        .on_click(cx.listener(move |pane, _, _, cx| pane.set_recycle_sort(key, cx)))
        .child(key.label())
        .when(active, |this| {
            this.child(Icon::new(arrow).size_3().text_color(rgb(theme::accent())))
        })
}

// Widths and heights of the menu's panel, in the style of the listing's own
// context menu (`view::menu`).
const MENU_WIDTH: f32 = 236.0;
const MENU_ROW: f32 = 30.0;
const MENU_SEPARATOR: f32 = 9.0;
const MENU_PADDING: f32 = 4.0;
const MENU_MARGIN: f32 = 8.0;

/// One line of the menu: its label, the keys that do the same from the
/// listing, and whether it is the destructive kind. A row that cannot act is
/// drawn muted and takes no click.
// The menu row's arguments are its whole description; the panel's own rows in
// `view::menu` take as many.
#[allow(clippy::too_many_arguments)]
fn menu_row(
    id: &'static str,
    label: String,
    shortcut: String,
    danger: bool,
    enabled: bool,
    checked: bool,
    on_click: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>) + 'static,
    cx: &mut Context<ExplorerPane>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(MENU_ROW))
        .flex_shrink_0()
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(5.0))
        .text_sm()
        .when(!enabled, |row| row.text_color(rgb(theme::muted())))
        .when(enabled, |row| {
            row.text_color(rgb(if danger { theme::danger() } else { theme::fg() }))
                .cursor_pointer()
                .hover(|row| row.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(on_click))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // The tick column: filled by the sort row that is in use, empty for
        // the rest, so every label lines up.
        .child(
            div()
                .w(px(16.0))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .when(checked, |this| {
                    this.child(
                        Icon::new(IconName::Check)
                            .size_4()
                            .text_color(rgb(theme::accent())),
                    )
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
        .when(!shortcut.is_empty(), |row| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(shortcut),
            )
        })
}

fn menu_separator() -> AnyElement {
    div()
        .h(px(MENU_SEPARATOR))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(8.0))
        .child(div().w_full().h(px(1.0)).bg(rgb(theme::border())))
        .into_any_element()
}

/// The open menu, if any, and the backdrop that closes it. Both live in the
/// window's deferred layer so the menu is not clipped by the listing's room
/// and is drawn over the pane's bars.
fn menu_layer(
    page: &ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    use crate::explorer::commands::keys_of;
    use nohrs_core::shortcuts::Action;

    let menu = page.recycle_bin.menu.as_ref()?;
    let viewport = window.viewport_size();
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));

    let rows: Vec<AnyElement> = match menu.target {
        Some(index) => {
            let folder_known = page
                .recycle_bin
                .items
                .get(index)
                .and_then(|item| item.original_path.parent())
                .is_some_and(|folder| folder.is_dir());
            vec![
                menu_row(
                    "recycle-menu-restore",
                    t!("Restaurar").to_string(),
                    "Enter".to_string(),
                    false,
                    true,
                    false,
                    |pane, _event, _window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.restore_selected_recycle_items(cx);
                    },
                    cx,
                )
                .into_any_element(),
                menu_row(
                    "recycle-menu-purge",
                    t!("Excluir definitivamente").to_string(),
                    keys_of(Action::Trash).to_string(),
                    true,
                    true,
                    false,
                    |pane, _event, window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.purge_selected_recycle_items(window, cx);
                    },
                    cx,
                )
                .into_any_element(),
                menu_separator(),
                menu_row(
                    "recycle-menu-folder",
                    t!("Mostrar na pasta").to_string(),
                    String::new(),
                    false,
                    folder_known,
                    false,
                    move |pane, _event, window, cx| {
                        pane.show_recycle_item_folder(index, window, cx)
                    },
                    cx,
                )
                .into_any_element(),
                menu_row(
                    "recycle-menu-copy-path",
                    t!("Copiar caminho").to_string(),
                    keys_of(Action::CopyPath).to_string(),
                    false,
                    true,
                    false,
                    |pane, _event, _window, cx| pane.copy_recycle_paths(cx),
                    cx,
                )
                .into_any_element(),
            ]
        }
        None => {
            let anything = !page.recycle_bin.items.is_empty();
            let mut rows = vec![
                menu_row(
                    "recycle-menu-refresh",
                    t!("Atualizar").to_string(),
                    keys_of(Action::Refresh).to_string(),
                    false,
                    true,
                    false,
                    |pane, _event, _window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.reload(cx);
                    },
                    cx,
                )
                .into_any_element(),
                menu_row(
                    "recycle-menu-select-all",
                    t!("Selecionar tudo").to_string(),
                    keys_of(Action::SelectAll).to_string(),
                    false,
                    anything,
                    false,
                    |pane, _event, _window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.select_all_recycle_items(cx);
                    },
                    cx,
                )
                .into_any_element(),
                menu_separator(),
            ];
            // The same three orders the column headings offer, the one in use
            // ticked; choosing it again turns the order over, as the heading
            // does.
            rows.extend(Sort::ALL.into_iter().map(|key| {
                menu_row(
                    key.menu_id(),
                    key.label().to_string(),
                    String::new(),
                    false,
                    true,
                    page.recycle_bin.sort == key,
                    move |pane, _event, _window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.set_recycle_sort(key, cx);
                    },
                    cx,
                )
                .into_any_element()
            }));
            rows.push(menu_separator());
            rows.push(
                menu_row(
                    "recycle-menu-restore-all",
                    t!("Restaurar todos").to_string(),
                    String::new(),
                    false,
                    anything,
                    false,
                    |pane, _event, _window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.restore_all_recycle_items(cx);
                    },
                    cx,
                )
                .into_any_element(),
            );
            rows.push(
                menu_row(
                    "recycle-menu-empty",
                    t!("Esvaziar a Lixeira").to_string(),
                    String::new(),
                    true,
                    anything,
                    false,
                    |pane, _event, window, cx| {
                        pane.close_recycle_menu(cx);
                        pane.empty_recycle_bin(window, cx);
                    },
                    cx,
                )
                .into_any_element(),
            );
            rows
        }
    };

    // Four entries and a separator for a row's menu; seven and two for the
    // room's, which is what the panel comes out tall.
    let (entries, separators) = match menu.target {
        Some(_) => (4.0, 1.0),
        None => (7.0, 2.0),
    };
    let height = MENU_PADDING * 2.0 + entries * MENU_ROW + separators * MENU_SEPARATOR;
    // Kept on screen: the panel is put back inside the window's edges when the
    // press was near one, as the Shell's own menus are.
    let x = f32::from(menu.position.x)
        .min(vw - MENU_WIDTH - MENU_MARGIN)
        .max(MENU_MARGIN);
    let mut y = f32::from(menu.position.y);
    if y + height > vh - MENU_MARGIN {
        y = (y - height).max(MENU_MARGIN);
    }

    Some(
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Window)
                .position(point(px(0.0), px(0.0)))
                .child(
                    div()
                        .w(px(vw))
                        .h(px(vh))
                        .child(
                            // A press anywhere else closes the menu, as
                            // Windows' menus do.
                            div()
                                .id("recycle-menu-backdrop")
                                .absolute()
                                .top_0()
                                .left_0()
                                .w(px(vw))
                                .h(px(vh))
                                .occlude()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|pane, _, _, cx| pane.close_recycle_menu(cx)),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|pane, _, _, cx| pane.close_recycle_menu(cx)),
                                ),
                        )
                        .child(
                            div()
                                .id("recycle-bin-menu")
                                .debug_selector(|| "recycle-bin-menu".to_string())
                                .absolute()
                                .left(px(x))
                                .top(px(y))
                                .w(px(MENU_WIDTH))
                                .p(px(MENU_PADDING))
                                .flex()
                                .flex_col()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(rgb(theme::border()))
                                .bg(rgb(theme::bg_secondary()))
                                .shadow_xl()
                                .occlude()
                                .children(rows),
                        ),
                ),
        )
        .with_priority(10)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Item, RECYCLE_BIN, Sort, is_location, names_location, sort_items};

    fn item(name: &str, folder: &str, deleted_at: i64) -> Item {
        Item {
            id: format!("{folder}\\${name}"),
            original_path: std::path::PathBuf::from(format!("{folder}\\{name}")),
            deleted_at_unix: deleted_at,
            is_dir: false,
        }
    }

    fn names(items: &[Item]) -> Vec<String> {
        items.iter().map(Item::file_name).collect()
    }

    #[test]
    fn the_orders_the_headings_ask_for() {
        let mut items = vec![
            item("b.txt", r"C:\zeta", 30),
            item("A.txt", r"C:\alpha", 10),
            item("c.txt", r"C:\mid", 20),
        ];

        // Names read without case, so `A.txt` sorts next to `a.txt`.
        sort_items(&mut items, Sort::Name, true);
        assert_eq!(names(&items), ["A.txt", "b.txt", "c.txt"]);
        sort_items(&mut items, Sort::Name, false);
        assert_eq!(names(&items), ["c.txt", "b.txt", "A.txt"]);

        sort_items(&mut items, Sort::OriginalPath, true);
        assert_eq!(names(&items), ["A.txt", "c.txt", "b.txt"]);

        // The deletion time starts newest first, which is the order the store
        // hands the bin out in.
        sort_items(&mut items, Sort::Deleted, false);
        assert_eq!(names(&items), ["b.txt", "c.txt", "A.txt"]);
        sort_items(&mut items, Sort::Deleted, true);
        assert_eq!(names(&items), ["A.txt", "c.txt", "b.txt"]);
    }

    #[test]
    fn the_address_takes_the_name_with_or_without_backslashes() {
        for typed in [r"\\Lixeira", r"\Lixeira", "Lixeira", "  lixeira  "] {
            assert!(names_location(typed, "Lixeira"), "{typed}");
        }
    }

    #[test]
    fn the_shell_spellings_name_the_same_place() {
        assert!(names_location(RECYCLE_BIN, "Lixeira"));
        assert!(names_location("shell:RecycleBinFolder", "Lixeira"));
        assert!(is_location(&RECYCLE_BIN.to_uppercase()));
    }

    #[test]
    fn a_name_that_only_looks_like_it_is_not_the_bin() {
        assert!(!names_location("Lixeira2", "Lixeira"));
        assert!(!names_location("", "Lixeira"));
        assert!(!names_location(r"\\", "Lixeira"));
        assert!(!is_location(r"C:\Lixeira"));
    }
}
