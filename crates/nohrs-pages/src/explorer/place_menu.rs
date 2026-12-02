//! The small menu a virtual place draws over its own listing — the Recycle
//! Bin's, the shelf's.
//!
//! It is the listing's context menu in look (`view::menu`) at the pointer: a
//! panel of rows, a line between groups, and a tick column for the row that is
//! in use. Where it lands and how it stays inside the window is this module's
//! business; what the rows are and what they do is the place's, handed over as
//! [`Row`]s. It is drawn in the window's deferred layer, so no bar or pane
//! clips it, and a press anywhere else — or the place's own Escape — closes it.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Icon, IconName};
use nohrs_ui::theme::theme;

use super::ExplorerPane;

const WIDTH: f32 = 236.0;
const ROW: f32 = 30.0;
const SEPARATOR: f32 = 9.0;
const PADDING: f32 = 4.0;
const MARGIN: f32 = 8.0;

/// What a row does when it is clicked.
pub(crate) type Action =
    Box<dyn Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>)>;

/// One row of the menu: its label, the keys that do the same from the listing,
/// whether it is the destructive kind, whether it can act, and whether it is
/// the one in use.
pub(crate) struct Entry {
    id: &'static str,
    label: String,
    shortcut: String,
    danger: bool,
    enabled: bool,
    checked: bool,
    action: Action,
}

impl Entry {
    pub(crate) fn new(
        id: &'static str,
        label: impl Into<String>,
        action: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>)
        + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            shortcut: String::new(),
            danger: false,
            enabled: true,
            checked: false,
            action: Box::new(action),
        }
    }

    /// The keys the same thing answers to on the listing, shown at the right.
    pub(crate) fn keys(mut self, shortcut: &str) -> Self {
        self.shortcut = shortcut.to_string();
        self
    }

    /// Drawn in the danger colour: the row destroys or forgets something.
    pub(crate) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Whether the row can act at all; a row that cannot is drawn muted and
    /// takes no click.
    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Ticks the row, for the one of a group in use (the order a list is in).
    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
}

/// What a menu holds: entries and the lines between groups.
pub(crate) enum Row {
    Entry(Entry),
    Separator,
}

/// A line between two groups of rows.
pub(crate) fn separator() -> Row {
    Row::Separator
}

/// Draws `rows` at `position` (window coordinates) as the menu called `name`
/// (also the debug selector tests look for), closed by a press outside it.
pub(crate) fn render(
    name: &'static str,
    position: Point<Pixels>,
    rows: Vec<Row>,
    close: impl Fn(&mut ExplorerPane, &mut Context<ExplorerPane>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let viewport = window.viewport_size();
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));

    let entries = rows
        .iter()
        .filter(|row| matches!(row, Row::Entry(_)))
        .count() as f32;
    let separators = rows.len() as f32 - entries;
    let height = PADDING * 2.0 + entries * ROW + separators * SEPARATOR;
    // Kept on screen: put back inside the window's edges when the press was
    // near one, as the Shell's own menus are.
    let x = f32::from(position.x).min(vw - WIDTH - MARGIN).max(MARGIN);
    let mut y = f32::from(position.y);
    if y + height > vh - MARGIN {
        y = (y - height).max(MARGIN);
    }

    let backdrop = div()
        .id(SharedString::from(format!("{name}-backdrop")))
        .absolute()
        .top_0()
        .left_0()
        .w(px(vw))
        .h(px(vh))
        .occlude();
    let outside = close.clone();
    let backdrop = backdrop
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |pane, _, _, cx| outside(pane, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |pane, _, _, cx| close(pane, cx)),
        );

    deferred(
        anchored()
            .position_mode(AnchoredPositionMode::Window)
            .position(point(px(0.0), px(0.0)))
            .child(
                div().w(px(vw)).h(px(vh)).child(backdrop).child(
                    div()
                        .id(SharedString::from(format!("{name}-panel")))
                        .debug_selector(move || name.to_string())
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(WIDTH))
                        .p(px(PADDING))
                        .flex()
                        .flex_col()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(rgb(theme::border()))
                        .bg(rgb(theme::bg_secondary()))
                        .shadow_xl()
                        .occlude()
                        .children(rows.into_iter().map(|row| match row {
                            Row::Entry(entry) => entry_row(entry, cx).into_any_element(),
                            Row::Separator => separator_row(),
                        })),
                ),
            ),
    )
    .with_priority(10)
    .into_any_element()
}

/// One entry as a row: the tick column, the label, and the keys at the right.
fn entry_row(entry: Entry, cx: &mut Context<ExplorerPane>) -> Stateful<Div> {
    let Entry {
        id,
        label,
        shortcut,
        danger,
        enabled,
        checked,
        action,
    } = entry;
    div()
        .id(id)
        .h(px(ROW))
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
                .on_click(
                    cx.listener(move |pane, event, window, cx| (action)(pane, event, window, cx)),
                )
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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

fn separator_row() -> AnyElement {
    div()
        .h(px(SEPARATOR))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(8.0))
        .child(div().w_full().h(px(1.0)).bg(rgb(theme::border())))
        .into_any_element()
}
