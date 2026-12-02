//! The QuickMain pop-up: one level of the menu at a time, navigated by keyboard
//! or pointer.
//!
//! The window is a single panel rather than a stack of fly-outs. Choosing a
//! category moves the panel one level down and `Esc` back one level up, which is
//! the smallest thing that can walk an arbitrarily deep tree without managing a
//! window per level. §10's fly-out layout is a later refinement, not a
//! prerequisite for the menu being usable.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Context, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString, Subscription,
    Window, div, px, rgb, size,
};
use nohrs_ui::theme::theme;

use crate::config::{MenuNode, NodeKind, QuickMainConfig, RunMode};
use crate::menu::{self, Lookup};
use crate::placeholders::SelectionContext;
use crate::runner;
use crate::variables::VariableContext;

/// Creation flag that keeps the console window of the associated-file open from
/// flashing on screen.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Width of the panel.
pub const MENU_WIDTH: f32 = 320.0;

/// Radius of the menu's rounded corners, in logical pixels.
///
/// The window is clipped to this shape: a pop-up with no caption is not one the
/// compositor rounds on its own (it accepts the corner preference and ignores
/// it), so the window region is what rounds it. The panel's own content stays
/// square, because a rounded content would leave transparent pixels *inside*
/// the clipped shape and the desktop would show through them again.
pub const CORNER_RADIUS: f32 = 8.0;

/// Height of one menu row.
pub const ROW_HEIGHT: f32 = 30.0;
/// Height of the title strip above the rows.
pub const HEADER_HEIGHT: f32 = 34.0;
/// Height of the key-hint strip below the rows.
pub const FOOTER_HEIGHT: f32 = 26.0;
/// How many rows the panel shows before it scrolls.
pub const VISIBLE_ROWS: usize = 10;
/// How many rows' worth of height an empty menu asks for, so its message and the
/// file path have room.
const EMPTY_ROWS: usize = 4;
/// Height of the tallest panel.
pub const MAX_HEIGHT: f32 = HEADER_HEIGHT + ROW_HEIGHT * VISIBLE_ROWS as f32 + FOOTER_HEIGHT + 8.0;

/// The height a panel with `rows` entries wants, before the cap.
#[must_use]
pub fn panel_height(rows: usize) -> f32 {
    let shown = if rows == 0 {
        EMPTY_ROWS
    } else {
        rows.min(VISIBLE_ROWS)
    } as f32;
    HEADER_HEIGHT + ROW_HEIGHT * shown + FOOTER_HEIGHT + 8.0
}

/// Something the menu has to say on its own line: a configuration problem, or a
/// command that would not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The text shown.
    pub text: String,
    /// Whether it reports a failure (painted in the danger colour) rather than
    /// just a fact about the configuration.
    pub error: bool,
}

impl Notice {
    /// A failure.
    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }

    /// A note about the configuration that does not stop the menu being used.
    #[must_use]
    pub fn warning(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
        }
    }
}

/// The menu window's root view.
pub struct QuickMainView {
    config: Arc<QuickMainConfig>,
    selection: SelectionContext,
    /// The file the menu came from, shown when there is nothing to run.
    file: PathBuf,
    variables: VariableContext,
    focus_handle: FocusHandle,
    /// The indices walked from the root to the level being shown.
    trail: Vec<usize>,
    /// How deep the trail was when the menu was summoned.
    ///
    /// A chord that belongs to a category opens the menu at that category; `Esc`
    /// there closes the menu rather than walking up to a level the user never
    /// opened.
    base_depth: usize,
    selected: usize,
    /// Why each entry at the current level cannot be used, indexed the same way.
    availability: Vec<Option<String>>,
    notice: Option<Notice>,
    /// Whether the menu has been active at least once since it opened.
    ///
    /// Windows reports a window as inactive for the moment between being created
    /// and being activated; only a menu that was in front and then lost it —
    /// someone clicked the list behind it — is closed by the observer below.
    was_active: bool,
    /// Keeps the activation observer alive for as long as the view.
    _activation: Subscription,
}

impl QuickMainView {
    /// Builds the view at the root of `config`, or at `trail` when a category's
    /// own chord summoned it.
    pub fn new(
        config: Arc<QuickMainConfig>,
        selection: SelectionContext,
        file: PathBuf,
        trail: Vec<usize>,
        notice: Option<Notice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A trail that no longer names a category (the file changed under the
        // chord) falls back to the root rather than showing nothing.
        let trail = match config.node_at(&trail) {
            Some(node) if node.kind == NodeKind::Category => trail,
            _ => Vec::new(),
        };
        let base_depth = trail.len();
        let variables = crate::variables(cx);
        // A pop-up that is still open when something else takes the foreground
        // sits behind the window the person then works in: the chord opens on
        // top of it, the "menu" they press for is really the old one, and its
        // position is whatever the pointer was when it was first opened. The
        // real menus close when they lose the foreground; this one does too.
        let activation = cx.observe_window_activation(window, |view, window, _cx| {
            if window.is_window_active() {
                view.was_active = true;
            } else if view.was_active {
                window.remove_window();
            }
        });
        let mut view = Self {
            config,
            selection,
            file,
            variables,
            focus_handle: cx.focus_handle(),
            trail,
            base_depth,
            selected: 0,
            availability: Vec::new(),
            notice,
            was_active: false,
            _activation: activation,
        };
        view.refresh();
        // The same shape the quick-launch panel uses (docs/QuickMain-设计文档.md
        // §3.1): a window being built is not focus-enabled yet, so a `focus()`
        // here is silently dropped, and it is also the first moment a background
        // process can ask for the foreground. A menu that never asked came up
        // behind whatever was in front — invisible, though the window existed,
        // had painted and reported itself active — and the next press of the
        // chord only closed it again.
        cx.on_next_frame(window, |view, window, _cx| {
            window.focus(&view.focus_handle);
            window.activate_window();
            // The retrying version, when the binary installed one: Windows
            // only lets the foreground go to a process that keeps asking, and
            // a single `SetForegroundWindow` is refused often enough that the
            // menu came up behind the window it was summoned over.
            crate::take_foreground(window);
        });
        view
    }

    /// The file the menu was read from.
    #[must_use]
    pub fn file(&self) -> &std::path::Path {
        &self.file
    }

    /// The entries of the level being shown.
    #[must_use]
    pub fn nodes(&self) -> &[MenuNode] {
        self.config.level(&self.trail)
    }

    /// The names walked to reach the current level, for the title strip.
    #[must_use]
    pub fn breadcrumb(&self) -> Vec<SharedString> {
        (0..self.trail.len())
            .filter_map(|depth| self.config.node_at(&self.trail[..=depth]))
            .map(|node| SharedString::from(node.name.clone()))
            .collect()
    }

    /// Which row is selected.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Where the selection is in the tree, for tests and for the window's size.
    #[must_use]
    pub fn trail(&self) -> &[usize] {
        &self.trail
    }

    /// What the menu is telling the user, after a command that would not run.
    #[must_use]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Recomputes what each entry can do, and keeps the selection in range.
    fn refresh(&mut self) {
        let lookup = Lookup {
            selection: &self.selection,
            variables: &self.variables,
        };
        self.availability = self
            .nodes()
            .iter()
            .map(|node| menu::availability(node, &lookup).err())
            .collect();
        self.selected = self.selected.min(self.nodes().len().saturating_sub(1));
    }

    /// The height the panel needs for the level being shown.
    #[must_use]
    pub fn height(&self) -> f32 {
        panel_height(self.nodes().len())
    }

    fn resize(&self, window: &mut Window) {
        window.resize(size(px(MENU_WIDTH), px(self.height())));
    }

    /// Moves the selection by `delta` rows, clamped.
    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.nodes().len();
        if len == 0 {
            return;
        }
        let last = len - 1;
        let next = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected.saturating_add(delta as usize).min(last)
        };
        if next != self.selected {
            self.selected = next;
            cx.notify();
        }
    }

    /// Opens the selected row: enters a category, or runs a command.
    fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(self.selected, window, cx);
    }

    /// Opens the row at `index`.
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.nodes().get(index).cloned() else {
            return;
        };
        if node.kind == NodeKind::Category {
            self.trail.push(index);
            self.selected = 0;
            self.refresh();
            self.resize(window);
            cx.notify();
            return;
        }
        self.run(index, &node, window, cx);
    }

    /// Runs the command at `index`, showing why when it cannot be run.
    fn run(&mut self, index: usize, node: &MenuNode, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.availability.get(index).cloned().flatten() {
            self.notice = Some(Notice::error(reason));
            cx.notify();
            return;
        }
        let invocations = match runner::plan(node, &self.selection, &self.variables) {
            Ok(invocations) => invocations,
            Err(error) => {
                self.notice = Some(Notice::error(error.to_string()));
                cx.notify();
                return;
            }
        };
        // The window closes before the command ends, so anything that has to be
        // reported belongs to a thread of its own (§7 ⑨). A command that opens
        // its own window keeps it: its output is on its console, and the pipes
        // here would only hide it.
        let reporter = crate::failure_reporter(cx);
        for invocation in invocations {
            if invocation.run_mode != RunMode::Hidden {
                if let Err(error) = runner::run(&invocation) {
                    self.notice = Some(Notice::error(error.to_string()));
                    cx.notify();
                    return;
                }
                continue;
            }
            let name = node.name.clone();
            let reporter = reporter.clone();
            std::thread::spawn(move || report_run(name, invocation, reporter));
        }
        window.remove_window();
    }

    /// Leaves the current level, closing the menu when already at the root.
    /// Leaves the current level, closing the menu once the summoned level is
    /// reached again.
    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trail.len() <= self.base_depth {
            window.remove_window();
            return;
        }
        self.trail.pop();
        self.selected = 0;
        self.refresh();
        self.resize(window);
        cx.notify();
    }

    /// Closes the menu.
    pub fn close(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let handled = match event.keystroke.key.as_str() {
            "escape" => {
                self.back(window, cx);
                true
            }
            "left" => {
                self.back(window, cx);
                true
            }
            "up" => {
                self.move_by(-1, cx);
                true
            }
            "down" => {
                self.move_by(1, cx);
                true
            }
            "home" => {
                if self.selected != 0 {
                    self.selected = 0;
                    cx.notify();
                }
                true
            }
            "end" => {
                let last = self.nodes().len().saturating_sub(1);
                if self.selected != last {
                    self.selected = last;
                    cx.notify();
                }
                true
            }
            "enter" | "right" => {
                self.activate_selected(window, cx);
                true
            }
            key => {
                // A row's own key is one character, pressed without a chord, as
                // a desktop menu's underline letter is (§3.6).
                if !modifiers.control && !modifiers.alt && !modifiers.platform {
                    let typed: Vec<char> = key.chars().collect();
                    if let [character] = typed.as_slice()
                        && let Some(index) = self.nodes().iter().position(|node| {
                            node.local_key() == Some(character.to_ascii_lowercase())
                        })
                    {
                        self.selected = index;
                        self.activate(index, window, cx);
                        return;
                    }
                }
                false
            }
        };
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Focusable for QuickMainView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickMainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: gpui::AnyElement = if self.nodes().is_empty() {
            self.render_empty(cx).into_any_element()
        } else {
            self.render_rows(cx).into_any_element()
        };
        div()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_key_down))
            .size_full()
            // The four corner pixels outside the panel are painted here, in the
            // application's own background, instead of being left transparent:
            // a transparent corner shows whatever the system puts behind the
            // window — in a light Windows appearance that is a white backdrop,
            // which over a dark menu reads as white slivers. Painting them is
            // what the context menu gets for free by being drawn over the list.
            .bg(rgb(theme::bg()))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .rounded(px(CORNER_RADIUS))
                    .border_1()
                    .border_color(rgb(theme::border()))
                    .bg(rgb(theme::bg_secondary()))
                    .text_color(rgb(theme::fg()))
                    .overflow_hidden()
                    .child(self.render_header(cx))
                    .when_some(self.notice.clone(), |this, notice| {
                        this.child(render_notice(&notice, cx))
                    })
                    .child(body)
                    .child(self.render_footer(cx)),
            )
    }
}

impl QuickMainView {
    fn render_header(&self, _cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let breadcrumb = self.breadcrumb();
        let title = if breadcrumb.is_empty() {
            // The menu's own name, in the reading order of the document's
            // breadcrumb: nothing walked to, so nothing above it to name.
            "QuickMain".to_string()
        } else {
            breadcrumb
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<String>>()
                .join(" › ")
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(HEADER_HEIGHT))
            .px(px(12.0))
            .border_b_1()
            .border_color(rgb(theme::border()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::muted()))
                    .child(SharedString::from(title)),
            )
    }

    /// What the panel says when the menu has no entries: where the file is, and
    /// a way to open it.
    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = rgb(theme::muted());
        let button = rgb(theme::bg_hover());
        div()
            .id("quickmain-empty")
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(6.0))
            .px(px(16.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .child(SharedString::from("菜单里还没有命令")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(SharedString::from(
                        "在下面的文件里添加分类或命令,保存后再按一次热键即可生效。",
                    )),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(muted)
                    .truncate()
                    .child(SharedString::from(self.file.display().to_string())),
            )
            .child(
                div()
                    .id("quickmain-open-config")
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(button)
                            .text_size(px(11.0))
                            .child(SharedString::from("打开配置文件")),
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        if let Err(error) = this.open_configuration_file() {
                            this.notice = Some(Notice::error(format!("无法打开配置文件: {error}")));
                            cx.notify();
                        }
                    })),
            )
    }

    /// Opens the menu file with whatever the system has associated with `.toml`.
    fn open_configuration_file(&self) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // `start` is a `cmd.exe` builtin, not a program: handing the path to
            // `cmd` is the documented way to open a file with its association.
            std::process::Command::new("cmd")
                .args(["/c", "start", ""])
                .arg(&self.file)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map(|_process| ())
        }
        #[cfg(not(windows))]
        {
            std::process::Command::new("xdg-open")
                .arg(&self.file)
                .spawn()
                .map(|_process| ())
        }
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut rows = Vec::with_capacity(self.nodes().len());
        for (index, node) in self.nodes().iter().enumerate() {
            rows.push(self.render_row(index, node, cx));
        }
        div()
            .id("quickmain-rows")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .p(px(4.0))
            .gap(px(1.0))
            .overflow_y_scroll()
            .children(rows)
    }

    fn render_row(
        &self,
        index: usize,
        node: &MenuNode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = index == self.selected;
        let foreground = rgb(theme::fg());
        let muted = rgb(theme::muted());
        let hover = rgb(theme::bg_hover());
        let reason = self.availability.get(index).cloned().flatten();
        let disabled = reason.is_some();
        let is_category = node.kind == NodeKind::Category;

        div()
            .id(("quickmain-row", index))
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(ROW_HEIGHT))
            .px(px(8.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .when(selected, |this| this.bg(rgb(theme::bg_hover())))
            .when(!selected, |this| this.hover(move |style| style.bg(hover)))
            .on_click(cx.listener(move |this, _event, window, cx| {
                this.activate(index, window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_sm()
                    .text_color(if disabled {
                        dimmed(muted, 0.55)
                    } else {
                        dimmed(foreground, 1.0)
                    })
                    .child(SharedString::from(node.name.clone())),
            )
            .when_some(node.local_key(), |this, key| {
                // The local key reads as a shortcut, the way the context menu's
                // own shortcut column does: plain muted text, no chip.
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child(SharedString::from(key.to_ascii_uppercase().to_string())),
                )
            })
            .when_some(reason, |this, reason| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(120.0))
                        .truncate()
                        .text_xs()
                        .text_color(dimmed(muted, 0.55))
                        .child(SharedString::from(reason)),
                )
            })
            .when(is_category, |this| {
                this.child(
                    gpui_component::Icon::new(gpui_component::IconName::ChevronRight)
                        .size_3()
                        .text_color(muted),
                )
            })
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hint = if self.trail.len() <= self.base_depth {
            "↑↓ 选择 · Enter 运行 · Esc 关闭"
        } else {
            "↑↓ 选择 · ← Esc 返回 · Enter 运行"
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .h(px(FOOTER_HEIGHT))
            .px(px(12.0))
            .border_t_1()
            .border_color(rgb(theme::border()))
            .text_size(px(10.5))
            .text_color(rgb(theme::muted()))
            .child(SharedString::from(hint))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("quickmain-edit")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(rgb(theme::bg_hover()))
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .on_click(cx.listener(|this, _event, window, cx| {
                                match crate::window::open_editor(cx) {
                                    Ok(_) => window.remove_window(),
                                    Err(error) => {
                                        this.notice =
                                            Some(Notice::error(format!("无法打开编辑器: {error}")));
                                        cx.notify();
                                    }
                                }
                            }))
                            .child(SharedString::from("编辑菜单")),
                    )
                    .child(SharedString::from(format!("{} 项", self.nodes().len()))),
            )
    }
}

/// `color` with `amount` of its alpha, for a tint that has to read on any
/// surface — the same idea as the context menu's faded disabled rows.
fn dimmed(color: gpui::Rgba, amount: f32) -> gpui::Hsla {
    gpui::Hsla::from(color).opacity(amount)
}
/// Waits for one command and reports a failure to the application (§7 ⑨, §8).
///
/// Runs on a thread of its own: nothing about a command's lifetime belongs on
/// the foreground, and the menu window is already gone by the time it ends.
fn report_run(
    name: String,
    invocation: runner::Invocation,
    reporter: Option<async_channel::Sender<String>>,
) {
    let report = match runner::run_and_wait(&invocation) {
        Ok(captured) if captured.succeeded() => {
            tracing::info!("quick menu: {name} finished");
            return;
        }
        Ok(captured) => format!("{name}: {}", captured.summary(500)),
        Err(error) => format!("{name}: {error}"),
    };
    match reporter {
        Some(reporter) => {
            if let Err(error) = reporter.try_send(report) {
                tracing::warn!("could not report a failed quick menu command: {error}");
            }
        }
        None => tracing::error!("quick menu command failed: {report}"),
    }
}

fn render_notice(notice: &Notice, _cx: &mut App) -> impl IntoElement + use<> {
    let tone = if notice.error {
        rgb(theme::danger())
    } else {
        rgb(theme::muted())
    };
    div()
        .flex_shrink_0()
        .mx(px(6.0))
        .mt(px(6.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(5.0))
        .bg(dimmed(rgb(theme::danger()), 0.10))
        .text_size(px(11.0))
        .text_color(tone)
        .child(SharedString::from(notice.text.clone()))
}
