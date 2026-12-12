//! Where the menu opens, and how it stays one window.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, DisplayId, FocusHandle, Focusable, Global, Pixels, Point, Render,
    SharedString, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px,
    size,
};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, Root, Sizable};
use nohrs_core::telemetry::LogErr;

use crate::config::{PopupPosition, QuickMainConfig};
use crate::placeholders::SelectionContext;
use crate::view::{MAX_HEIGHT, MENU_WIDTH, Notice, QuickMainView, panel_height};

/// How far the panel's top-left sits from the pointer, so the pointer is not
/// over the first row when the menu appears.
const CURSOR_INSET: f32 = 6.0;

/// The window that is open, if any.
///
/// The handle can outlive the window: `Esc` and running a command both close the
/// window without going through [`toggle`], so it is checked against the live
/// window list rather than trusted.
#[derive(Default)]
struct OpenMenu(Option<WindowHandle<QuickMainView>>);

impl Global for OpenMenu {}

/// Where the menu opens: at the pointer when GPUI can see it.
///
/// GPUI only knows the pointer of one of its own windows, so the pointer of the
/// window in front is used when it belongs to nohrs — which is the case the menu
/// is built for: files are selected in the explorer, then the hotkey is
/// pressed. From another application the pointer is not visible to the toolkit
/// (a system-wide pointer query is a platform call the milestone does not need),
/// and the menu opens over the primary display instead.
#[must_use]
pub fn cursor_point(cx: &mut App) -> Point<Pixels> {
    if let Some(window) = cx.active_window()
        && let Ok(Some(position)) = window.update(cx, |_, window, _| {
            window
                .is_window_active()
                .then(|| window.bounds().origin + window.mouse_position())
        })
    {
        return position;
    }
    match cx.primary_display() {
        Some(display) => {
            let screen = display.bounds();
            point(
                screen.origin.x + (screen.size.width - px(MENU_WIDTH)) / 2.0,
                screen.origin.y + screen.size.height * 0.25,
            )
        }
        None => point(px(0.0), px(0.0)),
    }
}

/// The bounds of a panel with `rows` entries, placed at `anchor`.
#[must_use]
pub fn bounds_at(anchor: Point<Pixels>, rows: usize, cx: &App) -> Placement {
    clamped_bounds(anchor, MENU_WIDTH, panel_height(rows).min(MAX_HEIGHT), cx)
}

/// Where a panel goes: the bounds to open at, and the display they were
/// measured on.
///
/// The display has to travel with the bounds. gpui validates a new window's
/// rectangle against the display it was told about — the primary one when it is
/// told nothing — and replaces a rectangle that falls outside it with that
/// display's *default* window (1536×864, third_party/gpui `DEFAULT_WINDOW_SIZE`).
/// A menu summoned on a second screen therefore came out as a giant window on
/// the first one instead of a 320-pixel panel where the pointer was.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The window bounds, in the display's own scaled pixels.
    pub bounds: Bounds<Pixels>,
    /// The display those bounds belong to, when one could be found.
    pub display_id: Option<DisplayId>,
}

/// A `width`×`height` panel placed near `anchor` and kept on its display.
#[must_use]
pub fn clamped_bounds(anchor: Point<Pixels>, width: f32, height: f32, cx: &App) -> Placement {
    let wanted = point(anchor.x + px(CURSOR_INSET), anchor.y + px(CURSOR_INSET));
    let Some(display) = cx
        .displays()
        .into_iter()
        .find(|display| display.bounds().contains(&wanted))
        .or_else(|| cx.primary_display())
    else {
        return Placement {
            bounds: Bounds {
                origin: wanted,
                size: size(px(width), px(height)),
            },
            display_id: None,
        };
    };
    let screen = display.bounds();
    let max_x = screen.origin.x + screen.size.width - px(width) - px(CURSOR_INSET);
    let max_y = screen.origin.y + screen.size.height - px(height) - px(CURSOR_INSET);
    Placement {
        bounds: Bounds {
            origin: point(
                wanted.x.min(max_x).max(screen.origin.x + px(CURSOR_INSET)),
                wanted.y.min(max_y).max(screen.origin.y + px(CURSOR_INSET)),
            ),
            size: size(px(width), px(height)),
        },
        display_id: Some(display.id()),
    }
}

/// The window options of an open menu: borderless, floating and fixed-size.
fn window_options(placement: Placement) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(placement.bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        // Its own class, so a script can find the menu without matching the
        // explorer's window (`nohrs_core::window_class` names them all).
        window_class: Some(nohrs_core::window_class::QUICK_MAIN),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: placement.display_id,
        // Opaque, not transparent: the panel's rounded corners are the only
        // transparent pixels left, and a transparent window shows the system's
        // backdrop through them — white, in a light Windows appearance, which is
        // exactly the slivers at the corners. An opaque window paints those
        // pixels from the frame's own clear colour instead, a black the menu's
        // dark surroundings hide.
        window_background: gpui::WindowBackgroundAppearance::Opaque,
        app_id: None,
        window_min_size: None,
        window_decorations: None,
        tabbing_identifier: None,
    }
}

/// The menu window, if one is actually open.
fn open_window(cx: &App) -> Option<WindowHandle<QuickMainView>> {
    let handle = cx.try_global::<OpenMenu>().and_then(|open| open.0)?;
    cx.windows()
        .iter()
        .any(|window| window.window_id() == handle.window_id())
        .then_some(handle)
}

/// Width of the editor window (§11.1), wide enough for the three panes.
pub const EDITOR_WIDTH: f32 = 980.0;
/// Height of the editor window.
pub const EDITOR_HEIGHT: f32 = 620.0;

/// The editor window that is open, if any.
#[derive(Default)]
struct OpenEditor(Option<WindowHandle<Root>>);

impl Global for OpenEditor {}

/// The editor window, if one is actually open.
fn editor_window(cx: &App) -> Option<WindowHandle<Root>> {
    let handle = cx.try_global::<OpenEditor>().and_then(|editor| editor.0)?;
    cx.windows()
        .iter()
        .any(|window| window.window_id() == handle.window_id())
        .then_some(handle)
}

/// The bounds the editor opens at: centred on the primary display.
pub fn editor_bounds(cx: &mut App) -> Bounds<Pixels> {
    Bounds::centered(None, size(px(EDITOR_WIDTH), px(EDITOR_HEIGHT)), cx)
}

/// The editor's window options: an ordinary, resizable window of its own class.
pub(crate) fn editor_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        window_class: Some(nohrs_core::window_class::QUICK_MAIN_EDITOR),
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        display_id: None,
        window_background: gpui::WindowBackgroundAppearance::Opaque,
        app_id: None,
        window_min_size: Some(size(px(760.0), px(460.0))),
        window_decorations: None,
        tabbing_identifier: None,
    }
}

/// Opens the menu editor, or brings the one already open to the front.
pub fn open_editor(cx: &mut App) -> anyhow::Result<WindowHandle<Root>> {
    if let Some(handle) = editor_window(cx) {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .log_err();
        return Ok(handle);
    }
    let path = crate::configuration_file(cx);
    let bounds = editor_bounds(cx);
    let handle = cx.open_window(editor_options(bounds), move |window, cx| {
        // The editor is full of `gpui-component` inputs, and those require a
        // `gpui_component::Root` as the window's first layer: `Input` looks the
        // root up by type when it takes or loses focus, and without one that
        // lookup panics (gpui-component's `Root::read`).
        let view = cx.new(|cx| crate::editor::EditorView::new(path, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    cx.set_global(OpenEditor(Some(handle)));
    Ok(handle)
}

/// A small panel for something the menu has to report after it closed: a command
/// that failed or timed out (§7 ⑨).
pub struct MessageView {
    title: SharedString,
    body: SharedString,
    focus_handle: FocusHandle,
}

impl MessageView {
    /// Builds the panel over `title` and `body`.
    pub fn new(
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);
        Self {
            title: title.into(),
            body: body.into(),
            focus_handle,
        }
    }

    fn close(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }
}

impl Focusable for MessageView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MessageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        div()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(16.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .child(div().text_size(px(13.0)).child(self.title.clone()))
            .child(
                div()
                    .id("quickmain-message-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(self.body.clone()),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new("quickmain-message-close")
                        .label("关闭")
                        .small()
                        .on_click(cx.listener(|this, _event, window, cx| {
                            this.close(window, cx);
                        })),
                ),
            )
    }
}

/// Opens a message panel near the pointer, for a command that failed after the
/// menu had already closed.
pub fn open_message(
    cx: &mut App,
    title: &str,
    body: &str,
) -> anyhow::Result<WindowHandle<MessageView>> {
    let placement = clamped_bounds(cursor_point(cx), 460.0, 240.0, cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(placement.bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        window_class: Some(nohrs_core::window_class::QUICK_MAIN),
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        display_id: placement.display_id,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        app_id: None,
        window_min_size: None,
        window_decorations: None,
        tabbing_identifier: None,
    };
    let title = title.to_string();
    let body = body.to_string();
    cx.open_window(options, move |window, cx| {
        cx.new(|cx| MessageView::new(title, body, window, cx))
    })
}

/// Opens the menu, or closes it when it is already open.
///
/// A second press of the hotkey dismisses the menu instead of stacking another
/// window on top of it, as the launcher's own chord does.
pub fn toggle(
    cx: &mut App,
    config: Arc<QuickMainConfig>,
    selection: SelectionContext,
    file: PathBuf,
    trail: Vec<usize>,
    notice: Option<Notice>,
) -> anyhow::Result<()> {
    if let Some(handle) = open_window(cx) {
        // The chord is a toggle, full stop. A menu that ended up behind the
        // window was already closed by its own deactivation observer; carrying
        // a stale one forward here is what made the second press re-show an old
        // panel at an old position instead of opening at the pointer.
        tracing::debug!("quick menu dismissed by its chord");
        cx.set_global(OpenMenu(None));
        // Closing is deferred because the chord is handled while another window
        // may be mid-update, and gpui will not let a second window be updated
        // from inside the dispatch.
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .log_err();
        });
        return Ok(());
    }

    let anchor = position(cx, &config);
    let rows = config.level(&trail).len();
    let placement = bounds_at(anchor, rows, cx);
    let options = window_options(placement);
    let handle = cx.open_window(options, move |window, cx| {
        cx.new(|cx| QuickMainView::new(config, selection, file, trail, notice, window, cx))
    })?;
    cx.set_global(OpenMenu(Some(handle)));
    // What the platform actually did with the window, once it has placed it:
    // the request above is not necessarily what the user sees, and a menu that
    // opens off-screen or without the foreground looks exactly like a chord
    // that did nothing.
    cx.defer(move |cx| {
        handle
            .update(cx, |_view, window, cx| {
                // A fresh transparent window is not always presented first time
                // round: it can be placed and active, and still show nothing
                // until some frame carries the panel to the compositor. Nothing
                // else asks for one while the pointer is still, so the menu stays
                // invisible until the user presses the chord again (which closes
                // it). Mark the view dirty and ask for that frame here.
                cx.notify();
                window.refresh();
                // The compositor frames the window for the system's appearance;
                // this asks for the dark frame, painted in the panel's colour.
                crate::dress_frame(window, nohrs_ui::theme::theme::bg_secondary());
                let bounds = window.bounds();
                tracing::debug!(
                    origin = ?bounds.origin,
                    size = ?bounds.size,
                    active = window.is_window_active(),
                    requested = ?placement.bounds,
                    "quick menu opened"
                );
            })
            .log_err();
    });
    Ok(())
}

/// The corner the panel is placed at, honouring `popup_position`.
fn position(cx: &mut App, config: &QuickMainConfig) -> Point<Pixels> {
    if config.popup_position == PopupPosition::Cursor {
        return cursor_point(cx);
    }
    let rows = config.level(&[]).len();
    match cx.primary_display() {
        Some(display) => {
            let screen = display.bounds();
            point(
                screen.origin.x + (screen.size.width - px(MENU_WIDTH)) / 2.0,
                screen.origin.y + (screen.size.height - px(panel_height(rows))) / 2.0,
            )
        }
        None => cursor_point(cx),
    }
}

#[cfg(test)]
// Tests open windows and write fixture files; a panic is the failure a test
// wants, and the scratch directories are fixtures rather than UI-thread I/O.
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use std::path::PathBuf;

    use gpui::TestAppContext;

    use super::*;
    use crate::config::{MenuNode, NodeKind};

    /// A directory under the workspace's own `target` folder.
    fn scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/quickmain-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the scratch directory should be made");
        directory
    }

    fn config(rows: usize) -> QuickMainConfig {
        let mut config = QuickMainConfig::default();
        for row in 0..rows {
            let mut node = MenuNode::category(format!("row {row}"));
            node.id = format!("row-{row}");
            assert_eq!(node.kind, NodeKind::Category);
            config.menu.push(node);
        }
        config
    }

    /// Where the tests say the menu came from; nothing reads the file, so the
    /// name only has to exist as a path.
    fn menu_file() -> PathBuf {
        PathBuf::from("quickmain.toml")
    }

    #[gpui::test]
    fn the_panel_is_placed_below_and_right_of_the_pointer(cx: &mut TestAppContext) {
        let placement = cx.update(|cx| bounds_at(point(px(100.0), px(200.0)), 3, cx));
        let bounds = placement.bounds;
        assert!(bounds.origin.x > px(100.0));
        assert!(bounds.origin.y > px(200.0));
        assert_eq!(bounds.size.width, px(MENU_WIDTH));
        assert!(bounds.size.height <= px(MAX_HEIGHT));
        assert_eq!(
            placement.display_id,
            cx.update(|cx| cx.primary_display().map(|display| display.id())),
            "the display the bounds were measured on has to travel with them"
        );
    }

    #[gpui::test]
    fn a_panel_near_the_edge_is_kept_on_the_display(cx: &mut TestAppContext) {
        let screen = cx
            .update(|cx| cx.primary_display().map(|display| display.bounds()))
            .expect("the test platform has a display");
        let corner = point(
            screen.origin.x + screen.size.width - px(2.0),
            screen.origin.y + screen.size.height - px(2.0),
        );
        let bounds = cx.update(|cx| bounds_at(corner, 10, cx)).bounds;
        assert!(
            bounds.origin.x + bounds.size.width <= screen.origin.x + screen.size.width,
            "{bounds:?} leaves {screen:?}"
        );
        assert!(
            bounds.origin.y + bounds.size.height <= screen.origin.y + screen.size.height,
            "{bounds:?} leaves {screen:?}"
        );
    }

    /// Stands in for the binary's foreground hooks: the test platform has no OS
    /// window to ask, and every menu a test opens is "in front" by definition.
    ///
    /// Installed here rather than globally because the hooks are a static: the
    /// first test to run wins, and they all want the same answer.
    fn install_foreground_hooks() {
        crate::set_foreground_hook(crate::ForegroundHooks {
            bring_to_front: |_| {},
            dress_frame: |_, _| {},
            // The test platform has no foreground process to name, so the
            // blocked-programs list never matches one.
            foreground_program: || None,
        });
    }

    #[gpui::test]
    fn summoning_twice_leaves_no_window_behind(cx: &mut TestAppContext) {
        install_foreground_hooks();
        cx.update(gpui_component::init);
        let config = Arc::new(config(2));
        cx.update(|cx| {
            toggle(
                cx,
                config.clone(),
                SelectionContext::default(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should open");
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);

        cx.update(|cx| {
            toggle(
                cx,
                config.clone(),
                SelectionContext::default(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should close");
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    }

    #[gpui::test]
    fn a_press_right_after_closing_opens_the_menu_again(cx: &mut TestAppContext) {
        install_foreground_hooks();
        cx.update(gpui_component::init);
        let config = Arc::new(config(2));
        let summon = |cx: &mut gpui::App| {
            toggle(
                cx,
                config.clone(),
                SelectionContext::default(),
                menu_file(),
                Vec::new(),
                None,
            )
        };
        cx.update(summon).expect("the menu should open");
        cx.update(summon).expect("the menu should close");

        // Closing is deferred, so the next press has to see a menu that is going
        // away rather than one that is still there — otherwise it closes it a
        // second time and the user has to press again to get it back.
        let opened = cx.update(summon);
        cx.run_until_parked();
        assert!(opened.is_ok());
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            1,
            "the press after a close should open the menu again"
        );
    }

    #[gpui::test]
    fn a_menu_with_nothing_configured_still_opens(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(|cx| {
            toggle(
                cx,
                Arc::new(QuickMainConfig::default()),
                SelectionContext::default(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should open");
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    }

    /// The sequence the menu's "编辑菜单" button runs: open the editor, then close
    /// the panel. A window cannot normally be removed while another is opening
    /// inside the same dispatch, so this is the one path worth pinning.
    #[gpui::test]
    fn opening_the_editor_from_the_menu_leaves_the_editor_open(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-from-menu");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, crate::config::STARTER_MENU).expect("the fixture should be written");
        cx.update(|cx| crate::use_configuration_file_for_tests(cx, path));

        cx.update(|cx| {
            toggle(
                cx,
                Arc::new(QuickMainConfig::default()),
                SelectionContext::default(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should open");
        let menu = cx
            .update(|cx| open_window(cx))
            .expect("the menu window should be remembered");

        menu.update(cx, |_view, window, cx| {
            open_editor(cx).expect("the editor should open");
            window.remove_window();
        })
        .expect("the menu window should still be open");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            1,
            "only the editor should be left"
        );
        assert!(cx.update(|cx| editor_window(cx)).is_some());
    }

    #[gpui::test]
    fn a_category_chord_opens_the_menu_at_that_category(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(|cx| {
            toggle(
                cx,
                sample_menu(),
                sample_selection(),
                menu_file(),
                vec![0],
                None,
            )
        })
        .expect("the menu should open");
        let handle = cx
            .update(|cx| open_window(cx))
            .expect("the menu window should be remembered");

        handle
            .update(cx, |view, window, cx| {
                assert_eq!(view.trail(), &[0], "the category is the menu's root");
                assert_eq!(view.nodes().len(), 1, "its children are the entries");
                // `Esc` at the summoned level closes instead of walking up to a
                // level the chord never opened.
                view.back(window, cx);
            })
            .expect("the window should still be open");
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    }

    /// A menu with one category ("格式转换") holding one command that needs a
    /// selection.
    fn sample_menu() -> Arc<QuickMainConfig> {
        let mut category = MenuNode::category("格式转换");
        category.id = "cat-format".to_string();
        let mut command = MenuNode::command("mov 转 mp4", "D:\\not-there\\ffmpeg.exe", "-i %S");
        command.id = "cmd-mov".to_string();
        command.extensions = Some(vec![".mov".to_string()]);
        category.children.push(command);
        let mut config = QuickMainConfig::default();
        config.menu.push(category);
        Arc::new(config)
    }

    fn sample_selection() -> SelectionContext {
        SelectionContext {
            folder: Some(PathBuf::from("D:\\work")),
            selected: vec![PathBuf::from("D:\\work\\clip.mov")],
        }
    }

    #[gpui::test]
    fn entering_a_category_shows_its_own_level(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(|cx| {
            toggle(
                cx,
                sample_menu(),
                sample_selection(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should open");
        let handle = cx
            .update(|cx| open_window(cx))
            .expect("the menu window should be remembered");

        handle
            .update(cx, |view, window, cx| {
                assert_eq!(view.nodes().len(), 1, "the root shows the category");
                view.activate(0, window, cx);
                assert_eq!(view.trail(), &[0]);
                assert_eq!(view.nodes().len(), 1, "the level shows the command");
                let breadcrumb: Vec<String> = view
                    .breadcrumb()
                    .iter()
                    .map(std::string::ToString::to_string)
                    .collect();
                assert_eq!(breadcrumb, vec!["格式转换".to_string()]);
            })
            .expect("the window should still be open");
    }

    #[gpui::test]
    fn a_command_that_cannot_run_says_why_instead_of_starting(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(|cx| {
            toggle(
                cx,
                sample_menu(),
                sample_selection(),
                menu_file(),
                Vec::new(),
                None,
            )
        })
        .expect("the menu should open");
        let handle = cx
            .update(|cx| open_window(cx))
            .expect("the menu window should be remembered");

        handle
            .update(cx, |view, window, cx| {
                view.activate(0, window, cx); // into the category
                view.activate(0, window, cx); // the command, whose program is missing
                let notice = view.notice().cloned().expect("a reason should be shown");
                assert!(notice.error);
                assert!(notice.text.contains("找不到程序"), "{notice:?}");
                assert_eq!(view.trail(), &[0], "the menu stays where it was");
            })
            .expect("the window should still be open");
    }
}
