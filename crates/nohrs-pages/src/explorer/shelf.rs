//! The shelf as a place in the window, not a panel over it: the pane's address
//! bar names it (`\\Prateleira`) and the listing's room shows what is parked on
//! it.
//!
//! A shelf row is an address. Opening it goes there — a folder is entered, a
//! file opens its folder with the file selected — removing a row forgets the
//! address, and clearing the shelf forgets them all: nothing on disk is copied,
//! moved or deleted. The shelf file itself (`shelf.txt` in the data directory,
//! see `nohrs_services::fs::shelf`) is what every window shares and what
//! survives a restart.
//!
//! It is a location like This PC: `self.cwd` holds [`SHELF`], so the sidebar's
//! place, the history, the tabs, the header's arrows and the address bar all
//! work as they do anywhere else, and [`super::navigation::reload`] asks the
//! shelf file instead of reading a folder. Dropping files on the room (or on
//! the sidebar's chip) parks their paths, never their contents.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Icon, IconName};
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::shelf::Shelf;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::{PaneEvent, StatusLevel};

/// The parsing name the sidebar's place and the pane's address use; the shelf
/// is not a Shell folder, so the string only has to be unique.
pub(crate) const SHELF: &str = "nohrs:shelf";

/// Whether `location` is the shelf's address.
pub(crate) fn is_location(location: &str) -> bool {
    location.eq_ignore_ascii_case(SHELF)
}

/// What a row is addressed by: the path as the shelf file spells it.
fn key(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A menu open over the shelf: the row it was asked for (`None` when the press
/// was on the room's empty space) and where it was, in window coordinates.
pub(crate) struct Menu {
    target: Option<usize>,
    position: Point<Pixels>,
}

/// What is parked on the shelf, once its address is the pane's.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) entries: Vec<PathBuf>,
    /// The parked paths picked, by their spelling in the shelf file rather
    /// than by row, so a reload that reorders the list does not hand the
    /// selection to whichever entry moved into those rows.
    pub(crate) selection: HashSet<String>,
    /// The row the keyboard moves from, also by path.
    pub(crate) active: Option<String>,
    /// The row a Shift click or Shift+Arrow extends from.
    anchor: Option<usize>,
    /// The context menu, while one is open.
    pub(crate) menu: Option<Menu>,
    /// A write of the shelf file is on its way.
    pub(crate) busy: bool,
    /// Whether the shelf file has been read once; until it has, the room says
    /// it is still reading.
    pub(crate) loaded: bool,
}

impl State {
    fn clear(&mut self) {
        self.selection.clear();
        self.active = None;
        self.anchor = None;
    }

    fn picked(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|path| self.selection.contains(&key(path)))
            .cloned()
            .collect()
    }
}

impl ExplorerPane {
    /// Whether the pane is at the shelf's address.
    pub(crate) fn in_shelf(&self) -> bool {
        is_location(&self.cwd)
    }

    /// What the sidebar's place calls the shelf.
    pub(crate) fn shelf_name(&self) -> String {
        t!("Prateleira").to_string()
    }

    /// What the address bar shows while the pane is here, and what typing
    /// there takes one back to.
    pub(crate) fn shelf_address(&self) -> String {
        super::virtual_address(&self.shelf_name())
    }

    /// Whether `typed` names the shelf: the address the bar shows (with either
    /// number of leading backslashes), the name on its own, or the parsing
    /// name.
    pub(crate) fn is_shelf_address(&self, typed: &str) -> bool {
        super::typed_virtual_place(typed, &self.shelf_name(), &[SHELF])
    }

    /// The sidebar place and the palette's "Abrir a prateleira": goes to the
    /// shelf's address.
    pub(crate) fn open_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_dir(SHELF.to_string(), window, cx);
    }

    /// Fills the listing's room with what is parked. Called by
    /// [`super::navigation::reload`] in place of the folder read: nothing here
    /// is a folder, so no watch, badge or folder view runs.
    pub(crate) fn show_shelf(&mut self, cx: &mut Context<Self>) {
        // Entering the place is not refreshing it: the last visit's picks
        // belong to that visit.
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
        self.shelf.menu = None;
        if entered {
            self.shelf.clear();
            self.shelf.entries.clear();
            self.shelf.loaded = false;
        }
        self.load_shelf(cx);
        cx.notify();
    }

    /// Reads the shelf file again, dropping paths that are gone from the disk
    /// as it goes. The selection keeps the paths that are still there.
    pub(crate) fn load_shelf(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let mut shelf = Shelf::open();
            // A path that is gone (a folder deleted while it sat here) is
            // dropped: the shelf is a set of places to go, not a record of
            // them.
            if shelf.prune_missing() > 0 {
                shelf.save().log_err();
            }
            shelf.entries().to_vec()
        });
        cx.spawn(async move |this, cx| {
            let entries = task.await;
            this.update(cx, |pane, cx| {
                let state = &mut pane.shelf;
                state.loaded = true;
                let present: HashSet<String> = entries.iter().map(|path| key(path)).collect();
                state.selection.retain(|path| present.contains(path));
                if state
                    .active
                    .as_ref()
                    .is_some_and(|path| !present.contains(path))
                {
                    state.active = None;
                }
                state.entries = entries;
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Parks `paths` on the shelf: their addresses, never their contents.
    pub(crate) fn add_paths_to_shelf(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        self.shelf.busy = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let mut shelf = Shelf::open();
            let added = shelf.add(paths);
            shelf.save().map(|()| added)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                pane.shelf.busy = false;
                match result {
                    Ok(added) if added > 0 => pane.set_status(
                        StatusLevel::Info,
                        tf!("Enviado para a prateleira: {n}", n = added),
                    ),
                    Ok(_) => pane.set_status(
                        StatusLevel::Info,
                        tf!("Já estava na prateleira: {n}", n = count),
                    ),
                    Err(error) => pane.set_status(StatusLevel::Error, error.to_string()),
                }
                if pane.in_shelf() {
                    pane.load_shelf(cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// The palette's and the shortcut's "Enviar para a prateleira": parks the
    /// current selection.
    pub(crate) fn add_selection_to_shelf(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(PathBuf::from)
            .collect();
        if paths.is_empty() {
            self.set_status(
                StatusLevel::Info,
                t!("Selecione um item para enviar à prateleira.").to_string(),
            );
            cx.notify();
            return;
        }
        self.add_paths_to_shelf(paths, cx);
    }

    /// A click on a row: picks it, extends the picks or toggles it, as the
    /// listing does.
    pub(crate) fn click_shelf_row(
        &mut self,
        index: usize,
        shift: bool,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.shelf.entries.get(index).map(|path| key(path)) else {
            return;
        };
        if shift && let Some(anchor) = self.shelf.anchor {
            let (from, to) = if anchor <= index {
                (anchor, index)
            } else {
                (index, anchor)
            };
            self.shelf.selection.clear();
            for row in from..=to {
                if let Some(path) = self.shelf.entries.get(row) {
                    self.shelf.selection.insert(key(path));
                }
            }
        } else if toggle {
            if !self.shelf.selection.remove(&path) {
                self.shelf.selection.insert(path.clone());
            }
            self.shelf.anchor = Some(index);
        } else {
            self.shelf.selection.clear();
            self.shelf.selection.insert(path.clone());
            self.shelf.anchor = Some(index);
        }
        self.shelf.active = Some(path);
        cx.notify();
    }

    /// The arrows: the active row moves by `delta`, and the selection follows
    /// it unless Shift is asking for a range.
    pub(crate) fn move_shelf_active(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let count = self.shelf.entries.len();
        if count == 0 {
            return;
        }
        let current = self.shelf.active.as_ref().and_then(|path| {
            self.shelf
                .entries
                .iter()
                .position(|entry| &key(entry) == path)
        });
        let next = match current {
            Some(index) => (index as isize + delta).clamp(0, count as isize - 1) as usize,
            None if delta < 0 => count - 1,
            None => 0,
        };
        self.click_shelf_row(next, extend, false, cx);
    }

    pub(crate) fn select_all_shelf(&mut self, cx: &mut Context<Self>) {
        self.shelf.selection = self.shelf.entries.iter().map(|path| key(path)).collect();
        self.shelf.anchor = (!self.shelf.entries.is_empty()).then_some(0);
        self.shelf.active = self.shelf.entries.first().map(|path| key(path));
        cx.notify();
    }

    pub(crate) fn clear_shelf_selection(&mut self, cx: &mut Context<Self>) {
        if !self.shelf.selection.is_empty() || self.shelf.active.is_some() {
            self.shelf.clear();
            cx.notify();
        }
    }

    /// A right click in the shelf: the row's menu, or the room's own menu
    /// when the press was on empty space. A row that is not picked yet is
    /// picked first, as Explorer does; one that is part of the picks keeps
    /// them.
    pub(crate) fn open_shelf_menu(
        &mut self,
        target: Option<usize>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = target
            && let Some(path) = self.shelf.entries.get(index).map(|path| key(path))
        {
            if !self.shelf.selection.contains(&path) {
                self.shelf.selection.clear();
                self.shelf.selection.insert(path.clone());
                self.shelf.anchor = Some(index);
            }
            self.shelf.active = Some(path);
        }
        self.shelf.menu = Some(Menu { target, position });
        cx.notify();
    }

    pub(crate) fn close_shelf_menu(&mut self, cx: &mut Context<Self>) {
        if self.shelf.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Enter, or a double click: opens what is picked. One entry is gone to or
    /// opened where it is; several open at once, folders as tabs and files in
    /// their own programs.
    pub(crate) fn open_selected_shelf_items(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.shelf.picked();
        self.open_shelf_paths(paths, window, cx);
    }

    /// "Abrir todos": every parked entry, the same way a multi-row Enter does.
    pub(crate) fn open_all_shelf_items(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.shelf.entries.clone();
        self.open_shelf_paths(paths, window, cx);
    }

    fn open_shelf_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match paths.as_slice() {
            [] => {}
            [one] => self.open_shelf_path(one.clone(), window, cx),
            many => {
                for path in many {
                    if path.is_dir() {
                        cx.emit(PaneEvent::OpenFolderInNewTab(key(path)));
                    } else if path.is_file() {
                        self.open_with_default_app(&key(path), cx);
                    } else {
                        self.set_status(
                            StatusLevel::Error,
                            tf!("Não está mais no disco: {path}", path = path.display()),
                        );
                    }
                }
                // What is gone leaves the shelf the next time it is read.
                self.load_shelf(cx);
                cx.notify();
            }
        }
    }

    fn open_shelf_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if path.is_dir() {
            self.change_dir(key(&path), window, cx);
        } else if path.is_file() {
            let address = key(&path);
            let Some(folder) = path.parent().map(key) else {
                return;
            };
            self.change_dir(folder, window, cx);
            // The row the shelf pointed at is selected once its folder is on
            // screen, as Explorer does when it opens a file's folder.
            self.reveal(&address);
            cx.notify();
        } else {
            self.set_status(
                StatusLevel::Error,
                tf!("Não está mais no disco: {path}", path = path.display()),
            );
            self.load_shelf(cx);
            cx.notify();
        }
    }

    /// "Remover": forgets the picked addresses.
    pub(crate) fn remove_selected_shelf_items(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .shelf
            .entries
            .iter()
            .filter(|path| self.shelf.selection.contains(&key(path)))
            .map(|path| key(path))
            .collect();
        if keys.is_empty() {
            return;
        }
        self.forget_shelf_paths(keys, false, cx);
    }

    /// "Remover todos": forgets every address on the shelf.
    pub(crate) fn remove_all_shelf_items(&mut self, cx: &mut Context<Self>) {
        if self.shelf.entries.is_empty() {
            return;
        }
        self.forget_shelf_paths(Vec::new(), true, cx);
    }

    fn forget_shelf_paths(&mut self, keys: Vec<String>, clear: bool, cx: &mut Context<Self>) {
        let count = keys.len();
        let removed = keys.first().and_then(|path| {
            PathBuf::from(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        self.shelf.busy = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let mut shelf = Shelf::open();
            if clear {
                shelf.clear();
            } else {
                for path in &keys {
                    shelf.remove(std::path::Path::new(path));
                }
            }
            shelf.save()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                pane.shelf.busy = false;
                match result {
                    Ok(()) if clear => {
                        pane.set_status(StatusLevel::Info, t!("Prateleira limpa.").to_string())
                    }
                    Ok(()) => {
                        let name = if count == 1 {
                            removed.unwrap_or_default()
                        } else {
                            tf!("{n} itens", n = count)
                        };
                        pane.set_status(
                            StatusLevel::Info,
                            tf!("Removido da prateleira: {name}", name = name),
                        )
                    }
                    Err(error) => pane.set_status(StatusLevel::Error, error.to_string()),
                }
                pane.load_shelf(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// The listing's room while the pane is at the shelf: the columns and the
/// parked paths, and nothing of the folder listing.
pub(crate) fn render(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let row_height = page.row_height.max(22.0);
    let selected = page.shelf.selection.clone();
    let active = page.shelf.active.clone();
    let rows: Vec<AnyElement> = page
        .shelf
        .entries
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let chosen = selected.contains(&key(path));
            let focused = active.as_ref() == Some(&key(path));
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| key(path));
            let parent = path.parent().map(key).unwrap_or_default();
            let is_dir = path.is_dir();
            div()
                .id(("shelf-row", index))
                .debug_selector(move || format!("shelf-row-{index}"))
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
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |pane, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pane.open_shelf_menu(Some(index), event.position, cx);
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
                .on_click(cx.listener(move |pane, event: &ClickEvent, window, cx| {
                    let ClickEvent::Mouse(mouse) = event else {
                        return;
                    };
                    if mouse.up.button != MouseButton::Left {
                        return;
                    }
                    let modifiers = mouse.up.modifiers;
                    pane.click_shelf_row(
                        index,
                        modifiers.shift,
                        modifiers.platform || modifiers.control,
                        cx,
                    );
                    if mouse.up.click_count >= 2 {
                        pane.open_selected_shelf_items(window, cx);
                    }
                }))
                .into_any_element()
        })
        .collect();
    let empty = page.shelf.entries.is_empty() && page.shelf.loaded;
    let loading = !page.shelf.loaded;
    let busy = page.shelf.busy;

    div()
        .id("shelf-view")
        .debug_selector(|| "shelf-view".to_string())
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
                        .child(t!("Nome")),
                )
                .child(div().flex_1().min_w(px(0.0)).child(t!("Local original"))),
        )
        .child(
            div()
                .id("shelf-rows")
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
                                    .path(SharedString::from("icons/archive.svg"))
                                    .size_8()
                                    .text_color(rgb(theme::muted())),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(theme::muted()))
                                    .child(t!("Nenhum item na prateleira.")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child(tf!(
                                        "Arraste arquivos ou pastas para cá, ou envie a seleção com {keys}.",
                                        keys = crate::explorer::commands::keys_of(
                                            nohrs_core::shortcuts::Action::ShelfAdd
                                        )
                                    )),
                            ),
                    )
                })
                // A press that reaches the room itself, not a row, is on empty
                // space: the picks drop, and a right click there is the
                // shelf's own menu.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|pane, _event, _window, cx| pane.clear_shelf_selection(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|pane, event: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        pane.open_shelf_menu(None, event.position, cx);
                    }),
                )
                // A drop of files from another program, or a drag out of the
                // listing, parks their paths.
                .drag_over::<ExternalPaths>(|style, _, _, _| {
                    style
                        .bg(rgb(theme::accent_subtle()))
                        .border_2()
                        .border_color(rgb(theme::accent()))
                })
                .on_drop(cx.listener(|pane, paths: &ExternalPaths, _window, cx| {
                    pane.add_paths_to_shelf(paths.paths().to_vec(), cx);
                }))
                .when(busy, |this| this.opacity(0.6)),
        )
        .children(menu_layer(page, window, cx))
        .into_any_element()
}

/// The open menu, if any: the row's or the room's, drawn by
/// [`super::place_menu`].
fn menu_layer(
    page: &ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    use super::place_menu::{Entry, Row, separator};
    use crate::explorer::commands::keys_of;
    use nohrs_core::shortcuts::Action;

    let menu = page.shelf.menu.as_ref()?;
    let rows: Vec<Row> = match menu.target {
        Some(_) => vec![
            Row::Entry(
                Entry::new("shelf-menu-open", t!("Abrir"), |pane, _, window, cx| {
                    pane.close_shelf_menu(cx);
                    pane.open_selected_shelf_items(window, cx);
                })
                .keys("Enter"),
            ),
            Row::Entry(
                Entry::new("shelf-menu-remove", t!("Remover"), |pane, _, _, cx| {
                    pane.close_shelf_menu(cx);
                    pane.remove_selected_shelf_items(cx);
                })
                .keys(keys_of(Action::Trash))
                .danger(),
            ),
            separator(),
            Row::Entry(
                Entry::new(
                    "shelf-menu-copy-path",
                    t!("Copiar caminho"),
                    |pane, _, _, cx| pane.copy_shelf_paths(cx),
                )
                .keys(keys_of(Action::CopyPath)),
            ),
        ],
        None => {
            let anything = !page.shelf.entries.is_empty();
            vec![
                Row::Entry(
                    Entry::new("shelf-menu-refresh", t!("Atualizar"), |pane, _, _, cx| {
                        pane.close_shelf_menu(cx);
                        pane.reload(cx);
                    })
                    .keys(keys_of(Action::Refresh)),
                ),
                Row::Entry(
                    Entry::new(
                        "shelf-menu-select-all",
                        t!("Selecionar tudo"),
                        |pane, _, _, cx| {
                            pane.close_shelf_menu(cx);
                            pane.select_all_shelf(cx);
                        },
                    )
                    .keys(keys_of(Action::SelectAll))
                    .enabled(anything),
                ),
                separator(),
                Row::Entry(
                    Entry::new(
                        "shelf-menu-open-all",
                        t!("Abrir todos"),
                        |pane, _, window, cx| {
                            pane.close_shelf_menu(cx);
                            pane.open_all_shelf_items(window, cx);
                        },
                    )
                    .enabled(anything),
                ),
                Row::Entry(
                    Entry::new(
                        "shelf-menu-remove-all",
                        t!("Remover todos"),
                        |pane, _, _, cx| {
                            pane.close_shelf_menu(cx);
                            pane.remove_all_shelf_items(cx);
                        },
                    )
                    .danger()
                    .enabled(anything),
                ),
            ]
        }
    };
    Some(super::place_menu::render(
        "shelf-menu",
        menu.position,
        rows,
        |pane, cx| pane.close_shelf_menu(cx),
        window,
        cx,
    ))
}

impl ExplorerPane {
    /// "Copiar caminho": the picked entries' paths, one per line.
    fn copy_shelf_paths(&mut self, cx: &mut Context<Self>) {
        self.close_shelf_menu(cx);
        let paths: Vec<String> = self.shelf.picked().iter().map(|path| key(path)).collect();
        if paths.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{SHELF, is_location};

    #[test]
    fn the_shelf_has_an_address_of_its_own() {
        assert!(is_location(SHELF));
        assert!(is_location(&SHELF.to_uppercase()));
        assert!(!is_location(r"C:\Prateleira"));
        assert!(!is_location(""));
    }
}
