//! WASM viewer plugins in the app (P4): F3 hands a local file to the first
//! enabled `[[wasm]]` viewer plugin whose detect string claims it, and opens
//! the returned text/table/image/paged document in a small LumaFiles window.
//!
//! The plugin is loaded and the document is rendered off the UI thread (the
//! caller runs [`open_document`] on its F3 worker); the window only displays
//! the owned [`ShownDocument`]. Text, tables and images are drawn from the
//! returned document; for a paged document the worker renders every page up
//! front through `WasmViewer::render_page`, so no guest session has to stay
//! alive for the window to turn pages. The bridge the plugin runs in is
//! wasmtime inside LumaFiles.

use std::path::Path;

use gpui::KeyDownEvent;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, ImageSource, ObjectFit, SharedString, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, img, px, rgb, size,
};
use gpui_component::Root;
use nohrs_core::config::paths;
use nohrs_plugin_host::{HostOptions, ViewerOptions, WasmDocument, WasmImage, WasmViewer};
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::detect::DetectExpr;
use nohrs_ui::theme::theme;

use super::wasm_content;

/// Most pages of a paged document the window will show. Every page is
/// rendered when the document is opened, so this bounds the worker's time and
/// the memory the window keeps.
const MAX_PAGES: u32 = 32;
/// Largest single page (in pixels) accepted from a viewer plugin.
const MAX_PAGE_PIXELS: u64 = 16 * 1024 * 1024;
/// Largest total pixel payload for all pages of one document.
const MAX_PAGED_BYTES: usize = 128 * 1024 * 1024;

/// A paged document whose pages the plugin worker has already rendered.
#[derive(Clone)]
pub(crate) struct PagedDocument {
    /// Page images in order. Never empty: the opener rejects empty documents.
    pages: Vec<WasmImage>,
}

/// A viewer result in the form the window draws it.
#[derive(Clone)]
pub(crate) enum ShownDocument {
    /// Plain text, optionally monospace.
    Text {
        /// The document text.
        text: String,
        /// Whether the plugin suggests a monospace font.
        monospace: bool,
    },
    /// A table with columns and rows.
    Table {
        /// Column headers.
        columns: Vec<String>,
        /// Rows as string cells, one vector per row.
        rows: Vec<Vec<String>>,
    },
    /// A raster image.
    Image(WasmImage),
    /// A paginated document with every shown page already rendered.
    Paged(PagedDocument),
}

/// What a WASM viewer returned for F3: the plugin id, the window title, the
/// listing order the viewer walks (N/P) and the owned document to draw.
pub(crate) struct OpenedWasm {
    /// Plugin id from `plugins.toml`.
    pub(crate) plugin: String,
    /// Window title, `Lister - [<file>]`.
    pub(crate) title: String,
    /// The document to show; a paged one arrives with its pages rendered.
    pub(crate) document: ShownDocument,
    /// The listing's file paths, for N / P navigation.
    pub(crate) entries: Vec<String>,
    /// The index of the file being shown in `entries`.
    pub(crate) index: usize,
}

/// Tries the enabled WASM viewer plugins in `plugins.toml` order. Blocking:
/// compiles and runs wasmtime, so only call from the F3 worker thread.
pub(crate) fn open_document(file: &Path, entries: Vec<String>, index: usize) -> Option<OpenedWasm> {
    let config = plugins_file::load(&paths::plugins_file()).ok()?;
    let base = paths::plugins_file().parent().map(Path::to_path_buf);
    let dark = theme::is_dark();
    for plugin in config.wasm.iter().filter(|plugin| plugin.enabled) {
        let path = wasm_content::resolve_path(base.as_deref(), &plugin.path);
        let Ok((manifest, wasm)) = wasm_content::files(&path) else {
            continue;
        };
        if !manifest.has_kind("viewer") || !manifest.viewer.allows("viewer") {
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
        let document = match opened {
            Ok(document) => show_document(&mut viewer, &plugin.id, document),
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` could not open {}: {error}",
                    plugin.id,
                    file.display()
                );
                None
            }
        };
        viewer.shutdown();
        if let Some(document) = document {
            return Some(OpenedWasm {
                plugin: plugin.id.clone(),
                title: format!("Lister - [{}]", file.display()),
                document,
                entries,
                index,
            });
        }
    }
    None
}

/// Turns the guest's document into what the window draws. A paged document
/// has all its pages rendered here, while the session is still open, so the
/// window only ever holds owned images. `None` (already logged) means this
/// plugin cannot show the file and the caller tries the next one.
fn show_document(
    viewer: &mut WasmViewer,
    plugin_id: &str,
    document: WasmDocument,
) -> Option<ShownDocument> {
    match document {
        WasmDocument::Text {
            text,
            monospace,
            syntax: _,
        } => Some(ShownDocument::Text { text, monospace }),
        WasmDocument::Table {
            columns,
            rows,
            total_rows: _,
        } => Some(ShownDocument::Table { columns, rows }),
        WasmDocument::Image(image) => Some(ShownDocument::Image(image)),
        WasmDocument::Paged {
            page_count,
            page_width,
            page_height,
        } => render_pages(viewer, plugin_id, page_count, page_width, page_height)
            .map(ShownDocument::Paged),
    }
}

/// Renders every page of a paged document through the open session. Returns
/// `None` after logging when the document is empty, too large, or a page
/// fails or comes back malformed.
fn render_pages(
    viewer: &mut WasmViewer,
    plugin_id: &str,
    page_count: u32,
    page_width: u32,
    page_height: u32,
) -> Option<PagedDocument> {
    if page_count == 0 {
        tracing::warn!(
            target: "lumafiles::plugin",
            "WASM viewer `{plugin_id}` returned a paged document with no pages"
        );
        return None;
    }
    let declared_pixels = u64::from(page_width) * u64::from(page_height);
    if page_width == 0 || page_height == 0 || declared_pixels > MAX_PAGE_PIXELS {
        tracing::warn!(
            target: "lumafiles::plugin",
            "WASM viewer `{plugin_id}` returned an unsupported page size {page_width}x{page_height}"
        );
        return None;
    }
    if page_count > MAX_PAGES {
        tracing::warn!(
            target: "lumafiles::plugin",
            "WASM viewer `{plugin_id}` returned {page_count} pages; only the first {MAX_PAGES} are shown"
        );
    }
    let count = page_count.min(MAX_PAGES) as usize;
    let mut pages = Vec::with_capacity(count);
    let mut total_bytes = 0usize;
    for index in 0..count {
        let image = match viewer.render_page(index as u32, page_width, page_height) {
            Ok(image) => image,
            Err(error) => {
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{plugin_id}` could not render page {} of {page_count}: {error}",
                    index + 1
                );
                return None;
            }
        };
        let pixels = u64::from(image.width) * u64::from(image.height);
        // Check `pixels` against the cap before multiplying by four so the
        // byte count cannot overflow.
        let valid = image.width > 0
            && image.height > 0
            && pixels <= MAX_PAGE_PIXELS
            && image.rgba.len() == (pixels * 4) as usize;
        if !valid {
            tracing::warn!(
                target: "lumafiles::plugin",
                "WASM viewer `{plugin_id}` returned an invalid image for page {}: {}x{} with {} bytes",
                index + 1,
                image.width,
                image.height,
                image.rgba.len()
            );
            return None;
        }
        total_bytes = total_bytes.saturating_add(image.rgba.len());
        if total_bytes > MAX_PAGED_BYTES {
            tracing::warn!(
                target: "lumafiles::plugin",
                "WASM viewer `{plugin_id}` returned more than {MAX_PAGED_BYTES} bytes of pages"
            );
            return None;
        }
        pages.push(image);
    }
    Some(PagedDocument { pages })
}

/// Asks the enabled WASM viewer plugins for a thumbnail of `file` (at most
/// `edge`×`edge`), in `plugins.toml` order. Blocking: runs on a thumbnail
/// worker thread. Returns `None` when no plugin claims the file or none makes
/// a picture, so the caller can fall back to the file-type icon.
pub(crate) fn thumbnail(file: &Path, edge: u32) -> Option<gpui::RenderImage> {
    let config = plugins_file::load(&paths::plugins_file()).ok()?;
    let base = paths::plugins_file().parent().map(Path::to_path_buf);
    let edge = edge.clamp(32, 1024);
    for plugin in config.wasm.iter().filter(|plugin| plugin.enabled) {
        let path = wasm_content::resolve_path(base.as_deref(), &plugin.path);
        let Ok((manifest, wasm)) = wasm_content::files(&path) else {
            continue;
        };
        if !manifest.has_kind("viewer") || !manifest.viewer.allows("thumbnail") {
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
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` could not be loaded for a thumbnail: {error}",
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
        let shot = viewer.thumbnail(file, edge, edge);
        viewer.shutdown();
        match shot {
            Ok(Some(image)) => {
                if let Some(render) = rgba_image(image.width, image.height, image.rgba) {
                    tracing::debug!(
                        target: "lumafiles::plugin",
                        "WASM viewer `{}` made a {}x{} thumbnail for {}",
                        plugin.id,
                        image.width,
                        image.height,
                        file.display()
                    );
                    return Some(render);
                }
                tracing::warn!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` returned a thumbnail whose pixels do not fit its size",
                    plugin.id
                );
            }
            Ok(None) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` has no thumbnail for {}",
                    plugin.id,
                    file.display()
                );
            }
            Err(error) => {
                tracing::debug!(
                    target: "lumafiles::plugin",
                    "WASM viewer `{}` did not make a thumbnail for {}: {error}",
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
    focus_handle: FocusHandle,
    plugin: String,
    entries: Vec<String>,
    index: usize,
    document: ShownDocument,
    /// Zero-based index of the page shown for a paged document.
    page: usize,
    loading: bool,
}

impl WasmViewerWindow {
    /// Opens `path` (the entry at `index`) in the background and replaces the
    /// document when a WASM viewer answers.
    fn load(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        // Update the title bar right away so N / P never leaves the previous
        // file's name above the new document.
        window.set_window_title(&format!("Lister - [{path}]"));
        self.loading = true;
        cx.notify();
        let (sender, receiver) = async_channel::bounded(1);
        let target = path.clone();
        std::thread::spawn(move || {
            let opened = open_document(Path::new(&target), Vec::new(), 0);
            let _ = sender.send_blocking(opened);
        });
        cx.spawn(async move |this, cx| {
            let Ok(opened) = receiver.recv().await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.loading = false;
                if let Some(opened) = opened {
                    view.plugin = opened.plugin;
                    view.document = opened.document;
                    view.page = 0;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `N` / `Space` / `Right` = next file, `P` / `Backspace` / `Left` =
    /// previous file; the list wraps, as the WLX lister does.
    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.entries.is_empty() || self.loading {
            return;
        }
        let count = self.entries.len() as isize;
        let next = (self.index as isize + delta).rem_euclid(count) as usize;
        if next == self.index {
            return;
        }
        self.index = next;
        let path = self.entries[next].clone();
        self.load(path, window, cx);
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.entries.get(self.index).cloned() else {
            return;
        };
        self.load(path, window, cx);
    }

    /// `PageDown` / `Down` goes one page forward, `PageUp` / `Up` one back;
    /// the first and last pages are the end of the road (no wrapping).
    /// Returns whether the key belongs to the document: only paged documents
    /// have pages, so for any other document the key is left unhandled.
    fn turn_page(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let ShownDocument::Paged(paged) = &self.document else {
            return false;
        };
        if self.loading || paged.pages.is_empty() {
            return true;
        }
        let next = stepped_page(self.page, delta, paged.pages.len());
        if next != self.page {
            self.page = next;
            cx.notify();
        }
        true
    }
}

/// The page shown after a `PageDown`/`PageUp` step: clamped to the first and
/// last page, never wrapping.
fn stepped_page(current: usize, delta: isize, page_count: usize) -> usize {
    current
        .saturating_add_signed(delta)
        .min(page_count.saturating_sub(1))
}

/// The header line above the document. Paged documents add the current page
/// and how many pages were rendered.
fn header_text(
    plugin: &str,
    index: usize,
    total: usize,
    document: &ShownDocument,
    page: usize,
    loading: bool,
) -> String {
    let loading = if loading { " …" } else { "" };
    match document {
        ShownDocument::Paged(paged) => format!(
            "WASM viewer · {plugin} · {}/{total} · page {}/{}{loading}",
            index + 1,
            page.min(paged.pages.len().saturating_sub(1)) + 1,
            paged.pages.len(),
        ),
        _ => format!("WASM viewer · {plugin} · {}/{total}{loading}", index + 1),
    }
}

/// Straight RGBA from a viewer plugin → GPUI's premultiplied BGRA. The
/// conversion lives here (instead of going through `wfx`) so the WASM viewer
/// window keeps its own pixel handling; the layout GPUI expects is the same
/// one `wfx::rgba_image` documents.
fn premultiply_bgra(rgba: Vec<u8>) -> Vec<u8> {
    let mut bgra = rgba;
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        let premultiply = |channel: u8| ((u16::from(channel) * alpha + 127) / 255) as u8;
        let (red, green, blue) = (pixel[0], pixel[1], pixel[2]);
        pixel[0] = premultiply(blue);
        pixel[1] = premultiply(green);
        pixel[2] = premultiply(red);
    }
    bgra
}

fn rgba_image(width: u32, height: u32, rgba: Vec<u8>) -> Option<gpui::RenderImage> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    if width == 0 || height == 0 || expected != Some(rgba.len()) {
        return None;
    }
    super::thumbnails::render_image(width, height, premultiply_bgra(rgba))
}

impl Render for WasmViewerWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(header_text(
                &self.plugin,
                self.index,
                self.entries.len(),
                &self.document,
                self.page,
                self.loading,
            ));
        let body: gpui::AnyElement = match &self.document {
            ShownDocument::Text { text, monospace } => {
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
            ShownDocument::Table { columns, rows } => {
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
            ShownDocument::Image(image) => {
                match rgba_image(image.width, image.height, image.rgba.clone()) {
                    Some(render) => div()
                        .id("wasm-viewer-image")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_scroll()
                        .child(
                            img(ImageSource::Render(std::sync::Arc::new(render)))
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element(),
                    None => div()
                        .p(px(16.0))
                        .child("The viewer returned an invalid image document.")
                        .into_any_element(),
                }
            }
            ShownDocument::Paged(paged) => match paged.pages.get(self.page) {
                Some(image) => match rgba_image(image.width, image.height, image.rgba.clone()) {
                    Some(render) => div()
                        .id("wasm-viewer-page")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_scroll()
                        .child(
                            img(ImageSource::Render(std::sync::Arc::new(render)))
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element(),
                    None => div()
                        .p(px(16.0))
                        .child("The viewer returned an invalid page image.")
                        .into_any_element(),
                },
                None => div()
                    .p(px(16.0))
                    .child("This page is not available.")
                    .into_any_element(),
            },
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .bg(background)
            .text_color(foreground)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let handled = match key {
                    "escape" => {
                        window.remove_window();
                        true
                    }
                    "n" | "space" | "right" if !event.keystroke.modifiers.control => {
                        this.step(1, window, cx);
                        true
                    }
                    "p" | "backspace" | "left" if !event.keystroke.modifiers.control => {
                        this.step(-1, window, cx);
                        true
                    }
                    "f2" => {
                        this.reload(window, cx);
                        true
                    }
                    "pagedown" | "down" if !event.keystroke.modifiers.control => {
                        this.turn_page(1, cx)
                    }
                    "pageup" | "up" if !event.keystroke.modifiers.control => this.turn_page(-1, cx),
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                }
            }))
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
    document: ShownDocument,
    entries: Vec<String>,
    index: usize,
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
        let view = cx.new(|cx| WasmViewerWindow {
            focus_handle: cx.focus_handle(),
            plugin,
            entries,
            index,
            document,
            page: 0,
            loading: false,
        });
        view.update(cx, |view, _cx| view.focus_handle.focus(window));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(width: u32, height: u32) -> WasmImage {
        WasmImage {
            width,
            height,
            rgba: vec![0x80; width as usize * height as usize * 4],
        }
    }

    #[test]
    fn premultiply_bgra_swaps_red_and_blue_and_applies_alpha() {
        let straight = vec![
            10, 20, 30, 255, // opaque: only the channel order changes
            255, 128, 0, 128, // half transparent: channels are premultiplied
        ];
        let converted = premultiply_bgra(straight);
        assert_eq!(&converted[..4], &[30, 20, 10, 255]);
        assert_eq!(&converted[4..], &[0, 64, 128, 128]);
    }

    #[test]
    fn rgba_image_rejects_buffers_that_do_not_match_the_size() {
        assert!(rgba_image(2, 2, vec![0; 15]).is_none());
        assert!(rgba_image(2, 2, vec![0; 17]).is_none());
        assert!(rgba_image(0, 2, Vec::new()).is_none());
        assert!(rgba_image(2, 0, Vec::new()).is_none());
    }

    #[test]
    fn rgba_image_accepts_a_matching_buffer() {
        assert!(rgba_image(2, 1, vec![255; 8]).is_some());
    }

    #[test]
    fn header_keeps_the_existing_shape_for_non_paged_documents() {
        let document = ShownDocument::Text {
            text: "hello".into(),
            monospace: true,
        };
        assert_eq!(
            header_text("textpeek", 0, 3, &document, 0, false),
            "WASM viewer · textpeek · 1/3"
        );
        assert_eq!(
            header_text("textpeek", 2, 3, &document, 0, true),
            "WASM viewer · textpeek · 3/3 …"
        );
    }

    #[test]
    fn header_adds_the_page_for_paged_documents() {
        let document = ShownDocument::Paged(PagedDocument {
            pages: vec![page(4, 2), page(4, 2), page(4, 2)],
        });
        assert_eq!(
            header_text("pagepeek", 0, 3, &document, 0, false),
            "WASM viewer · pagepeek · 1/3 · page 1/3"
        );
        assert_eq!(
            header_text("pagepeek", 1, 4, &document, 2, false),
            "WASM viewer · pagepeek · 2/4 · page 3/3"
        );
        assert_eq!(
            header_text("pagepeek", 0, 3, &document, 2, true),
            "WASM viewer · pagepeek · 1/3 · page 3/3 …"
        );
    }

    #[test]
    fn header_clamps_a_page_that_no_longer_exists() {
        let document = ShownDocument::Paged(PagedDocument {
            pages: vec![page(4, 2), page(4, 2)],
        });
        assert_eq!(
            header_text("pagepeek", 0, 2, &document, 99, false),
            "WASM viewer · pagepeek · 1/2 · page 2/2"
        );
    }

    #[test]
    fn page_steps_clamp_at_both_ends_instead_of_wrapping() {
        assert_eq!(stepped_page(0, 1, 3), 1);
        assert_eq!(stepped_page(1, 1, 3), 2);
        assert_eq!(stepped_page(2, 1, 3), 2);
        assert_eq!(stepped_page(2, -1, 3), 1);
        assert_eq!(stepped_page(0, -1, 3), 0);
        assert_eq!(stepped_page(0, 1, 0), 0);
    }
}
