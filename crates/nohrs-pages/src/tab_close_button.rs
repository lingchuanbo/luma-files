use std::time::Instant;

use gpui::prelude::*;
use gpui::*;
use gpui_component::{Icon, IconName};
use nohrs_core::config::Compact;

use crate::compact::{Reveal, SOURCE_EDGE};
use crate::moving_highlight::Highlight;

const REVEAL_DURATION_MS: u32 = 140;
const ICON_SIZE: f32 = 12.0;
const COLLAPSED_SCALE: f32 = 0.6;

#[derive(IntoElement)]
pub(crate) struct TabCloseButton {
    pub button: Stateful<Div>,
    pub highlight: Highlight,
    pub key: SharedString,
    pub hover_only: bool,
    pub animated: bool,
}

impl RenderOnce for TabCloseButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let visible = !self.hover_only || self.highlight.borrow().is_hovered(&self.key);
        let state_key = SharedString::from(format!("tab-close-reveal-{}", self.key));
        let state = window.use_keyed_state(state_key, cx, |_, _| Reveal::default());
        let settings = Compact {
            reveal_delay_ms: 0,
            hide_delay_ms: 0,
            animation_ms: if self.animated && self.hover_only {
                REVEAL_DURATION_MS
            } else {
                0
            },
            ..Compact::default()
        };
        let (amount, running) = state.update(cx, |reveal, _| {
            let now = Instant::now();
            reveal.set_hovered(SOURCE_EDGE, visible, now);
            let running = reveal.tick(&settings, now);
            (reveal.amount(), running)
        });
        if running {
            window.request_animation_frame();
        }
        self.button
            .opacity(amount)
            .when(amount <= f32::EPSILON, |button| button.invisible())
            .child(Icon::new(IconName::Close).size(px(
                ICON_SIZE * (COLLAPSED_SCALE + (1.0 - COLLAPSED_SCALE) * amount)
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::TabCloseButton;
    use crate::moving_highlight::Highlight;
    use crate::moving_highlight::{self, MovingHighlight};
    use gpui::prelude::*;
    use gpui::{
        Context, IntoElement, Modifiers, Render, SharedString, TestAppContext, Window, div, point,
        px,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    struct Preview {
        highlight: Highlight,
        clicks: Rc<Cell<usize>>,
        hover_only: bool,
    }

    impl Render for Preview {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            let key = SharedString::from("first");
            moving_highlight::hover(
                div().id("tab").flex().w(px(100.0)).h(px(30.0)),
                &self.highlight,
                key.clone(),
            )
            .child(div().w(px(80.0)).h(px(30.0)))
            .child(TabCloseButton {
                button: div()
                    .id("close")
                    .debug_selector(|| "close".to_string())
                    .size(px(20.0))
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                highlight: self.highlight.clone(),
                key,
                hover_only: self.hover_only,
                animated: false,
            })
        }
    }

    #[gpui::test]
    fn hovering_reveals_close_without_changing_tab_width(cx: &mut TestAppContext) {
        let highlight = MovingHighlight::shared(true);
        let clicks = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view(|_, _| Preview {
            highlight: highlight.clone(),
            clicks: clicks.clone(),
            hover_only: true,
        });
        cx.run_until_parked();
        cx.simulate_mouse_move(point(px(200.0), px(100.0)), None, Modifiers::none());
        let idle_bounds = cx.debug_bounds("close").expect("reserved button space");
        cx.simulate_click(idle_bounds.center(), Modifiers::none());
        assert_eq!(0, clicks.get());
        cx.simulate_mouse_move(point(px(40.0), px(15.0)), None, Modifiers::none());
        let bounds = cx
            .debug_bounds("close")
            .expect("hover reveals close button");
        assert_eq!(px(80.0), bounds.origin.x);
        cx.simulate_click(bounds.center(), Modifiers::none());
        assert_eq!(1, clicks.get());
        cx.simulate_mouse_move(point(px(200.0), px(100.0)), None, Modifiers::none());
        assert_eq!(Some(bounds), cx.debug_bounds("close"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        assert_eq!(1, clicks.get());
        view.update(cx, |view, cx| {
            view.hover_only = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(Some(bounds), cx.debug_bounds("close"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        assert_eq!(2, clicks.get());
    }
}
