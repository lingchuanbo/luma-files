//! The shelf panel: the paths parked on the shelf, shown over the pane like the
//! Recycle Bin panel.
//!
//! A shelf row is an address. Opening it goes there (or to the folder of a file
//! and selects it), removing it forgets the address, and clearing empties the
//! list — nothing on disk is touched. The panel is reached from the sidebar's
//! place and from the command palette (`Enviar para a prateleira`,
//! `Abrir a prateleira`).

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Icon;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::shelf::Shelf;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The sidebar place's parsing name for the shelf; it is not a Shell folder, so
/// the string only has to be unique.
pub(crate) const SHELF: &str = "nohrs:shelf";

#[derive(Default)]
pub(crate) struct State {
    pub(crate) entries: Vec<std::path::PathBuf>,
    pub(crate) selected: Option<usize>,
    loaded: bool,
    notice: Option<String>,
}

impl ExplorerPane {
    /// Opens the panel and reads the shelf file.
    pub(crate) fn open_shelf(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.shelf.is_some() {
            return;
        }
        self.shelf = Some(State::default());
        self.reload_shelf(cx);
        cx.notify();
    }

    /// Escape: closes the panel and gives the keyboard back to the listing.
    pub(crate) fn close_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shelf.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    pub(crate) fn shelf_open(&self) -> bool {
        self.shelf.is_some()
    }

    pub(crate) fn select_shelf_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(state) = self.shelf.as_mut() else {
            return;
        };
        state.selected = (state.selected != Some(index)).then_some(index);
        cx.notify();
    }

    /// Enter in the panel: goes to the selected address.
    pub(crate) fn open_selected_shelf_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_shelf_path() else {
            return;
        };
        self.close_shelf(window, cx);
        if path.is_dir() {
            self.change_dir(path.to_string_lossy().into_owned(), window, cx);
        } else if path.is_file() {
            let folder = path
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned());
            if let Some(folder) = folder {
                self.change_dir(folder, window, cx);
            }
        } else {
            self.set_status(
                StatusLevel::Error,
                tf!("Não está mais no disco: {path}", path = path.display()),
            );
            cx.notify();
        }
    }

    /// "Remover": forgets the selected address.
    pub(crate) fn remove_selected_shelf_item(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_shelf_path() else {
            return;
        };
        let mut shelf = Shelf::open();
        shelf.remove(&path);
        self.write_shelf(
            shelf,
            Some(
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
            ),
            cx,
        );
    }

    /// "Limpar a prateleira": forgets every address.
    pub(crate) fn clear_shelf(&mut self, cx: &mut Context<Self>) {
        let mut shelf = Shelf::open();
        shelf.clear();
        self.write_shelf(shelf, None, cx);
    }

    /// The palette's and the shortcut's "Enviar para a prateleira": parks the
    /// current selection.
    pub(crate) fn add_selection_to_shelf(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<std::path::PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        self.add_to_shelf(paths, cx);
    }

    fn add_to_shelf(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            self.set_status(
                StatusLevel::Info,
                t!("Selecione um item para enviar à prateleira.").to_string(),
            );
            cx.notify();
            return;
        }
        let count = paths.len();
        let mut shelf = Shelf::open();
        let added = shelf.add(paths);
        let task = cx.background_spawn(async move { shelf.save() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                match &result {
                    Ok(()) => pane.set_status(
                        StatusLevel::Info,
                        tf!("Enviado para a prateleira: {n}", n = added),
                    ),
                    Err(error) => {
                        pane.set_status(StatusLevel::Error, error.to_string());
                    }
                }
                // The first send with rows already there but nothing new still
                // tells the user what happened.
                if added == 0 && result.is_ok() {
                    pane.set_status(
                        StatusLevel::Info,
                        tf!("Já estava na prateleira: {n}", n = count),
                    );
                }
                if pane.shelf.is_some() {
                    pane.reload_shelf(cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }

    fn selected_shelf_path(&self) -> Option<std::path::PathBuf> {
        let state = self.shelf.as_ref()?;
        state
            .selected
            .and_then(|index| state.entries.get(index))
            .cloned()
    }

    fn write_shelf(
        &mut self,
        shelf: Shelf,
        removed: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_spawn(async move { shelf.save() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                if let Err(error) = result {
                    pane.set_status(StatusLevel::Error, error.to_string());
                } else if let Some(name) = removed {
                    pane.set_status(
                        StatusLevel::Info,
                        tf!(
                            "Removido da prateleira: {name}",
                            name = name.unwrap_or_default()
                        ),
                    );
                } else {
                    pane.set_status(StatusLevel::Info, t!("Prateleira limpa.").to_string());
                }
                pane.reload_shelf(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }

    fn reload_shelf(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let mut shelf = Shelf::open();
            // A row whose folder was deleted while it sat on the shelf goes: the
            // shelf is a set of places to go, not a record of them.
            shelf.prune_missing();
            let _ = shelf.save();
            shelf.entries().to_vec()
        });
        cx.spawn(async move |this, cx| {
            let entries = task.await;
            this.update(cx, |pane, cx| {
                let Some(state) = pane.shelf.as_mut() else {
                    return;
                };
                state.loaded = true;
                state.entries = entries;
                state.selected = None;
                state.notice = None;
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// A small button of the panel's footer; inert when `enabled` is false.
fn footer_button(
    id: &'static str,
    label: &'static str,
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

/// The panel's overlay, or `None` while it is closed.
pub(crate) fn render(
    page: &ExplorerPane,
    _window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.shelf.as_ref()?;
    let selected = state.selected;
    let rows = state.entries.iter().enumerate().map(|(index, path)| {
        let chosen = selected == Some(index);
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let parent = path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        div()
            .id(ElementId::NamedInteger("shelf-row".into(), index as u64))
            .h(px(30.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(5.0))
            .text_sm()
            .cursor_pointer()
            .when(chosen, |this| {
                this.bg(rgb(theme::accent_subtle()))
                    .text_color(rgb(theme::accent()))
            })
            .when(!chosen, |this| {
                this.text_color(rgb(theme::fg()))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .child(div().flex_shrink_0().w(px(240.0)).truncate().child(name))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(parent),
            )
            .on_click(
                cx.listener(move |pane, _event, _window, cx| pane.select_shelf_item(index, cx)),
            )
    });
    let has_selection = selected.is_some();
    let empty = state.entries.is_empty() && state.loaded;
    Some(
        div()
            .id("shelf-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _event, window, cx| pane.close_shelf(window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(72.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("shelf-card")
                            .w(px(680.0))
                            .max_h(px(560.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(rgb(theme::bg_secondary()))
                            .border_1()
                            .border_color(rgb(theme::border_hover()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_pane, _event, _window, cx| cx.stop_propagation()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(4.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_lg()
                                            .child(
                                                Icon::new(Icon::empty())
                                                    .path("icons/archive.svg")
                                                    .size_5(),
                                            )
                                            .child(t!("Prateleira")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(theme::muted()))
                                            .child(tf!("{n} itens", n = state.entries.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(4.0))
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child(t!(
                                        "A prateleira guarda caminhos, não cópias: os arquivos continuam onde estão."
                                    )),
                            )
                            .when_some(state.notice.clone(), |this, notice| {
                                this.child(
                                    div()
                                        .px(px(6.0))
                                        .text_xs()
                                        .text_color(rgb(theme::danger()))
                                        .child(notice),
                                )
                            })
                            .when(empty, |this| {
                                this.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(10.0))
                                        .text_sm()
                                        .text_color(rgb(theme::muted()))
                                        .child(t!("Nenhum item na prateleira.")),
                                )
                            })
                            .children(rows)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .mt(px(4.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(footer_button(
                                                "shelf-open",
                                                t!("Abrir"),
                                                false,
                                                has_selection,
                                                |pane, _event, window, cx| {
                                                    pane.open_selected_shelf_item(window, cx)
                                                },
                                                cx,
                                            ))
                                            .child(footer_button(
                                                "shelf-remove",
                                                t!("Remover"),
                                                false,
                                                has_selection,
                                                |pane, _event, _window, cx| {
                                                    pane.remove_selected_shelf_item(cx)
                                                },
                                                cx,
                                            ))
                                            .child(footer_button(
                                                "shelf-clear",
                                                t!("Limpar a prateleira"),
                                                true,
                                                !state.entries.is_empty(),
                                                |pane, _event, _window, cx| pane.clear_shelf(cx),
                                                cx,
                                            )),
                                    )
                                    .child(footer_button(
                                        "shelf-close",
                                        t!("Fechar"),
                                        false,
                                        true,
                                        |pane, _event, window, cx| pane.close_shelf(window, cx),
                                        cx,
                                    )),
                            ),
                    ),
            )
            .into_any_element(),
    )
}
