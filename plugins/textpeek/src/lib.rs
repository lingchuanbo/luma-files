//! TextPeek — a minimal LumaFiles WASM viewer plugin (the `viewer-plugin`
//! world of `lumafiles:plugin@0.2.0`).
//!
//! Opens text files and returns a monospaced text document with line numbers
//! (at most 500 lines and 4 MiB per call). Build with
//! `cargo build --target wasm32-wasip2 --release`.

wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/viewer-plugin" });

use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use exports::lumafiles::plugin::viewer::{
    self, Document, Hit, Options, SearchFlags, TextDoc,
};
use lumafiles::plugin::types::{Blob, Image, PluginError};

const MAX_LINES: usize = 500;
const CHUNK: u32 = 1024 * 1024;
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// The plugin object handed to `export!`.
struct TextPeek;

/// One open document: the numbered text.
struct PeekSession {
    document: Document,
}

impl viewer::GuestSession for PeekSession {
    fn content(&self) -> Document {
        self.document.clone()
    }

    fn rows_at(&self, _offset: u64, _count: u32) -> Vec<Vec<String>> {
        Vec::new()
    }

    fn render_page(&self, _index: u32, _width: u32, _height: u32) -> Result<Image, PluginError> {
        Err(PluginError::NotSupported)
    }

    fn search(
        &self,
        _query: String,
        _flags: SearchFlags,
        _from: Option<Hit>,
    ) -> Option<Hit> {
        None
    }

    fn set_options(&self, _options: Options) {}
}

impl viewer::Guest for TextPeek {
    type Session = PeekSession;

    fn detect_string() -> String {
        r#"EXT="TXT" | EXT="LOG" | EXT="MD""#.into()
    }

    fn open(file: Blob, _options: Options) -> Result<viewer::Session, PluginError> {
        let mut bytes = Vec::new();
        let mut offset = 0u64;
        while bytes.len() < MAX_BYTES {
            let chunk = file.read(offset, CHUNK)?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            let room = MAX_BYTES - bytes.len();
            bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if bytes.len() >= MAX_BYTES {
                break;
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut numbered = String::new();
        for (index, line) in text.lines().take(MAX_LINES).enumerate() {
            use std::fmt::Write as _;
            let _ = writeln!(numbered, "{:>4}  {}", index + 1, line);
        }
        let truncated = text.lines().count() > MAX_LINES || bytes.len() >= MAX_BYTES;
        if truncated {
            numbered.push_str("\n… (truncated)\n");
        }
        Ok(viewer::Session::new(PeekSession {
            document: Document::Text(TextDoc {
                text: numbered,
                monospace: true,
                syntax: None,
            }),
        }))
    }

    fn thumbnail(_file: &Blob, _width: u32, _height: u32) -> Option<Image> {
        None
    }
}

impl lifecycle::Guest for TextPeek {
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

export!(TextPeek);
