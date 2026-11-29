//! The Recycle Bin, shown in the window instead of handed to Explorer: every
//! trashed item with where it came from and when, and the two things one ever
//! wants there — put one back, or throw it away for good.
//!
//! It is drawn over the pane like the command palette (a panel, not a dialog),
//! so the list stays under our own keys: Escape closes it, Enter restores the
//! selected item and Delete deletes it permanently. The listing itself is the
//! trash store from `nohrs-services`, the same one the sidebar's place and
//! `noh trash` use.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Icon;
use nohrs_core::errors::Error;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::trash::{self, Item};
use nohrs_ui::components::file_list::format_date;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The Shell's parsing name for the Recycle Bin, which is how the sidebar's
/// place reaches it.
pub(crate) const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

#[derive(Default)]
pub(crate) struct State {
    pub(crate) items: Vec<Item>,
    pub(crate) selected: Option<usize>,
    busy: bool,
    loaded: bool,
    notice: Option<String>,
}

#[derive(Clone, Copy)]
enum Operation {
    Restore,
    Purge,
    Empty,
}

fn open_store() -> Result<Box<dyn trash::Store>, Error> {
    trash::default_store(|| Err(Error::Other("the trash ledger is not open".to_string())))
}

impl ExplorerPane {
    /// Opens the panel and asks the trash what it holds.
    pub(crate) fn open_recycle_bin(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.recycle_bin.is_some() {
            return;
        }
        self.recycle_bin = Some(State::default());
        self.reload_recycle_bin(cx);
        cx.notify();
    }

    /// Escape: closes the panel and gives the keyboard back to the listing.
    pub(crate) fn close_recycle_bin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recycle_bin.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    pub(crate) fn recycle_bin_open(&self) -> bool {
        self.recycle_bin.is_some()
    }

    pub(crate) fn select_recycle_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(state) = self.recycle_bin.as_mut() else {
            return;
        };
        state.selected = (state.selected != Some(index)).then_some(index);
        cx.notify();
    }

    /// Enter in the panel: puts the selected item back where it came from.
    pub(crate) fn restore_selected_recycle_item(&mut self, cx: &mut Context<Self>) {
        self.run_recycle_operation(Operation::Restore, cx);
    }

    /// Delete in the panel: the selected item leaves the trash for good.
    pub(crate) fn purge_selected_recycle_item(&mut self, cx: &mut Context<Self>) {
        self.run_recycle_operation(Operation::Purge, cx);
    }

    /// "Empty the Recycle Bin": everything in it, gone for good.
    pub(crate) fn empty_recycle_bin(&mut self, cx: &mut Context<Self>) {
        self.run_recycle_operation(Operation::Empty, cx);
    }

    fn selected_item(&self) -> Option<Item> {
        let state = self.recycle_bin.as_ref()?;
        state
            .selected
            .and_then(|index| state.items.get(index))
            .cloned()
    }

    fn reload_recycle_bin(&mut self, cx: &mut Context<Self>) {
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
                let Some(state) = pane.recycle_bin.as_mut() else {
                    return;
                };
                state.loaded = true;
                match result {
                    Ok(items) => {
                        tracing::debug!(count = items.len(), "recycle bin listed");
                        state.items = items;
                        state.selected = None;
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

    fn run_recycle_operation(&mut self, operation: Operation, cx: &mut Context<Self>) {
        let Some(state) = self.recycle_bin.as_ref() else {
            return;
        };
        if state.busy {
            return;
        }
        let items: Vec<Item> = match operation {
            Operation::Empty => state.items.clone(),
            Operation::Restore | Operation::Purge => match self.selected_item() {
                Some(item) => vec![item],
                None => return,
            },
        };
        if items.is_empty() {
            return;
        }
        let single = items.first().cloned();
        if let Some(state) = self.recycle_bin.as_mut() {
            state.busy = true;
            state.notice = None;
        }
        cx.notify();
        let task = cx.background_spawn(async move {
            trash::on_own_thread(move || {
                let mut store = open_store()?;
                let mut failures = Vec::new();
                for item in &items {
                    let result = match operation {
                        Operation::Restore => store.restore(item),
                        Operation::Purge | Operation::Empty => store.purge(item),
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
                if let Some(state) = pane.recycle_bin.as_mut() {
                    state.busy = false;
                }
                let name = single
                    .as_ref()
                    .and_then(|item| item.original_path.file_name())
                    .map(|name| name.to_string_lossy().into_owned());
                match failures.first() {
                    Some(failure) => pane.set_status(StatusLevel::Error, failure.clone()),
                    None => match operation {
                        Operation::Restore => pane.set_status(
                            StatusLevel::Info,
                            tf!("Restaurado: {name}", name = name.unwrap_or_default()),
                        ),
                        Operation::Purge => pane.set_status(
                            StatusLevel::Info,
                            tf!(
                                "Excluído definitivamente: {name}",
                                name = name.unwrap_or_default()
                            ),
                        ),
                        Operation::Empty => {
                            pane.set_status(StatusLevel::Info, t!("Lixeira esvaziada.").to_string())
                        }
                    },
                }
                pane.reload_recycle_bin(cx);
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
    let state = page.recycle_bin.as_ref()?;
    let selected = state.selected;
    let rows = state.items.iter().enumerate().map(|(index, item)| {
        let chosen = selected == Some(index);
        let name = item.file_name();
        let parent = item
            .original_path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        let deleted = u64::try_from(item.deleted_at_unix.max(0)).unwrap_or(0);
        div()
            .id(ElementId::NamedInteger(
                "recycle-bin-row".into(),
                index as u64,
            ))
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
            .child(div().flex_shrink_0().w(px(260.0)).truncate().child(name))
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
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(format_date(&deleted)),
            )
            .on_click(
                cx.listener(move |pane, _event, _window, cx| pane.select_recycle_item(index, cx)),
            )
    });
    let has_selection = selected.is_some();
    let busy = state.busy;
    let empty = state.items.is_empty() && state.loaded;
    Some(
        div()
            .id("recycle-bin-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _event, window, cx| pane.close_recycle_bin(window, cx)),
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
                            .id("recycle-bin-card")
                            .w(px(720.0))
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
                                                    .path("icons/trash-2.svg")
                                                    .size_5(),
                                            )
                                            .child(t!("Lixeira")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(theme::muted()))
                                            .child(tf!("{n} itens", n = state.items.len())),
                                    ),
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
                                        .child(t!("Nenhum item na Lixeira.")),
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
                                                "recycle-bin-restore",
                                                t!("Restaurar"),
                                                false,
                                                has_selection && !busy,
                                                |pane, _event, _window, cx| {
                                                    pane.restore_selected_recycle_item(cx)
                                                },
                                                cx,
                                            ))
                                            .child(footer_button(
                                                "recycle-bin-purge",
                                                t!("Excluir definitivamente"),
                                                true,
                                                has_selection && !busy,
                                                |pane, _event, _window, cx| {
                                                    pane.purge_selected_recycle_item(cx)
                                                },
                                                cx,
                                            ))
                                            .child(footer_button(
                                                "recycle-bin-empty",
                                                t!("Esvaziar a Lixeira"),
                                                true,
                                                !state.items.is_empty() && !busy,
                                                |pane, _event, _window, cx| {
                                                    pane.empty_recycle_bin(cx)
                                                },
                                                cx,
                                            )),
                                    )
                                    .child(footer_button(
                                        "recycle-bin-close",
                                        t!("Fechar"),
                                        false,
                                        true,
                                        |pane, _event, window, cx| {
                                            pane.close_recycle_bin(window, cx)
                                        },
                                        cx,
                                    )),
                            ),
                    ),
            )
            .into_any_element(),
    )
}
