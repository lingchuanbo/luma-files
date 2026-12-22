//! Watchdog test fixture: a viewer plugin that loops forever on demand.
//!
//! Built for `wasm32-wasip2` from the real WIT in `../../wit`; the compiled
//! artifact is checked in as `tests/fixtures/hang_viewer.wasm`.
//!
//! Every guest entry point that can run for long can be made to spin forever
//! by choosing a file name:
//!
//! * `open`        — file name contains `loop-open`
//! * `thumbnail`   — file name contains `loop-thumb`
//! * `content`     — file name contains `loop-content` (also hit by `open_file`,
//!   which reads the content right after opening)
//! * `render-page` — file name contains `loop-render`
//! * `rows-at`     — file name contains `loop-rows`
//! * `search`      — file name contains `loop-search`
//! * `set-options` — file name contains `loop-options`
//! * `shutdown`    — after opening a file whose name contains `loop-shutdown`
//!
//! Any other file name behaves normally: `open` returns a one-page paged
//! document, `render-page` returns a 1×1 red image, `rows-at` returns one row,
//! `search` returns `none`, and `thumbnail` returns `none`.

wit_bindgen::generate!({
    path: "../../wit",
    world: "lumafiles:plugin/viewer-plugin",
});

use std::sync::atomic::{AtomicBool, Ordering};

use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use exports::lumafiles::plugin::viewer::{self, Document, Hit, Options, PagedDoc, SearchFlags};
use lumafiles::plugin::types::{Blob, Image, PluginError};

struct HangViewer;

/// Set by `open` when the opened file asks for a looping `shutdown`.
static SHUTDOWN_LOOPS: AtomicBool = AtomicBool::new(false);

fn hang() -> ! {
    loop {
        std::hint::spin_loop();
    }
}

struct HangSession {
    name: String,
    document: Document,
}

impl viewer::GuestSession for HangSession {
    fn content(&self) -> Document {
        if self.name.contains("loop-content") {
            hang();
        }
        self.document.clone()
    }

    fn rows_at(&self, _offset: u64, _count: u32) -> Vec<Vec<String>> {
        if self.name.contains("loop-rows") {
            hang();
        }
        vec![vec!["cell".into()]]
    }

    fn render_page(&self, _index: u32, _width: u32, _height: u32) -> Result<Image, PluginError> {
        if self.name.contains("loop-render") {
            hang();
        }
        Ok(Image {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        })
    }

    fn search(&self, _query: String, _flags: SearchFlags, _from: Option<Hit>) -> Option<Hit> {
        if self.name.contains("loop-search") {
            hang();
        }
        None
    }

    fn set_options(&self, _options: Options) {
        if self.name.contains("loop-options") {
            hang();
        }
    }
}

impl viewer::Guest for HangViewer {
    type Session = HangSession;

    fn detect_string() -> String {
        r#"EXT="PAGES""#.into()
    }

    fn open(file: Blob, _options: Options) -> Result<viewer::Session, PluginError> {
        let name = file.name();
        if name.contains("loop-open") {
            hang();
        }
        if name.contains("loop-shutdown") {
            SHUTDOWN_LOOPS.store(true, Ordering::Relaxed);
        }
        Ok(viewer::Session::new(HangSession {
            name,
            document: Document::Paged(PagedDoc {
                page_count: 1,
                page_width: 16,
                page_height: 16,
            }),
        }))
    }

    fn thumbnail(file: &Blob, _width: u32, _height: u32) -> Option<Image> {
        if file.name().contains("loop-thumb") {
            hang();
        }
        None
    }
}

impl lifecycle::Guest for HangViewer {
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    fn shutdown() {
        if SHUTDOWN_LOOPS.load(Ordering::Relaxed) {
            hang();
        }
    }

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

export!(HangViewer);
