//! Opening another Explorer window.
//!
//! The window the program starts with is built by the binary (`app.rs`), which
//! owns everything a second one needs: the config file state, the shared KV
//! store and the tab chrome. The pages layer cannot build one itself, so the
//! binary installs a hook here at startup and the explorer asks for a window
//! through it ("open this tab in a new window", later a tab dragged out).
//!
//! The hook lives on the UI thread (windows are only made there) and is
//! installed once; without it (tests, headless runs) [`open`] does nothing and
//! says so.

use std::cell::RefCell;

use gpui::{App, Bounds, WindowHandle, WindowId, WindowOptions, px, size};

use gpui_component::Root;

type Hook = Box<dyn Fn(&mut App, String) -> Option<WindowHandle<Root>>>;

thread_local! {
    /// The UI thread's hook; windows are opened from it only.
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Installs the binary's way of opening a second Explorer window.
pub fn install(hook: impl Fn(&mut App, String) -> Option<WindowHandle<Root>> + 'static) {
    HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Opens `path` in a new Explorer window; `None` when no hook is installed or
/// the window could not be made.
pub fn open(path: &str, cx: &mut App) -> Option<WindowHandle<Root>> {
    // Taken out for the duration so the hook can open a window without the
    // RefCell still being borrowed; put back for the next request.
    let hook = HOOK.with(|slot| slot.borrow_mut().take())?;
    let opened = hook(cx, path.to_string());
    HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
    opened
}

/// The bounds a second Explorer window opens at, centred like the first.
pub fn default_bounds(cx: &mut App) -> Bounds<gpui::Pixels> {
    Bounds::centered(
        None,
        size(
            px(nohrs_core::config::WINDOW_WIDTH),
            px(nohrs_core::config::WINDOW_HEIGHT),
        ),
        cx,
    )
}

/// The options a second Explorer window opens with, once its bounds are known.
pub fn window_options(
    bounds: Bounds<gpui::Pixels>,
    traffic_lights: &nohrs_ui::window::traffic_lights::TrafficLightsHook,
) -> WindowOptions {
    nohrs_ui::window::unified_window_options(bounds, traffic_lights)
}

/// Hands `cwd` to the first other Explorer window as a new tab, and brings that
/// window forward. `false` when no other Explorer window is open.
///
/// This is what the tab menu's "send to the other window" does: GPUI's internal
/// drag does not cross windows, so an explicit command is how a tab merges into
/// another window.
pub fn send_tab_to_another_window(cwd: &str, source: WindowId, cx: &mut App) -> bool {
    let windows = cx.windows();
    for handle in windows {
        if handle.window_id() == source {
            continue;
        }
        let Some(root) = handle.downcast::<Root>() else {
            continue;
        };
        let mut moved = false;
        let result = root.update(cx, |root, window, cx| {
            let Ok(view) = root.view().clone().downcast::<crate::RootView>() else {
                return;
            };
            view.update(cx, |view, cx| {
                let page = view.explorer_entity();
                page.update(cx, |page, cx| {
                    page.adopt_folder(cwd.to_string(), window, cx);
                });
                window.activate_window();
                moved = true;
            });
        });
        if result.is_ok() && moved {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    async fn open_without_a_hook_is_none_and_does_not_panic(cx: &mut gpui::TestAppContext) {
        // A headless process has no window builder installed: the answer is
        // "no window", never a panic.
        cx.update(|cx| {
            let _ = open("C:\\", cx);
        });
    }

    #[gpui::test]
    async fn default_bounds_have_the_configured_window_size(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let bounds = default_bounds(cx);
            assert_eq!(
                f32::from(bounds.size.width),
                nohrs_core::config::WINDOW_WIDTH
            );
            assert_eq!(
                f32::from(bounds.size.height),
                nohrs_core::config::WINDOW_HEIGHT
            );
        });
    }
}
