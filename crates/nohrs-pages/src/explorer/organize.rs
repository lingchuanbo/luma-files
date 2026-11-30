//! The organizer's preview: what the `[organize]` rules would do to the folder
//! on screen, before anything moves.
//!
//! The plan comes from `nohrs-services` (pure: it reads the folder, matches the
//! rules and returns moves and skip reasons). Applying it moves through the
//! same `move_path_no_replace` the rest of the window uses, records the batch on
//! the undo stack, and reloads the listing. Nothing moves until Apply.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Icon;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::ops;
use nohrs_services::fs::organize::{self, Plan};
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The preview's state while it is open.
#[derive(Default)]
pub(crate) struct State {
    /// What the rules would do.
    pub(crate) plan: Plan,
    /// The plan has been read (an empty one is "nothing to move", not "loading").
    pub(crate) loaded: bool,
    /// Apply is running and must not run twice.
    busy: bool,
}

impl ExplorerPane {
    /// Opens the preview for the current folder. With no rules there is nothing
    /// to preview, so it says so in the status bar instead of opening.
    pub(crate) fn open_organize(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.organize_rules.is_empty() {
            self.set_status(
                StatusLevel::Info,
                t!("Nenhuma regra configurada: defina [organize] rules no config.toml.")
                    .to_string(),
            );
            cx.notify();
            return;
        }
        if self.organize.is_some() {
            return;
        }
        let folder = self.cwd.clone();
        let rules = self.organize_rules.clone();
        self.organize = Some(State::default());
        let task = cx.background_spawn(async move {
            let candidates = organize::candidates(Path::new(&folder))?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0);
            organize::plan(Path::new(&folder), &candidates, &rules, now)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                match result {
                    Ok(plan) => {
                        if let Some(state) = pane.organize.as_mut() {
                            state.plan = plan;
                            state.loaded = true;
                        }
                    }
                    Err(error) => {
                        pane.organize = None;
                        pane.set_status(
                            StatusLevel::Error,
                            tf!("Não foi possível organizar: {error}", error = error),
                        );
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }

    /// Escape: closes the preview without moving anything.
    pub(crate) fn close_organize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.organize.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    pub(crate) fn organize_open(&self) -> bool {
        self.organize.is_some()
    }

    /// Enter or the Apply button: moves everything the plan lists, on a worker
    /// thread, and puts the batch on the undo stack.
    pub(crate) fn apply_organize(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.organize.as_ref() else {
            return;
        };
        if state.busy || state.plan.moves.is_empty() {
            return;
        }
        let moves = state.plan.moves.clone();
        let count = moves.len();
        if let Some(state) = self.organize.as_mut() {
            state.busy = true;
        }
        cx.notify();
        let task = cx.background_spawn(async move {
            let mut pairs = Vec::new();
            let mut failures = Vec::new();
            for planned in moves {
                // The plan puts entries in folders that do not exist yet; the
                // move itself does not create them.
                if let Some(parent) = planned.to.parent()
                    && let Err(error) = std::fs::create_dir_all(parent)
                {
                    failures.push(format!("{}: {error}", parent.display()));
                    continue;
                }
                match ops::move_path_no_replace(&planned.from, &planned.to) {
                    Ok(_) => pairs.push((planned.from, planned.to)),
                    Err(error) => failures.push(format!("{}: {error}", planned.from.display())),
                }
            }
            (pairs, failures)
        });
        cx.spawn(async move |this, cx| {
            let (pairs, failures) = task.await;
            this.update(cx, |pane, cx| {
                if !pairs.is_empty() {
                    super::undo::record(super::undo::Op::Transferred {
                        kind: super::undo::TransferKind::Move,
                        pairs,
                    });
                }
                match failures.first() {
                    Some(failure) => pane.set_status(StatusLevel::Error, failure.clone()),
                    None => {
                        pane.set_status(StatusLevel::Info, tf!("Organizado: {n} itens", n = count))
                    }
                }
                pane.organize = None;
                pane.reload(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// A small button of the preview's footer; inert when `enabled` is false.
fn footer_button(
    id: &'static str,
    label: &'static str,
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
        .border_color(rgb(theme::border_hover()))
        .text_color(rgb(theme::fg()))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(on_click))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label)
}

/// The preview's overlay, or `None` while it is closed.
pub(crate) fn render(
    page: &ExplorerPane,
    _window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.organize.as_ref()?;
    let moves = state.plan.moves.clone();
    let skipped = state.plan.skipped.clone();
    let rows = moves.iter().enumerate().map(|(index, planned)| {
        let from = planned
            .from
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let to = planned.to.to_string_lossy().into_owned();
        div()
            .id(ElementId::NamedInteger("organize-row".into(), index as u64))
            .h(px(30.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(5.0))
            .text_sm()
            .text_color(rgb(theme::fg()))
            .child(div().flex_shrink_0().w(px(240.0)).truncate().child(from))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .flex_shrink_0()
                    .child("→"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(theme::fg_secondary()))
                    .child(to),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(160.0))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(theme::muted()))
                    .child(planned.rule.clone()),
            )
    });
    let has_skipped = !skipped.is_empty();
    let skipped_rows: Vec<Div> = skipped
        .iter()
        .map(|(name, reason)| {
            div()
                .h(px(24.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(rgb(theme::danger()))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(240.0))
                        .truncate()
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(reason.clone()),
                )
        })
        .collect::<Vec<Div>>();
    let busy = state.busy;
    let empty = state.loaded && moves.is_empty() && skipped.is_empty();
    Some(
        div()
            .id("organize-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _event, window, cx| pane.close_organize(window, cx)),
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
                            .id("organize-card")
                            .w(px(760.0))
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
                                            .child(t!("Organizar a pasta")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(theme::muted()))
                                            .child(tf!("{n} itens serão movidos", n = moves.len())),
                                    ),
                            )
                            .when(empty, |this| {
                                this.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(10.0))
                                        .text_sm()
                                        .text_color(rgb(theme::muted()))
                                        .child(t!("Nada a mover nesta pasta.")),
                                )
                            })
                            .children(rows)
                            .when(has_skipped, |this| {
                                this.child(
                                    div()
                                        .px(px(4.0))
                                        .pt(px(6.0))
                                        .text_xs()
                                        .text_color(rgb(theme::muted()))
                                        .child("—"),
                                )
                            })
                            .children(skipped_rows)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .mt(px(4.0))
                                    .child(div().flex().items_center().gap_2().child(
                                        footer_button(
                                            "organize-apply",
                                            t!("Aplicar"),
                                            !moves.is_empty() && !busy,
                                            |pane, _event, _window, cx| pane.apply_organize(cx),
                                            cx,
                                        ),
                                    ))
                                    .child(footer_button(
                                        "organize-cancel",
                                        t!("Fechar"),
                                        true,
                                        |pane, _event, window, cx| pane.close_organize(window, cx),
                                        cx,
                                    )),
                            ),
                    ),
            )
            .into_any_element(),
    )
}
