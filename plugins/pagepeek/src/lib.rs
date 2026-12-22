//! PagePeek — a minimal LumaFiles WASM viewer that returns a `paged`
//! document for `.pages` files (P4 `viewer-plugin` world).
//!
//! The `.pages` format is a demo placeholder: any non-empty file opens as
//! three 320×200 pages. `session::render-page` draws each page on demand with
//! its own colour theme, pattern, page-index blocks and page pips.

wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/viewer-plugin" });

use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use exports::lumafiles::plugin::viewer::{self, Document, Hit, Options, PagedDoc, SearchFlags};
use lumafiles::plugin::types::{Blob, Image, PluginError};

/// Number of pages every `.pages` document has.
const PAGE_COUNT: u32 = 3;
/// Page size reported to the host; `render-page` also falls back to it for
/// requests it cannot honour.
const PAGE_WIDTH: u32 = 320;
const PAGE_HEIGHT: u32 = 200;
/// Largest canvas `render-page` will allocate; bigger requests fall back to
/// the declared page size so a bad request cannot exhaust the guest's memory.
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
/// Prefix of the blob `open` reads to reject empty files.
const MIN_READ: u32 = 1024;

/// The plugin object handed to `export!`.
struct PagePeek;

/// One open document: the paged descriptor handed back by `content`.
struct PageSession {
    document: Document,
}

/// One page's palette: the base fill, the pattern colour, the accent used for
/// the page-index blocks and current pip, and the ink used for the other pips.
struct Theme {
    background: [u8; 3],
    pattern: [u8; 3],
    accent: [u8; 3],
    ink: [u8; 3],
}

/// One distinct palette per page: midnight blue, forest green and plum.
const THEMES: [Theme; PAGE_COUNT as usize] = [
    Theme {
        background: [15, 23, 42],
        pattern: [30, 58, 138],
        accent: [34, 211, 238],
        ink: [224, 242, 254],
    },
    Theme {
        background: [5, 46, 22],
        pattern: [22, 101, 52],
        accent: [250, 204, 21],
        ink: [220, 252, 231],
    },
    Theme {
        background: [59, 7, 100],
        pattern: [107, 33, 168],
        accent: [244, 114, 182],
        ink: [250, 232, 255],
    },
];

impl viewer::GuestSession for PageSession {
    fn content(&self) -> Document {
        self.document.clone()
    }

    fn rows_at(&self, _offset: u64, _count: u32) -> Vec<Vec<String>> {
        Vec::new()
    }

    fn render_page(&self, index: u32, width: u32, height: u32) -> Result<Image, PluginError> {
        draw_page(index, width, height)
    }

    fn search(&self, _query: String, _flags: SearchFlags, _from: Option<Hit>) -> Option<Hit> {
        None
    }

    fn set_options(&self, _options: Options) {}
}

impl viewer::Guest for PagePeek {
    type Session = PageSession;

    fn detect_string() -> String {
        r#"EXT="PAGES""#.into()
    }

    fn open(file: Blob, _options: Options) -> Result<viewer::Session, PluginError> {
        let name = file.name();
        if file.read(0, MIN_READ)?.is_empty() {
            return Err(PluginError::Other(format!("{name} is empty")));
        }
        Ok(viewer::Session::new(PageSession {
            document: Document::Paged(PagedDoc {
                page_count: PAGE_COUNT,
                page_width: PAGE_WIDTH,
                page_height: PAGE_HEIGHT,
            }),
        }))
    }

    fn thumbnail(_file: &Blob, _width: u32, _height: u32) -> Option<Image> {
        None
    }
}

impl lifecycle::Guest for PagePeek {
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    fn shutdown() {}

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

/// Draws one page at the requested size as straight RGBA (alpha always 255).
/// `plugin-error::not-supported` for a page index past the third.
fn draw_page(index: u32, width: u32, height: u32) -> Result<Image, PluginError> {
    let Some(theme) = THEMES.get(index as usize) else {
        return Err(PluginError::NotSupported);
    };
    let (width, height) = canvas_size(width, height);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    fill_pattern(&mut rgba, width, height, index, theme);
    paint_index_blocks(&mut rgba, width, height, index, theme);
    paint_page_pips(&mut rgba, width, height, index, theme);
    Ok(Image {
        width,
        height,
        rgba,
    })
}

/// The requested size, or the declared page size when the request is empty or
/// larger than [`MAX_PIXELS`] (so the guest never allocates an unbounded
/// buffer on the host's behalf).
fn canvas_size(width: u32, height: u32) -> (u32, u32) {
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || pixels > MAX_PIXELS {
        (PAGE_WIDTH, PAGE_HEIGHT)
    } else {
        (width, height)
    }
}

/// Paints the full-page pattern: diagonal stripes on page 1, a checkerboard
/// on page 2 and counter-diagonal stripes on page 3. Sizes scale with the
/// smaller canvas side so the patterns also fit a requested page size.
fn fill_pattern(rgba: &mut [u8], width: u32, height: u32, index: u32, theme: &Theme) {
    let unit = width.min(height);
    let stripe = (unit / 10).max(2);
    let cell = (unit / 8).max(3);
    for y in 0..height {
        for x in 0..width {
            let lit = match index {
                0 => ((x + y) / stripe) % 2 == 0,
                1 => ((x / cell) + (y / cell)) % 2 == 0,
                _ => ((x + height - 1 - y) / stripe) % 2 == 0,
            };
            let colour = if lit { theme.pattern } else { theme.background };
            put(rgba, width, x, y, colour);
        }
    }
}

/// Paints `index + 1` accent squares in the top-left corner: a font-free page
/// number, one block for page 1, two for page 2 and three for page 3.
fn paint_index_blocks(rgba: &mut [u8], width: u32, height: u32, index: u32, theme: &Theme) {
    let unit = width.min(height);
    let block = (unit / 5).max(4);
    let gap = (block / 4).max(1);
    let margin = (unit / 16).max(2);
    for number in 0..=index {
        let left = margin.saturating_add(number.saturating_mul(block.saturating_add(gap)));
        fill_square(rgba, width, height, left, margin, block, theme.accent);
    }
}

/// Paints one pip per page along the bottom edge: the current page is a
/// larger accent dot, the others are smaller ink dots. A background ring
/// keeps every dot readable over the pattern.
fn paint_page_pips(rgba: &mut [u8], width: u32, height: u32, index: u32, theme: &Theme) {
    let unit = width.min(height);
    let radius = (unit / 26).max(4);
    let ring = radius + 2;
    let spacing = radius * 3;
    let margin = (unit / 16).max(2);
    let center_y = height.saturating_sub(margin.saturating_add(ring));
    let span = spacing.saturating_mul(PAGE_COUNT - 1);
    let first_x = width.saturating_sub(span) / 2;
    for page in 0..PAGE_COUNT {
        let center_x = first_x.saturating_add(page.saturating_mul(spacing));
        let current = page == index;
        let dot = if current {
            radius
        } else {
            radius.saturating_sub(2).max(2)
        };
        let colour = if current { theme.accent } else { theme.ink };
        let left = center_x.saturating_sub(ring);
        let right = center_x.saturating_add(ring).saturating_add(1).min(width);
        let top = center_y.saturating_sub(ring);
        let bottom = center_y.saturating_add(ring).saturating_add(1).min(height);
        for y in top..bottom {
            for x in left..right {
                let dx = u64::from(x.abs_diff(center_x));
                let dy = u64::from(y.abs_diff(center_y));
                let distance = dx * dx + dy * dy;
                if distance <= u64::from(dot) * u64::from(dot) {
                    put(rgba, width, x, y, colour);
                } else if distance <= u64::from(ring) * u64::from(ring) {
                    put(rgba, width, x, y, theme.background);
                }
            }
        }
    }
}

/// Fills an axis-aligned square with one opaque colour, clipped to the canvas
/// so a block near an edge never writes out of bounds.
fn fill_square(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    left: u32,
    top: u32,
    size: u32,
    colour: [u8; 3],
) {
    let right = left.saturating_add(size).min(width);
    let bottom = top.saturating_add(size).min(height);
    for y in top..bottom {
        for x in left..right {
            put(rgba, width, x, y, colour);
        }
    }
}

/// Writes one opaque straight-RGBA pixel. Callers only pass coordinates
/// inside the `width`×`height` canvas.
fn put(rgba: &mut [u8], width: u32, x: u32, y: u32, colour: [u8; 3]) {
    let offset = (y as usize * width as usize + x as usize) * 4;
    rgba[offset..offset + 4].copy_from_slice(&[colour[0], colour[1], colour[2], 0xff]);
}

export!(PagePeek);
