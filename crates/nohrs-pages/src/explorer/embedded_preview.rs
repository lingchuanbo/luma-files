//! The embedded preview: a card over the listing whose picture is rendered by
//! the separate preview process.
//!
//! This is DirectLook's host half, in the form GPUI allows: Win32 will not let
//! another process's window paint over GPUI's DirectComposition surface, so the
//! preview process stays a process and only its pixels cross over. The worker
//! decodes (its own crash domain, its own decoder), the explorer draws the
//! frame with the same `RenderImage` path its thumbnails use.
//!
//! Zooming re-asks the worker for a frame at the resolution the zoom needs, so
//! going in stays sharp instead of enlarging the first 1600px decode; panning
//! is the card's own scrolling. A video's timeline would need the worker to
//! seek and decode arbitrary frames, which the Shell thumbnail cannot do — see
//! the note on [`render`].

use std::path::Path;
use std::sync::Arc;

use gpui::*;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::tf;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The largest frame the worker is asked to decode; a 4K preview is plenty and
/// keeps the pipe small.
const MAX_DECODE_EDGE: f32 = 4096.0;
/// The resolution the card starts with.
const BASE_DECODE_EDGE: f32 = 1600.0;
/// How much bigger a frame has to get before it is decoded again.
const REDECODE_GROWTH: f32 = 1.4;

/// The panel while it is open.
pub(crate) struct State {
    /// The file being previewed.
    pub(crate) path: String,
    /// The frame the preview process sent back, once it has.
    pub(crate) frame: Option<Arc<RenderImage>>,
    /// 1.0 fits the picture in the card.
    pub(crate) zoom: f32,
    /// The zoom the frame was decoded for; below it, zooming in re-decodes.
    decoded_zoom: f32,
    /// The card body's scrolling, for panning a zoomed picture.
    pub(crate) scroll: ScrollHandle,
}

impl State {
    fn title(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }
}

/// The size a `picture` is drawn at inside a `body` of `zoom`: the picture
/// fitted in the body once, then scaled by the zoom.
pub(crate) fn drawn_size(picture: Size<Pixels>, body: Size<Pixels>, zoom: f32) -> Size<Pixels> {
    let picture_width = f32::from(picture.width).max(1.0);
    let picture_height = f32::from(picture.height).max(1.0);
    let body_width = f32::from(body.width).max(1.0);
    let body_height = f32::from(body.height).max(1.0);
    let aspect = picture_width / picture_height;
    let (fitted_width, fitted_height) = if body_width / body_height > aspect {
        (body_height * aspect, body_height)
    } else {
        (body_width, body_width / aspect)
    };
    size(px(fitted_width * zoom), px(fitted_height * zoom))
}

impl ExplorerPane {
    /// Opens the card and asks the preview process for the selected file's
    /// frame on a worker thread.
    pub(crate) fn open_embedded_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded_preview.is_some() {
            return;
        }
        let Some(path) = self.selected_paths().first().cloned() else {
            return;
        };
        self.embedded_preview = Some(State {
            path: path.clone(),
            frame: None,
            zoom: 1.0,
            decoded_zoom: 1.0,
            scroll: ScrollHandle::new(),
        });
        // The panel takes the keyboard: Escape, the zoom keys and the rest must
        // reach this pane even when the command palette opened it.
        cx.focus_self(window);
        self.request_embedded_frame(BASE_DECODE_EDGE as u32, 1.0, cx);
        cx.notify();
    }

    /// Asks the preview process for a frame at `edge` pixels; the answer only
    /// lands while this panel still shows `path`.
    fn request_embedded_frame(&mut self, edge: u32, decoded_zoom: f32, cx: &mut Context<Self>) {
        let Some(state) = self.embedded_preview.as_mut() else {
            return;
        };
        let path = state.path.clone();
        state.decoded_zoom = decoded_zoom.max(state.decoded_zoom);
        let task = cx.background_spawn(async move { crate::frame::request_frame(&path, edge) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                let Some(state) = pane.embedded_preview.as_mut() else {
                    return;
                };
                match result {
                    Ok(image) => {
                        state.frame = Some(Arc::new(image));
                    }
                    Err(error) => {
                        // A failed re-decode keeps the frame already on screen;
                        // only a first frame with nothing to show closes the
                        // panel and says why.
                        if state.frame.is_none() {
                            pane.embedded_preview = None;
                            pane.set_status(
                                StatusLevel::Error,
                                tf!(
                                    "Não foi possível abrir a pré-visualização: {error}",
                                    error = error
                                ),
                            );
                        }
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// `+` / `-`: scales the picture; past the decoded resolution the worker is
    /// asked again at the size the zoom now needs.
    pub(crate) fn zoom_embedded_preview(&mut self, factor: f32, cx: &mut Context<Self>) {
        let Some(state) = self.embedded_preview.as_mut() else {
            return;
        };
        let zoom = (state.zoom * factor).clamp(0.25, 8.0);
        if (zoom - state.zoom).abs() < f32::EPSILON {
            return;
        }
        state.zoom = zoom;
        if zoom > state.decoded_zoom * REDECODE_GROWTH {
            let edge = (BASE_DECODE_EDGE * zoom).min(MAX_DECODE_EDGE).round() as u32;
            let decoded_zoom = zoom;
            self.request_embedded_frame(edge, decoded_zoom, cx);
        }
        cx.notify();
    }

    /// `0`: back to fitting the card.
    pub(crate) fn reset_embedded_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.embedded_preview.as_mut() else {
            return;
        };
        state.zoom = 1.0;
        state.scroll = ScrollHandle::new();
        cx.notify();
    }

    /// Escape or a click outside the card.
    pub(crate) fn close_embedded_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded_preview.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    pub(crate) fn embedded_preview_open(&self) -> bool {
        self.embedded_preview.is_some()
    }
}

/// The card over the listing: title bar, the frame, and a line while the
/// worker is still decoding.
///
/// The frame is one picture per decode. A video timeline would mean asking the
/// worker to seek to arbitrary times, which the Shell's thumbnail provider (the
/// only frame source available without a decoder here) does not offer; that
/// stays out until a real video decoder runs in the worker.
pub(crate) fn render(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.embedded_preview.as_mut()?;
    let title = state.title();
    let zoom = state.zoom;
    let frame = state.frame.clone();
    let scroll = state.scroll.clone();
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width);
    let height = f32::from(viewport.height);
    let card_width = (width * 0.7).clamp(360.0, 1200.0);
    let card_height = (height * 0.78).clamp(240.0, 900.0);
    let left = ((width - card_width) / 2.0).max(0.0);
    let top = ((height - card_height) / 2.0).max(0.0);
    let body_width = (card_width - 16.0).max(1.0);
    let body_height = (card_height - 34.0 - 16.0).max(1.0);
    let body = match frame {
        Some(image) => {
            let natural = image.size(0);
            let picture = size(px(natural.width.0 as f32), px(natural.height.0 as f32));
            let drawn = drawn_size(picture, size(px(body_width), px(body_height)), zoom);
            div()
                .id("embedded-preview-body")
                .flex_1()
                .min_h(px(0.0))
                .overflow_scroll()
                .track_scroll(&scroll)
                .child(
                    div()
                        .min_w(px(body_width))
                        .min_h(px(body_height))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(ImageSource::Render(image))
                                .w(drawn.width)
                                .h(drawn.height)
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .into_any_element()
        }
        None => div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(rgb(theme::muted()))
            .child("正在用独立进程渲染…")
            .into_any_element(),
    };
    let zoom_label = if (zoom - 1.0).abs() < 0.01 {
        "内嵌预览 · 独立进程".to_string()
    } else {
        format!("内嵌预览 · 独立进程 · {}%", (zoom * 100.0).round())
    };
    let backdrop = div()
        .id("embedded-preview-backdrop")
        .absolute()
        .inset_0()
        .bg(gpui::black().opacity(0.25))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|pane, _event, window, cx| pane.close_embedded_preview(window, cx)),
        );
    Some(
        backdrop
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(card_width))
                    .h(px(card_height))
                    .flex()
                    .flex_col()
                    .rounded(px(10.0))
                    .overflow_hidden()
                    .bg(rgb(theme::bg_secondary()))
                    .border_1()
                    .border_color(rgb(theme::border_hover()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_pane, _event, _window, cx| cx.stop_propagation()),
                    )
                    .child(
                        div()
                            .h(px(34.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(rgb(theme::border()))
                            .text_sm()
                            .text_color(rgb(theme::fg()))
                            .child(div().truncate().child(title))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child(zoom_label),
                            ),
                    )
                    .child(body),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::drawn_size;
    use gpui::{px, size};

    #[test]
    fn a_wide_picture_fits_the_body_and_scales_with_the_zoom() {
        let picture = size(px(800.0), px(400.0));
        let body = size(px(400.0), px(400.0));
        let fitted = drawn_size(picture, body, 1.0);
        assert_eq!(f32::from(fitted.width), 400.0);
        assert_eq!(f32::from(fitted.height), 200.0);
        let zoomed = drawn_size(picture, body, 2.0);
        assert_eq!(f32::from(zoomed.width), 800.0);
        assert_eq!(f32::from(zoomed.height), 400.0);
    }

    #[test]
    fn a_tall_picture_fits_by_its_height() {
        let picture = size(px(400.0), px(800.0));
        let body = size(px(400.0), px(200.0));
        let fitted = drawn_size(picture, body, 1.0);
        assert_eq!(f32::from(fitted.width), 100.0);
        assert_eq!(f32::from(fitted.height), 200.0);
    }
}
