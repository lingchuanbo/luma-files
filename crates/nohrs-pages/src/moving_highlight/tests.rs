use super::MovingHighlight;
use gpui::{Bounds, Pixels, SharedString, point, px, size};
use std::time::Duration;
use std::time::Instant;

fn bounds(x: f32, y: f32, width: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(30.0)))
}

fn aim(highlight: &mut MovingHighlight, target: (&str, Bounds<Pixels>), now: Instant) {
    let (key, bounds) = target;
    let key = SharedString::from(key.to_string());
    highlight.target(Some(key.clone()), now);
    highlight.measure(&key, bounds, now);
}

#[test]
fn retargeting_starts_at_the_visible_position() {
    let highlight = MovingHighlight::shared(false);
    let mut highlight = highlight.borrow_mut();
    let now = Instant::now();
    aim(&mut highlight, ("first", bounds(0.0, 0.0, 80.0)), now);
    aim(&mut highlight, ("third", bounds(300.0, 0.0, 120.0)), now);
    let midway = now + Duration::from_millis(90);
    let visible = highlight.sample(midway).expect("moving highlight");
    assert!(visible.bounds.origin.x > px(0.0));
    assert!(visible.bounds.origin.x < px(300.0));
    aim(&mut highlight, ("first", bounds(0.0, 0.0, 80.0)), midway);
    assert_eq!(
        visible.bounds,
        highlight.sample(midway).expect("retargeted").bounds
    );
    let settled = highlight
        .sample(midway + Duration::from_millis(180))
        .expect("settled");
    assert_eq!(bounds(0.0, 0.0, 80.0), settled.bounds);
}

#[test]
fn hover_slides_to_a_neighbor_but_fades_in_after_a_jump() {
    let highlight = MovingHighlight::shared(true);
    let mut highlight = highlight.borrow_mut();
    let start = Instant::now();
    let duration = Duration::from_millis(180);
    aim(&mut highlight, ("first", bounds(0.0, 0.0, 400.0)), start);
    let settled = start + duration;
    aim(&mut highlight, ("next", bounds(0.0, 32.0, 400.0)), settled);
    let sliding = highlight.sample(settled + duration / 2).expect("sliding");
    assert!(sliding.bounds.origin.y > px(0.0) && sliding.bounds.origin.y < px(32.0));
    assert_eq!(1.0, sliding.opacity);

    let jump = settled + duration;
    let destination = bounds(0.0, 320.0, 400.0);
    aim(&mut highlight, ("last", destination), jump);
    let entering = highlight.sample(jump).expect("entering");
    assert_eq!(destination, entering.bounds);
    assert_eq!(0.0, entering.opacity);
    let fading = highlight.sample(jump + duration / 2).expect("fading");
    assert_eq!(destination, fading.bounds);
    assert!(fading.opacity > 0.0 && fading.opacity < 1.0);
    assert_eq!(
        1.0,
        highlight.sample(jump + duration).expect("settled").opacity
    );
}

#[test]
fn leaving_fades_and_disabled_animation_snaps() {
    let highlight = MovingHighlight::shared(true);
    let mut highlight = highlight.borrow_mut();
    let now = Instant::now();
    aim(&mut highlight, ("row", bounds(0.0, 50.0, 400.0)), now);
    assert_eq!(0.0, highlight.sample(now).expect("enter").opacity);
    let settled = now + Duration::from_millis(180);
    highlight.target(None, settled);
    let leaving = highlight
        .sample(settled + Duration::from_millis(90))
        .expect("leave");
    assert!(leaving.opacity > 0.0);
    highlight.configure(false, 180.0);
    assert_eq!(0.0, highlight.sample(settled).expect("hidden").opacity);
    aim(
        &mut highlight,
        ("other", bounds(200.0, 100.0, 60.0)),
        settled,
    );
    assert_eq!(
        bounds(200.0, 100.0, 60.0),
        highlight.sample(settled).expect("snap").bounds
    );
    assert!(!highlight.running(settled));
}

#[test]
fn scrolling_moves_the_highlight_with_its_target() {
    let highlight = MovingHighlight::shared(false);
    let mut highlight = highlight.borrow_mut();
    let now = Instant::now();
    aim(&mut highlight, ("row", bounds(0.0, 100.0, 400.0)), now);
    highlight.measure(&SharedString::from("row"), bounds(0.0, 60.0, 400.0), now);
    assert_eq!(
        bounds(0.0, 60.0, 400.0),
        highlight.sample(now).expect("scrolled").bounds
    );
    assert!(!highlight.running(now));
}

struct Preview {
    highlight: super::Highlight,
}

impl gpui::Render for Preview {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        gpui::div()
            .flex()
            .children([("first", 80.0), ("second", 140.0)].map(|(key, width)| {
                let key = SharedString::from(key);
                super::hover(
                    gpui::div()
                        .id(key.clone())
                        .relative()
                        .w(px(width))
                        .h(px(30.0)),
                    &self.highlight,
                    key.clone(),
                )
                .child(super::surface(&self.highlight, key, (0x334455, None)))
            }))
    }
}

#[gpui::test]
fn painted_bounds_follow_real_hover_events(cx: &mut gpui::TestAppContext) {
    let highlight = MovingHighlight::shared(true);
    highlight.borrow_mut().configure(false, 180.0);
    let (_, cx) = cx.add_window_view(|_, _| Preview {
        highlight: highlight.clone(),
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(point(px(40.0), px(15.0)), None, gpui::Modifiers::none());
    assert_visible(&highlight, ("first", bounds(0.0, 0.0, 80.0)));
    cx.simulate_mouse_move(point(px(140.0), px(15.0)), None, gpui::Modifiers::none());
    assert_visible(&highlight, ("second", bounds(80.0, 0.0, 140.0)));
    super::set_hover(&highlight, &SharedString::from("first"), false);
    assert_eq!(
        Some(SharedString::from("second")),
        highlight.borrow().target
    );
    cx.simulate_mouse_move(point(px(300.0), px(100.0)), None, gpui::Modifiers::none());
    assert_eq!(None, highlight.borrow().target);
    assert_eq!(
        0.0,
        highlight
            .borrow()
            .sample(Instant::now())
            .expect("left hover")
            .opacity
    );
}

fn assert_visible(highlight: &super::Highlight, expected: (&str, Bounds<Pixels>)) {
    let highlight = highlight.borrow();
    assert_eq!(
        Some(SharedString::from(expected.0.to_string())),
        highlight.target
    );
    assert_eq!(
        expected.1,
        highlight
            .sample(Instant::now())
            .expect("visible hover")
            .bounds
    );
}
