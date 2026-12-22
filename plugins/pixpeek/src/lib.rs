//! PixPeek — a minimal LumaFiles WASM viewer that returns an `image`
//! document for `.pix` files (P4 `viewer-plugin` world).
//!
//! Demo format: `width: u16 LE`, `height: u16 LE`, then `width * height`
//! straight RGBA bytes (the same layout as `lumafiles:plugin/types.image`).

wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/viewer-plugin" });

use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use exports::lumafiles::plugin::viewer::{self, Document, Hit, Options, SearchFlags};
use lumafiles::plugin::types::{Blob, Image, PluginError};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_PIXELS: usize = 16 * 1024 * 1024;

/// The plugin type `export!` hands to the host.
struct PixPeek;

/// One open document: the decoded image.
struct PixSession {
    document: Document,
}

impl viewer::GuestSession for PixSession {
    fn content(&self) -> Document {
        self.document.clone()
    }

    fn rows_at(&self, _offset: u64, _count: u32) -> Vec<Vec<String>> {
        Vec::new()
    }

    fn render_page(&self, _index: u32, _width: u32, _height: u32) -> Result<Image, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn search(&self, _query: String, _flags: SearchFlags, _from: Option<Hit>) -> Option<Hit> {
        None
    }

    fn set_options(&self, _options: Options) {}
}

fn read_all(file: &Blob) -> Result<Vec<u8>, PluginError> {
    let mut bytes = Vec::new();
    let mut offset = 0u64;
    while bytes.len() < MAX_BYTES {
        let chunk = file.read(offset, 1024 * 1024)?;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        let room = MAX_BYTES - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Option<Image> {
    if bytes.len() < 4 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([bytes[0], bytes[1]]));
    let height = u32::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if width == 0 || height == 0 || width as usize * height as usize > MAX_PIXELS {
        return None;
    }
    let expected = width as usize * height as usize * 4;
    let rgba = bytes.get(4..4 + expected)?.to_vec();
    Some(Image {
        width,
        height,
        rgba,
    })
}

impl viewer::Guest for PixPeek {
    type Session = PixSession;

    fn detect_string() -> String {
        r#"EXT="PIX""#.into()
    }

    fn open(file: Blob, _options: Options) -> Result<viewer::Session, PluginError> {
        let bytes = read_all(&file)?;
        let image = decode(&bytes).ok_or_else(|| PluginError::Other("not a .pix image".into()))?;
        Ok(viewer::Session::new(PixSession {
            document: Document::Image(image),
        }))
    }

    fn thumbnail(file: &Blob, _width: u32, _height: u32) -> Option<Image> {
        let bytes = read_all(file).ok()?;
        decode(&bytes)
    }
}

impl lifecycle::Guest for PixPeek {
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

export!(PixPeek);
