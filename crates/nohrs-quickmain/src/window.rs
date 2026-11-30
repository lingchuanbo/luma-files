//! Where the menu opens, and how it stays one window.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, Global, Pixels, Point, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, point, px, size,
};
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
pub fn bounds_at(anchor: Point<Pixels>, rows: usize, cx: &App) -> Bounds<Pixels> {
    let height = panel_height(rows).min(MAX_HEIGHT);
    let wanted = point(anchor.x + px(CURSOR_INSET), anchor.y + px(CURSOR_INSET));
    let Some(display) = cx
        .displays()
        .into_iter()
        .find(|display| display.bounds().contains(&wanted))
        .or_else(|| cx.primary_display())
    else {
        return Bounds {
            origin: wanted,
            size: size(px(MENU_WIDTH), px(height)),
        };
    };
    let screen = display.bounds();
    let max_x = screen.origin.x + screen.size.width - px(MENU_WIDTH) - px(CURSOR_INSET);
    let max_y = screen.origin.y + screen.size.height - px(height) - px(CURSOR_INSET);
    Bounds {
        origin: point(
            wanted.x.min(max_x).max(screen.origin.x + px(CURSOR_INSET)),
            wanted.y.min(max_y).max(screen.origin.y + px(CURSOR_INSET)),
        ),
        size: size(px(MENU_WIDTH), px(height)),
    }
}

/// The window options of an open menu: borderless, floating and fixed-size.
fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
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
        display_id: None,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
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

/// Opens the menu, or closes it when it is already open.
///
/// A second press of the hotkey dismisses the menu instead of stacking another
/// window on top of it, as the launcher's own chord does.
pub fn toggle(
    cx: &mut App,
    config: Arc<QuickMainConfig>,
    selection: SelectionContext,
    file: PathBuf,
    notice: Option<Notice>,
) -> anyhow::Result<()> {
    if let Some(handle) = open_window(cx) {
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
    let rows = config.level(&[]).len();
    let options = window_options(bounds_at(anchor, rows, cx));
    let handle = cx.open_window(options, move |window, cx| {
        cx.new(|cx| QuickMainView::new(config, selection, file, notice, window, cx))
    })?;
    cx.set_global(OpenMenu(Some(handle)));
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
mod tests {
    use std::path::PathBuf;

    use gpui::TestAppContext;

    use super::*;
    use crate::config::{MenuNode, NodeKind};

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
        let bounds = cx.update(|cx| bounds_at(point(px(100.0), px(200.0)), 3, cx));
        assert!(bounds.origin.x > px(100.0));
        assert!(bounds.origin.y > px(200.0));
        assert_eq!(bounds.size.width, px(MENU_WIDTH));
        assert!(bounds.size.height <= px(MAX_HEIGHT));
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
        let bounds = cx.update(|cx| bounds_at(corner, 10, cx));
        assert!(
            bounds.origin.x + bounds.size.width <= screen.origin.x + screen.size.width,
            "{bounds:?} leaves {screen:?}"
        );
        assert!(
            bounds.origin.y + bounds.size.height <= screen.origin.y + screen.size.height,
            "{bounds:?} leaves {screen:?}"
        );
    }

    #[gpui::test]
    fn summoning_twice_leaves_no_window_behind(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let config = Arc::new(config(2));
        cx.update(|cx| {
            toggle(
                cx,
                config.clone(),
                SelectionContext::default(),
                menu_file(),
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
                None,
            )
        })
        .expect("the menu should close");
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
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
                None,
            )
        })
        .expect("the menu should open");
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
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
        cx.update(|cx| toggle(cx, sample_menu(), sample_selection(), menu_file(), None))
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
        cx.update(|cx| toggle(cx, sample_menu(), sample_selection(), menu_file(), None))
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
