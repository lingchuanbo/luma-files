use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::*;

pub(crate) type Highlight = Rc<RefCell<MovingHighlight>>;

#[derive(Clone, Copy, Debug)]
struct Frame {
    bounds: Bounds<Pixels>,
    opacity: f32,
}

impl Frame {
    fn is_far_from(self, target: Bounds<Pixels>) -> bool {
        // 允许相邻项目之间的留白，但不让悬停底色扫过中间的项目。
        const NEIGHBOR_SPAN: f32 = 1.5;
        let delta = target.origin - self.bounds.origin;
        let size = self.bounds.size;
        delta.x.abs() > size.width.max(target.size.width) * NEIGHBOR_SPAN
            || delta.y.abs() > size.height.max(target.size.height) * NEIGHBOR_SPAN
    }
}

#[derive(Clone, Copy)]
struct Transition {
    from: Frame,
    to: Frame,
    started: Instant,
}

pub(crate) struct MovingHighlight {
    scope: Option<SharedString>,
    target: Option<SharedString>,
    pending: bool,
    transition: Option<Transition>,
    enabled: bool,
    duration_ms: f32,
    fade_in: bool,
}

impl MovingHighlight {
    pub(crate) fn shared(fade_in: bool) -> Highlight {
        Rc::new(RefCell::new(Self {
            scope: None,
            target: None,
            pending: false,
            transition: None,
            enabled: true,
            duration_ms: 180.0,
            fade_in,
        }))
    }

    pub(crate) fn scope(&mut self, scope: SharedString) {
        if self.scope.as_ref() != Some(&scope) {
            self.scope = Some(scope);
            self.target = None;
            self.pending = false;
            self.transition = None;
        }
    }

    pub(crate) fn is_hovered(&self, key: &SharedString) -> bool {
        self.target.as_ref() == Some(key)
    }

    pub(crate) fn animations_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn configure(&mut self, enabled: bool, duration_ms: f32) {
        if !enabled && let Some(transition) = self.transition.as_mut() {
            transition.from = transition.to;
        }
        self.enabled = enabled;
        self.duration_ms = duration_ms.max(1.0);
    }

    pub(crate) fn target(&mut self, target: Option<SharedString>, now: Instant) {
        if self.target == target {
            return;
        }
        self.target = target;
        self.pending = self.target.is_some();
        if self.target.is_none()
            && let Some(from) = self.sample(now)
        {
            self.transition = Some(Transition {
                from,
                to: Frame {
                    opacity: 0.0,
                    ..from
                },
                started: now,
            });
        }
    }

    fn measure(&mut self, key: &SharedString, bounds: Bounds<Pixels>, now: Instant) {
        if self.target.as_ref() != Some(key) {
            return;
        }
        let to = Frame {
            bounds,
            opacity: 1.0,
        };
        if self.pending {
            let mut from = self.sample(now).unwrap_or(Frame {
                bounds,
                opacity: if self.fade_in { 0.0 } else { 1.0 },
            });
            if from.opacity <= f32::EPSILON || (self.fade_in && from.is_far_from(bounds)) {
                from.bounds = bounds;
                from.opacity = 0.0;
            }
            self.transition = Some(Transition {
                from,
                to,
                started: now,
            });
            self.pending = false;
        } else if let Some(transition) = self.transition.as_mut() {
            let offset = bounds.origin - transition.to.bounds.origin;
            transition.from.bounds.origin += offset;
            transition.to.bounds = bounds;
        }
    }

    fn progress(&self, now: Instant, transition: Transition) -> f32 {
        if !self.enabled {
            return 1.0;
        }
        (now.saturating_duration_since(transition.started)
            .as_secs_f32()
            * 1000.0
            / self.duration_ms)
            .clamp(0.0, 1.0)
    }

    fn sample(&self, now: Instant) -> Option<Frame> {
        let transition = self.transition?;
        let amount = 1.0 - (1.0 - self.progress(now, transition)).powi(3);
        let from = transition.from;
        let to = transition.to;
        Some(Frame {
            bounds: Bounds::new(
                from.bounds.origin + (to.bounds.origin - from.bounds.origin) * amount,
                size(
                    from.bounds.size.width
                        + (to.bounds.size.width - from.bounds.size.width) * amount,
                    from.bounds.size.height
                        + (to.bounds.size.height - from.bounds.size.height) * amount,
                ),
            ),
            opacity: from.opacity + (to.opacity - from.opacity) * amount,
        })
    }

    fn running(&self, now: Instant) -> bool {
        self.transition.is_some_and(|transition| {
            self.progress(now, transition) < 1.0
                && (transition.from.bounds != transition.to.bounds
                    || transition.from.opacity != transition.to.opacity)
        })
    }
}

pub(crate) fn hover<E: StatefulInteractiveElement>(
    element: E,
    highlight: &Highlight,
    key: SharedString,
) -> E {
    let highlight = highlight.clone();
    element.on_hover(move |hovered, window, _cx| {
        set_hover(&highlight, &key, *hovered);
        window.refresh();
    })
}

pub(crate) fn set_hover(highlight: &Highlight, key: &SharedString, hovered: bool) {
    let mut highlight = highlight.borrow_mut();
    if hovered {
        highlight.target(Some(key.clone()), Instant::now());
    } else if highlight.target.as_ref() == Some(key) {
        highlight.target(None, Instant::now());
    }
}

pub(crate) fn surface(
    highlight: &Highlight,
    key: SharedString,
    style: (u32, Option<u32>),
) -> impl IntoElement {
    let (color, border) = style;
    let measure = highlight.clone();
    let paint = highlight.clone();
    canvas(
        move |bounds, _window, _cx| measure.borrow_mut().measure(&key, bounds, Instant::now()),
        move |bounds, _, window, _cx| {
            let highlight = paint.borrow();
            let now = Instant::now();
            if let Some(frame) = highlight.sample(now)
                && frame.opacity > 0.0
            {
                let mut background = Hsla::from(rgb(color));
                background.a *= frame.opacity;
                let mut outline = Hsla::from(rgb(border.unwrap_or(color)));
                outline.a *= frame.opacity;
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    window.paint_quad(quad(
                        frame.bounds,
                        px(6.0),
                        background,
                        px(if border.is_some() { 1.0 } else { 0.0 }),
                        outline,
                        BorderStyle::default(),
                    ));
                });
            }
            if highlight.running(now) {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

#[cfg(test)]
mod tests;
