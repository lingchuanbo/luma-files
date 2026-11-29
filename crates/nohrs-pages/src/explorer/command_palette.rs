//! The command palette (Ctrl+Shift+P): every command the shortcut table knows,
//! filtered while typing, and run without leaving the keyboard.
//!
//! It is drawn over the pane rather than opened as a dialog: a dialog's own key
//! context would take the arrows the list needs. The field keeps the focus, so
//! typing filters, the arrows move the selection, Enter runs it and Escape
//! closes.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use nohrs_core::i18n::tr;
use nohrs_core::shortcuts::{self, Action};
use nohrs_core::t;
use nohrs_ui::theme::theme;

use super::page;
use super::state::ExplorerPane;

/// How many commands the list shows at once.
const VISIBLE: usize = 10;

/// The palette while it is open.
pub(crate) struct State {
    pub(crate) input: Entity<InputState>,
    query: String,
    selected: usize,
    _subscription: Subscription,
}

impl ExplorerPane {
    /// Ctrl+Shift+P: opens the palette, over the listing and empty again.
    pub(crate) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |pane, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(state) = pane.command_palette.as_mut() {
                        state.query = input.read(cx).value().to_string();
                        state.selected = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => pane.run_palette_selection(window, cx),
                _ => {}
            },
        );
        self.command_palette = Some(State {
            input: input.clone(),
            query: String::new(),
            selected: 0,
            _subscription: subscription,
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Closes the palette without running anything, and hands the keyboard back
    /// to the listing.
    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    /// Whether the palette is open; its keys belong to it while it is.
    pub(crate) fn command_palette_open(&self) -> bool {
        self.command_palette.is_some()
    }

    /// Moves the selected row by `delta`, wrapping at the ends.
    pub(crate) fn move_palette_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(state) = self.command_palette.as_mut() else {
            return;
        };
        let count = matching_actions(&state.query).len().min(VISIBLE);
        if count == 0 {
            return;
        }
        state.selected = ((state.selected as i32 + delta).rem_euclid(count as i32)) as usize;
        cx.notify();
    }

    fn run_palette_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self
            .command_palette
            .as_ref()
            .and_then(|state| matching_actions(&state.query).get(state.selected).copied())
        else {
            return;
        };
        self.close_command_palette(window, cx);
        self.run_palette_action(action, window, cx);
    }

    // Runs a command from the palette: the ones the pane answers itself, and the
    // page's own (tabs, panes) through the action system it already listens to.
    fn run_palette_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_shortcut(action, window, cx) {
            return;
        }
        dispatch_page_action(action, window, cx);
    }
}

fn dispatch_page_action(action: Action, window: &mut Window, cx: &mut Context<ExplorerPane>) {
    macro_rules! send {
        ($action:expr) => {
            window.dispatch_action(Box::new($action), cx)
        };
    }
    match action {
        Action::NewTab => send!(page::NewTab),
        Action::CloseTab => send!(page::CloseTab),
        Action::SplitVertical => send!(page::SplitVertical),
        Action::SplitHorizontal => send!(page::SplitHorizontal),
        Action::FocusPane1 => send!(page::FocusPane1),
        Action::FocusPane2 => send!(page::FocusPane2),
        Action::NextPane => send!(page::FocusNextPane),
        Action::PreviousPane => send!(page::FocusPrevPane),
        Action::ToggleSidebar => send!(page::ToggleSidebar),
        Action::MoveTabToRightPane => send!(page::MoveTabToRightPane),
        Action::MoveTabToLeftPane => send!(page::MoveTabToLeftPane),
        Action::OpenFolderInRightPane => send!(page::OpenFolderInRightPane),
        Action::OpenFolderInLeftPane => send!(page::OpenFolderInLeftPane),
        Action::SwapPanes => send!(page::SwapPanes),
        Action::NextTab => send!(page::NextTab),
        Action::PreviousTab => send!(page::PreviousTab),
        Action::TabMenu => send!(page::TabMenu),
        Action::ShowShortcuts => send!(page::ShowShortcuts),
        Action::SearchHere => send!(page::SearchHere),
        Action::ToggleTerminal => send!(page::ToggleTerminal),
        _ => {}
    }
}

/// The commands whose label, id or keys contain every word typed. The palette
/// itself is left out: running it from itself only closes and reopens it.
fn matching_actions(query: &str) -> Vec<Action> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.to_lowercase())
        .collect();
    shortcuts::ACTIONS
        .iter()
        .filter(|info| info.action != Action::CommandPalette)
        .filter(|info| {
            if words.is_empty() {
                return true;
            }
            let label = tr(info.label).to_lowercase();
            let keys = info.defaults.join(" ").to_lowercase();
            words.iter().all(|word| {
                label.contains(word) || keys.contains(word) || info.id.contains(word.as_str())
            })
        })
        .map(|info| info.action)
        .collect()
}

/// The palette's overlay, or `None` while it is closed.
pub(crate) fn render(
    page: &ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.command_palette.as_ref()?;
    let matches = matching_actions(&state.query);
    let selected = state.selected.min(matches.len().saturating_sub(1));
    let rows = matches
        .iter()
        .take(VISIBLE)
        .enumerate()
        .map(|(index, action)| {
            let info = shortcuts::info_of(*action);
            let chosen = index == selected;
            div()
                .id(ElementId::NamedInteger(
                    "command-palette-row".into(),
                    index as u64,
                ))
                .h(px(34.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .rounded(px(6.0))
                .text_sm()
                .when(chosen, |this| {
                    this.bg(rgb(theme::accent_subtle()))
                        .text_color(rgb(theme::accent()))
                })
                .when(!chosen, |this| {
                    this.text_color(rgb(theme::fg()))
                        .hover(|style| style.bg(rgb(theme::bg_hover())))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(tr(info.label)),
                )
                .when_some(info.defaults.first(), |this, keys| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child(*keys),
                    )
                })
                .on_click(cx.listener(move |pane, _event, window, cx| {
                    if let Some(state) = pane.command_palette.as_mut() {
                        state.selected = index;
                    }
                    pane.run_palette_selection(window, cx);
                }))
        });
    let empty = matches.is_empty();
    let _ = window;
    Some(
        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _event, window, cx| pane.close_command_palette(window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(96.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("command-palette-card")
                            .w(px(560.0))
                            .max_h(px(460.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p(px(10.0))
                            .rounded(px(10.0))
                            .bg(rgb(theme::bg_secondary()))
                            .border_1()
                            .border_color(rgb(theme::border_hover()))
                            .shadow_lg()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_page, _event, _window, cx| {
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .px(px(4.0))
                                    .py(px(2.0))
                                    .child(Input::new(&state.input).small()),
                            )
                            .when(empty, |this| {
                                this.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .text_sm()
                                        .text_color(rgb(theme::muted()))
                                        .child(t!("Nenhum comando encontrado.")),
                                )
                            })
                            .children(rows),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::matching_actions;
    use nohrs_core::shortcuts::Action;

    #[test]
    fn typing_filters_the_commands_by_name_keys_and_id() {
        let all = matching_actions("");
        assert!(
            all.len() > 40,
            "every command is offered while nothing is typed"
        );
        assert!(
            !all.contains(&Action::CommandPalette),
            "the palette leaves itself out"
        );

        // By the id, the shortcut, and the (Portuguese) label's words.
        assert!(matching_actions("paste").contains(&Action::Paste));
        assert!(matching_actions("f2").contains(&Action::Rename));
        assert!(matching_actions("ctrl-shift-c").contains(&Action::CopyPath));

        // Every word has to match, and nonsense finds nothing.
        assert!(matching_actions("ctrl-shift-c copy").contains(&Action::CopyPath));
        assert!(matching_actions("nonsense").is_empty());
    }
}
