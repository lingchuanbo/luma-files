//! SampleFS — a tiny read-only virtual filesystem implementing the
//! `fs-plugin` world (P4 slice) of `lumafiles:plugin@0.2.0`.

wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/fs-plugin" });

use std::cell::RefCell;

use exports::lumafiles::plugin::fs_provider::{
    self, ExecResult, FsCapabilities, Verb,
};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::types::{Attrs, Entry, Image, PluginError, Timestamp};

/// The plugin type `export!` hands to the host.
struct SampleFs;

/// One listing, consumed in batches by the host (`next(max)`).
struct SampleListing {
    entries: RefCell<Vec<Entry>>,
}

impl fs_provider::GuestListing for SampleListing {
    fn next(&self, max: u32) -> Result<Vec<Entry>, PluginError> {
        let mut entries = self.entries.borrow_mut();
        let take = (max.max(1) as usize).min(entries.len());
        Ok(entries.drain(..take).collect())
    }
}

fn entry(
    name: &str,
    attrs: Attrs,
    size: Option<u64>,
    modified: Option<i64>,
) -> Entry {
    Entry {
        name: name.into(),
        attrs,
        size,
        modified: modified.map(|seconds| Timestamp {
            seconds,
            nanoseconds: 0,
        }),
        created: None,
        accessed: None,
        unix_mode: None,
        link_target: None,
    }
}

fn root_entries() -> Vec<Entry> {
    vec![
        entry("docs", Attrs::DIRECTORY, None, Some(1_767_225_600)),
        entry("readme.txt", Attrs::empty(), Some(42), Some(1_767_225_600)),
        entry(
            "logo.bin",
            Attrs::READONLY | Attrs::EXECUTABLE,
            Some(4),
            Some(1_767_225_600),
        ),
    ]
}

fn docs_entries() -> Vec<Entry> {
    vec![
        entry("guide.txt", Attrs::empty(), Some(128), Some(1_767_225_600)),
        entry("notes.md", Attrs::empty(), Some(64), Some(1_767_225_600)),
    ]
}

impl fs_provider::Guest for SampleFs {
    type Listing = SampleListing;

    fn root_name() -> String {
        "Sample FS".into()
    }

    fn capabilities() -> FsCapabilities {
        FsCapabilities::EXECUTE | FsCapabilities::PREVIEW | FsCapabilities::ICONS
    }

    fn list(path: String) -> Result<fs_provider::Listing, PluginError> {
        let entries = match path.trim_end_matches('\\') {
            "" => root_entries(),
            "\\docs" => docs_entries(),
            _ => return Err(PluginError::NotFound),
        };
        Ok(fs_provider::Listing::new(SampleListing {
            entries: RefCell::new(entries),
        }))
    }

    fn execute(path: String, verb: Verb) -> Result<ExecResult, PluginError> {
        match verb {
            Verb::Open => match path.trim_end_matches('\\') {
                "\\readme.txt" => Ok(ExecResult::Done),
                "\\docs" => Ok(ExecResult::Navigate("\\docs\\".into())),
                _ => Err(PluginError::NotSupported),
            },
            Verb::Properties => Ok(ExecResult::Done),
            Verb::Chmod(_) | Verb::Command(_) => Err(PluginError::NotSupported),
        }
    }

    fn disconnect(_root: String) {}

    fn preview(path: String, _width: u32, _height: u32) -> Option<Image> {
        if path.trim_end_matches('\\') != "\\readme.txt" {
            return None;
        }
        Some(Image {
            width: 2,
            height: 2,
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255],
        })
    }

    fn icon(_path: String, _size: u32) -> Option<Image> {
        Some(Image {
            width: 1,
            height: 1,
            rgba: vec![10, 80, 200, 255],
        })
    }
}

impl lifecycle::Guest for SampleFs {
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

export!(SampleFs);
