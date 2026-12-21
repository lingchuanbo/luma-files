//! WASM viewer plugins in the app (P4): F3 hands a local file to the first
//! enabled `[[wasm]]` viewer plugin whose detect string claims it, and opens
//! the returned text/table document in a small LumaFiles window.
//!
//! The plugin is loaded and the document is rendered off the UI thread (the
//! caller runs [`open_document`] on its F3 worker); the window only displays
//! the owned [`WasmDocument`]. Image and paged documents are not drawn by this
//! window yet, so those files fall through to the next plugin or the built-in
//! preview. The bridge the plugin runs in is wasmtime inside LumaFiles.

use std::path::Path;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    px, rgb, size,
};
use gpui_component::Root;
use nohrs_core::config::paths;
use nohrs_plugin_host::{HostOptions, ViewerOptions, WasmDocument, WasmViewer};
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::detect::DetectExpr;
use nohrs_ui::theme::theme;

use super::wasm_content;

/// What a WASM viewer returned for F3: the plugin id, the window title and
/// the owned document to draw.
pub(crate) struct OpenedWasm {
    /// Plugin id from `plugins.toml`.
    pub(crate) plugin: String,
    /// Window title, `Lister - [<file>]`.
    pub(crate) title: String,
    /// The text or table document to show.
    pub(crate) document: WasmDocument,
}

/// Tries the enabled WASM viewer plugins in `plugins.toml` order. Blocking:
/// compiles and runs wasmtime, so only call from the F3 worker thread.
pub(crate) fn open_document(file: &Path) -> Option<OpenedWasm> {
    let config = plugins_file::load(&paths::plugins_file()).ok()?;
    let base = paths::plugins_file().parent().map(Path::to_path_buf);
    let dark = theme::is_dark();
    for plugin in config.wasm.iter().filter(|plugin| plugin.enabled) {
        let path = wasm_content::resolve_path(base.as_deref(), &plugin.path);
        let Ok((manifest, wasm)) = wasm_content::files(&path) else {
            continue;
        };
        if !manifest.has_kind("viewer") {
            continue;
        }
        let scratch = paths::active_config_dir()
            .join("plugins")
            .join("wasm")
            .join(&plugin.id);
        let mut viewer = match WasmViewer::open(
            manifest.clone(),
            &wasm,
            HostOptions::new(&plugin.id, scratch.join("data"), scratch.join("cache")),
        ) {
            Ok(viewer) => viewer,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` could not be loaded: {error}",
                    plugin.id
                );
                continue;
            }
        };
        let detect = viewer.detect_string().unwrap_or_default();
        let expression = match DetectExpr::parse(&detect) {
            Ok(expression) => expression,
            Err(_) => DetectExpr::catch_all(),
        };
        if !expression.matches_path(file, false) {
            viewer.shutdown();
            continue;
        }
        let options = ViewerOptions {
            dark,
            ..ViewerOptions::default()
        };
        let opened = viewer.open_file(file, options);
        viewer.shutdown();
        match opened {
            Ok(document @ (WasmDocument::Text { .. } | WasmDocument::Table { .. })) => {
                return Some(OpenedWasm {
                    plugin: plugin.id.clone(),
                    title: format!("Lister - [{}]", file.display()),
                    document,
                });
            }
            Ok(_) => {
                // Image / paged documents are not drawn by the WASM window yet.
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` could not open {}: {error}",
                    plugin.id,
                    file.display()
                );
            }
        }
    }
    None
}

/// The window showing one WASM viewer document.
struct WasmViewerWindow {
    plugin: String,
    document: WasmDocument,
}

impl Render for WasmViewerWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let dark = theme::is_dark();
        let background = if dark { rgb(0x111827) } else { rgb(0xffffff) };
        let foreground = if dark { rgb(0xe5e7eb) } else { rgb(0x1f2937) };
        let bar_background = if dark { rgb(0x1f2937) } else { rgb(0xf3f4f6) };
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(6.0))
            .bg(bar_background)
            .text_size(px(12.0))
            .child(format!("WASM viewer · {}", self.plugin));
        let body: gpui::AnyElement = match &self.document {
            WasmDocument::Text {
                text,
                monospace,
                syntax: _,
            } => {
                let lines = text.lines().map(|line| {
                    div()
                        .when(*monospace, |line| line.font_family("Consolas"))
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .whitespace_nowrap()
                        .child(SharedString::from(line.to_owned()))
                });
                div()
                    .id("wasm-viewer-text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .px(px(14.0))
                    .py(px(10.0))
                    .children(lines)
                    .into_any_element()
            }
            WasmDocument::Table { columns, rows, .. } => {
                let header_row = div()
                    .flex()
                    .gap(px(18.0))
                    .px(px(14.0))
                    .py(px(6.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .children(
                        columns
                            .iter()
                            .map(|column| div().child(SharedString::from(column.clone()))),
                    );
                let body_rows = rows.iter().map(|row| {
                    div()
                        .flex()
                        .gap(px(18.0))
                        .px(px(14.0))
                        .py(px(4.0))
                        .children(
                            row.iter()
                                .map(|cell| div().child(SharedString::from(cell.clone()))),
                        )
                });
                div()
                    .id("wasm-viewer-table")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(header_row)
                    .children(body_rows)
                    .into_any_element()
            }
            WasmDocument::Image(_) | WasmDocument::Paged { .. } => div()
                .p(px(16.0))
                .child("This document kind is not drawn by the WASM viewer window yet.")
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .child(header)
            .child(body)
    }
}

/// Opens a new top-level window with `document`. Called on the UI thread once
/// the F3 worker has a document.
pub(crate) fn open(
    _file: &Path,
    plugin: String,
    title: String,
    document: WasmDocument,
    cx: &mut App,
) -> anyhow::Result<()> {
    let bounds = Bounds::centered(None, size(px(1000.0), px(720.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from(title)),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: gpui::WindowKind::Normal,
        window_class: Some(nohrs_core::window_class::WASM_VIEWER),
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_min_size: Some(size(px(480.0), px(320.0))),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let view = cx.new(|_| WasmViewerWindow { plugin, document });
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    Ok(())
}
