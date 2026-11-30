//! The embedded preview: a card over the listing whose picture is rendered by
//! the separate preview process.
//!
//! This is DirectLook's host half, in the form GPUI allows: Win32 will not let
//! another process's window paint over GPUI's DirectComposition surface, so the
//! preview process stays a process and only its pixels cross over. The worker
//! decodes (its own crash domain, its own decoder), the explorer draws the
//! frame with the same `RenderImage` path its thumbnails use.

use std::path::Path;
use std::sync::Arc;

use gpui::*;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::tf;
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The panel while it is open.
pub(crate) struct State {
    /// The file being previewed.
    pub(crate) path: String,
    /// The frame the preview process sent back, once it has.
    pub(crate) frame: Option<Arc<RenderImage>>,
}

impl State {
    fn title(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }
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
        });
        // The panel takes the keyboard: Escape must reach this pane even when
        // the command palette opened it.
        cx.focus_self(window);
        let task = cx.background_spawn(async move { crate::frame::request_frame(&path, 1600) });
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
                cx.notify();
            })
            .log_err();
        })
        .detach();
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
pub(crate) fn render(
    page: &mut ExplorerPane,
    window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.embedded_preview.as_ref()?;
    let title = state.title();
    let frame = state.frame.clone();
    let backdrop = div()
        .id("embedded-preview-backdrop")
        .absolute()
        .inset_0()
        .bg(gpui::black().opacity(0.25))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|pane, _event, window, cx| pane.close_embedded_preview(window, cx)),
        );
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width);
    let height = f32::from(viewport.height);
    let card_width = (width * 0.7).clamp(360.0, 1200.0);
    let card_height = (height * 0.78).clamp(240.0, 900.0);
    let left = ((width - card_width) / 2.0).max(0.0);
    let top = ((height - card_height) / 2.0).max(0.0);
    let body = match frame {
        Some(image) => div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .p(px(8.0))
            .child(
                img(ImageSource::Render(image))
                    .max_w_full()
                    .max_h_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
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
                                    .child("内嵌预览 · 独立进程"),
                            ),
                    )
                    .child(body),
            )
            .into_any_element(),
    )
}
