//! Watchdog test fixture: a copy of SampleFS that loops forever on demand.
//!
//! Built for `wasm32-wasip2` from the real WIT in `../../wit`; the compiled
//! artifact is checked in as `tests/fixtures/hang_fs.wasm`.
//!
//! `root_name` and `capabilities` always spin forever. Every other entry point
//! spins when the relevant path argument contains `loop`:
//!
//! * `list("\\loop...")` spins inside `list`; `list("\\loop-next")` returns a
//!   listing whose `next` spins forever (the host shares one deadline across
//!   `list` and all `listing.next` batches).
//! * `get-file` / `put-file` spin when `remote` contains `loop`.
//! * `transfer-within` spins when `from` or `to` contains `loop`.
//! * `delete`, `make-dir`, `remove-dir`, `set-attrs`, `set-times`, `execute`,
//!   `preview` and `icon` spin when `path` contains `loop`.
//! * `disconnect` spins when `root` contains `loop`.
//!
//! Any other argument behaves like SampleFS (in-memory tree, WASI streams).

wit_bindgen::generate!({
    path: "../../wit",
    world: "lumafiles:plugin/fs-plugin",
    // The fs world imports WASI streams (`input-stream`/`output-stream`) plus
    // the sockets/clocks interfaces a network-backed plugin may use. This
    // fixture uses only streams, but wit-bindgen needs every imported WASI
    // interface mapped. Generate them all in-crate, so the guest needs no
    // extra `wasi` dependency.
    with: {
        "wasi:io/error@0.2.0": generate,
        "wasi:io/poll@0.2.0": generate,
        "wasi:io/streams@0.2.0": generate,
        "wasi:clocks/monotonic-clock@0.2.0": generate,
        "wasi:sockets/network@0.2.0": generate,
        "wasi:sockets/instance-network@0.2.0": generate,
        "wasi:sockets/tcp@0.2.0": generate,
        "wasi:sockets/tcp-create-socket@0.2.0": generate,
        "wasi:sockets/ip-name-lookup@0.2.0": generate,
    },
});

use std::cell::RefCell;
use std::sync::Mutex;

use exports::lumafiles::plugin::fs_provider::{self, ExecResult, FsCapabilities, Verb};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::host::Progress;
use lumafiles::plugin::types::{Attrs, Entry, Image, PluginError, Timestamp};
use wasi::io::streams::{InputStream, OutputStream, StreamError};

/// The plugin type `export!` hands to the host.
struct SampleFs;

/// Modification time of the default entries (2026-01-01T00:00:00Z).
const DEFAULT_TIME: i64 = 1_767_225_600;
/// Largest file SampleFS keeps in memory (64 MiB, the host's transfer limit).
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Chunk size for `output-stream.blocking-write-and-flush` (WASI limit 4096).
const WRITE_CHUNK: usize = 4096;
/// Chunk size requested from `input-stream.blocking-read`.
const READ_CHUNK: u64 = 64 * 1024;

/// One listing, consumed in batches by the host (`next(max)`).
struct SampleListing {
    entries: RefCell<Vec<Entry>>,
    /// When set, `next` spins forever instead of draining `entries`.
    loop_next: bool,
}

impl fs_provider::GuestListing for SampleListing {
    fn next(&self, max: u32) -> Result<Vec<Entry>, PluginError> {
        if self.loop_next {
            hang();
        }
        let mut entries = self.entries.borrow_mut();
        let take = (max.max(1) as usize).min(entries.len());
        Ok(entries.drain(..take).collect())
    }
}

/// Spin at a wasm loop back-edge so the epoch watchdog can interrupt it.
fn hang() -> ! {
    loop {
        std::hint::spin_loop();
    }
}

/// One file or directory in the in-memory filesystem. Paths are canonical:
/// `\` for the root, `\name` and `\dir\name` otherwise.
#[derive(Clone)]
struct Item {
    path: String,
    is_dir: bool,
    data: Vec<u8>,
    attrs: Attrs,
    modified: Option<Timestamp>,
    created: Option<Timestamp>,
    accessed: Option<Timestamp>,
}

impl Item {
    fn dir(path: impl Into<String>, attrs: Attrs) -> Self {
        Self {
            path: path.into(),
            is_dir: true,
            data: Vec::new(),
            attrs: attrs | Attrs::DIRECTORY,
            modified: Some(timestamp(DEFAULT_TIME)),
            created: None,
            accessed: None,
        }
    }

    fn file(path: impl Into<String>, data: Vec<u8>, attrs: Attrs) -> Self {
        Self {
            path: path.into(),
            is_dir: false,
            data,
            attrs,
            modified: Some(timestamp(DEFAULT_TIME)),
            created: None,
            accessed: None,
        }
    }
}

struct State {
    items: Vec<Item>,
}

impl State {
    fn new() -> Self {
        Self {
            items: vec![
                Item::dir("\\docs", Attrs::empty()),
                Item::file(
                    "\\readme.txt",
                    padded("SampleFS virtual file: hello, LumaFiles!", 42),
                    Attrs::empty(),
                ),
                Item::file(
                    "\\logo.bin",
                    vec![0x4C, 0x46, 0x53, 0x01],
                    Attrs::READONLY | Attrs::EXECUTABLE,
                ),
                Item::file(
                    "\\docs\\guide.txt",
                    padded("SampleFS guide: move files with WASI streams.", 128),
                    Attrs::empty(),
                ),
                Item::file(
                    "\\docs\\notes.md",
                    padded("# SampleFS notes\n\nUploaded files live in memory.", 64),
                    Attrs::empty(),
                ),
            ],
        }
    }

    fn index_of(&self, path: &str) -> Option<usize> {
        self.items.iter().position(|item| item.path == path)
    }

    fn is_dir(&self, path: &str) -> bool {
        path == "\\"
            || self
                .items
                .iter()
                .any(|item| item.path == path && item.is_dir)
    }

    fn find(&self, path: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.path == path)
    }

    fn children(&self, dir: &str) -> Vec<Entry> {
        self.items
            .iter()
            .filter(|item| item.path != dir && parent_of(&item.path) == dir)
            .map(to_entry)
            .collect()
    }
}

/// SampleFS's whole state for this component instance.
fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    let mut guard = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(guard.get_or_insert_with(State::new))
}

fn timestamp(seconds: i64) -> Timestamp {
    Timestamp {
        seconds,
        nanoseconds: 0,
    }
}

/// Build a UTF-8 file of exactly `len` bytes starting with `text`; short text
/// is space-padded and the final byte is a newline.
fn padded(text: &str, len: usize) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    assert!(bytes.len() <= len && len > 0, "sample text does not fit");
    bytes.resize(len, b' ');
    bytes[len - 1] = b'\n';
    bytes
}

/// Canonicalize a guest path: must start with `\`, trailing `\` is ignored,
/// root stays `\`, and `.`/`..` components are refused.
fn normalize(path: &str) -> Result<String, PluginError> {
    if !path.starts_with('\\') {
        return Err(PluginError::NotFound);
    }
    let trimmed = path.trim_end_matches('\\');
    let trimmed = if trimmed.is_empty() { "\\" } else { trimmed };
    if trimmed
        .split('\\')
        .any(|part| part == "." || part == ".." || part.contains('/'))
    {
        return Err(PluginError::AccessDenied);
    }
    Ok(trimmed.to_owned())
}

/// Parent directory of a canonical non-root path (`\` for root children).
fn parent_of(path: &str) -> &str {
    match path.rfind('\\') {
        Some(0) | None => "\\",
        Some(index) => &path[..index],
    }
}

fn name_of(path: &str) -> &str {
    match path.rfind('\\') {
        Some(index) => &path[index + 1..],
        None => path,
    }
}

fn to_entry(item: &Item) -> Entry {
    let mut attrs = item.attrs;
    if item.is_dir {
        attrs |= Attrs::DIRECTORY;
    } else {
        attrs &= !Attrs::DIRECTORY;
    }
    Entry {
        name: name_of(&item.path).to_owned(),
        attrs,
        size: if item.is_dir {
            None
        } else {
            Some(item.data.len() as u64)
        },
        modified: item.modified,
        created: item.created,
        accessed: item.accessed,
        unix_mode: None,
        link_target: None,
    }
}

fn io_error(error: impl std::fmt::Debug) -> PluginError {
    PluginError::Io(format!("{error:?}"))
}

/// Report progress; `false` means the user cancelled.
fn check_report(progress: &Progress, done: u64, total: Option<u64>) -> Result<(), PluginError> {
    if progress.report(done, total) {
        Ok(())
    } else {
        Err(PluginError::Aborted)
    }
}

impl fs_provider::Guest for SampleFs {
    type Listing = SampleListing;

    fn root_name() -> String {
        hang();
    }

    fn capabilities() -> FsCapabilities {
        hang();
    }

    fn list(path: String) -> Result<fs_provider::Listing, PluginError> {
        if path.contains("loop-next") {
            return Ok(fs_provider::Listing::new(SampleListing {
                entries: RefCell::new(Vec::new()),
                loop_next: true,
            }));
        }
        if path.contains("loop") {
            hang();
        }
        let dir = normalize(&path)?;
        let entries = with_state(|state| {
            if !state.is_dir(&dir) {
                return Err(PluginError::NotFound);
            }
            Ok(state.children(&dir))
        })?;
        Ok(fs_provider::Listing::new(SampleListing {
            entries: RefCell::new(entries),
            loop_next: false,
        }))
    }

    fn get_file(
        remote: String,
        sink: OutputStream,
        offset: u64,
        progress: &Progress,
    ) -> Result<(), PluginError> {
        if remote.contains("loop") {
            hang();
        }
        let path = normalize(&remote)?;
        let bytes = with_state(|state| match state.find(&path) {
            Some(item) if !item.is_dir => Ok(item.data.clone()),
            _ => Err(PluginError::NotFound),
        })?;
        let total = bytes.len() as u64;
        if offset > total {
            return Err(PluginError::Io(format!(
                "resume offset {offset} is past the end of {path} ({total} bytes)"
            )));
        }
        check_report(progress, offset, Some(total))?;
        let mut done = offset;
        for chunk in bytes[offset as usize..].chunks(WRITE_CHUNK) {
            sink.blocking_write_and_flush(chunk)
                .map_err(|error| io_error(error))?;
            done += chunk.len() as u64;
            check_report(progress, done, Some(total))?;
        }
        sink.blocking_flush().map_err(|error| io_error(error))?;
        Ok(())
    }

    fn put_file(
        remote: String,
        source: InputStream,
        size: Option<u64>,
        overwrite: bool,
        offset: u64,
        progress: &Progress,
    ) -> Result<(), PluginError> {
        if remote.contains("loop") {
            hang();
        }
        let path = normalize(&remote)?;
        if path == "\\" {
            return Err(PluginError::AccessDenied);
        }
        if size.is_some_and(|size| size > MAX_FILE_BYTES) {
            return Err(PluginError::Io(format!(
                "upload exceeds the {MAX_FILE_BYTES}-byte limit"
            )));
        }
        check_report(progress, offset, size)?;
        let mut incoming = Vec::new();
        let mut received = 0u64;
        loop {
            match source.blocking_read(READ_CHUNK) {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    received += chunk.len() as u64;
                    if offset.saturating_add(received) > MAX_FILE_BYTES {
                        return Err(PluginError::Io(format!(
                            "upload exceeds the {MAX_FILE_BYTES}-byte limit"
                        )));
                    }
                    incoming.extend_from_slice(&chunk);
                    check_report(progress, offset + received, size)?;
                }
                Err(StreamError::Closed) => break,
                Err(error) => return Err(io_error(error)),
            }
        }
        if let Some(expected) = size {
            if offset + received != expected {
                return Err(PluginError::Io(format!(
                    "upload size mismatch: expected {expected} bytes, received {}",
                    offset + received
                )));
            }
        }
        with_state(|state| {
            let parent = parent_of(&path);
            if !state.is_dir(parent) {
                return Err(PluginError::NotFound);
            }
            match state.index_of(&path) {
                Some(index) => {
                    if state.items[index].is_dir {
                        return Err(PluginError::Exists);
                    }
                    if offset == 0 {
                        if !overwrite {
                            return Err(PluginError::Exists);
                        }
                        state.items[index].data = incoming;
                    } else {
                        let existing = &state.items[index].data;
                        if offset > existing.len() as u64 {
                            return Err(PluginError::Io(format!(
                                "resume offset {offset} is past the end of {path} ({} bytes)",
                                existing.len()
                            )));
                        }
                        let mut merged = existing[..offset as usize].to_vec();
                        merged.extend_from_slice(&incoming);
                        state.items[index].data = merged;
                    }
                }
                None => {
                    if offset > 0 {
                        return Err(PluginError::NotFound);
                    }
                    state.items.push(Item::file(path, incoming, Attrs::empty()));
                }
            }
            Ok(())
        })
    }

    fn transfer_within(
        from: String,
        to: String,
        move_: bool,
        overwrite: bool,
    ) -> Result<(), PluginError> {
        if from.contains("loop") || to.contains("loop") {
            hang();
        }
        let from_path = normalize(&from)?;
        let to_path = normalize(&to)?;
        if from_path == to_path {
            return if move_ || overwrite {
                Ok(())
            } else {
                Err(PluginError::Exists)
            };
        }
        with_state(|state| {
            if !state.is_dir(parent_of(&to_path)) {
                return Err(PluginError::NotFound);
            }
            if let Some(target) = state.index_of(&to_path) {
                if state.items[target].is_dir {
                    return Err(PluginError::Exists);
                }
                if !overwrite {
                    return Err(PluginError::Exists);
                }
                state.items.remove(target);
            }
            let source = state
                .index_of(&from_path)
                .filter(|index| !state.items[*index].is_dir)
                .ok_or(PluginError::NotFound)?;
            let mut copy = state.items[source].clone();
            copy.path = to_path;
            if move_ {
                state.items.remove(source);
            }
            state.items.push(copy);
            Ok(())
        })
    }

    fn delete(path: String) -> Result<(), PluginError> {
        if path.contains("loop") {
            hang();
        }
        let path = normalize(&path)?;
        with_state(|state| {
            let index = state.index_of(&path).ok_or(PluginError::NotFound)?;
            if state.items[index].is_dir {
                return Err(PluginError::NotSupported);
            }
            state.items.remove(index);
            Ok(())
        })
    }

    fn make_dir(path: String) -> Result<(), PluginError> {
        if path.contains("loop") {
            hang();
        }
        let path = normalize(&path)?;
        if path == "\\" {
            return Err(PluginError::Exists);
        }
        with_state(|state| {
            if state.find(&path).is_some() || state.is_dir(&path) {
                return Err(PluginError::Exists);
            }
            if !state.is_dir(parent_of(&path)) {
                return Err(PluginError::NotFound);
            }
            state.items.push(Item::dir(path, Attrs::empty()));
            Ok(())
        })
    }

    fn remove_dir(path: String) -> Result<(), PluginError> {
        if path.contains("loop") {
            hang();
        }
        let path = normalize(&path)?;
        if path == "\\" {
            return Err(PluginError::AccessDenied);
        }
        with_state(|state| {
            let index = state.index_of(&path).ok_or(PluginError::NotFound)?;
            if !state.items[index].is_dir {
                return Err(PluginError::NotSupported);
            }
            let prefix = format!("{path}\\");
            if state
                .items
                .iter()
                .any(|item| item.path.starts_with(&prefix))
            {
                return Err(PluginError::Io("directory not empty".into()));
            }
            state.items.remove(index);
            Ok(())
        })
    }

    fn set_attrs(path: String, attrs: Attrs) -> Result<(), PluginError> {
        if path.contains("loop") {
            hang();
        }
        let path = normalize(&path)?;
        with_state(|state| {
            let index = state.index_of(&path).ok_or(PluginError::NotFound)?;
            state.items[index].attrs = attrs;
            Ok(())
        })
    }

    fn set_times(
        path: String,
        modified: Option<Timestamp>,
        created: Option<Timestamp>,
        accessed: Option<Timestamp>,
    ) -> Result<(), PluginError> {
        if path.contains("loop") {
            hang();
        }
        let path = normalize(&path)?;
        with_state(|state| {
            let index = state.index_of(&path).ok_or(PluginError::NotFound)?;
            let item = &mut state.items[index];
            if modified.is_some() {
                item.modified = modified;
            }
            if created.is_some() {
                item.created = created;
            }
            if accessed.is_some() {
                item.accessed = accessed;
            }
            Ok(())
        })
    }

    fn execute(path: String, verb: Verb) -> Result<ExecResult, PluginError> {
        if path.contains("loop") {
            hang();
        }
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

    fn disconnect(root: String) {
        if root.contains("loop") {
            hang();
        }
    }

    fn preview(path: String, _width: u32, _height: u32) -> Option<Image> {
        if path.contains("loop") {
            hang();
        }
        if path.trim_end_matches('\\') != "\\readme.txt" {
            return None;
        }
        Some(Image {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        })
    }

    fn icon(path: String, _size: u32) -> Option<Image> {
        if path.contains("loop") {
            hang();
        }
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
