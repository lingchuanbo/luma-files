//! Native WASM plugin host for LumaFiles — `lumafiles:plugin@0.2.0`.
//!
//! This crate implements the **content** world of the native plugin API:
//! plugins compiled as WebAssembly components for `wasm32-wasip2` that provide
//! extra fields for files (the WDX analogue). It is built on
//! [wasmtime](https://wasmtime.dev) 52 and `wasmtime-wasi` 52 (WASI preview 2,
//! synchronous linker).
//!
//! The authoritative WIT lives in [`wit/lumafiles-plugin.wit`](https://github.com/lingchuanbo/luma-files)
//! next to this crate and is copied verbatim into the plugin template.
//!
//! # What a content plugin can do
//!
//! * Read the one file the host is currently asking about through the
//!   read-only `blob` resource (`name`, `size`, `read`; reads are capped at
//!   4 MiB per call). It never sees other files or the real path.
//! * Use a private key-value store backed by files under
//!   `<data_dir>/kv/<hex key>`.
//! * Use WASI preview 2 with two preopened directories: `/data` (`data_dir`,
//!   persistent) and `/cache` (`cache_dir`, disposable).
//! * Log through `host::log` (forwarded to `tracing`), emit `host::notify`
//!   (logged at info level), and read `host::language` / `host::dark-mode`.
//! * `secret-get` returns `none`, `secret-set` returns `not-supported`,
//!   `secret-delete` is a no-op, and `ask` returns `none`. Content plugins are
//!   never handed a `progress` handle (the imported resource exists only
//!   because the host interface is shared), so they cannot prompt or cancel.
//! * Filesystem plugins implement `lumafiles:plugin/fs-provider`. File
//!   transfers (`get-file` / `put-file`, see [`WasmFsPlugin`]) forward the
//!   guest's `progress.report(done, total)` calls to the caller and honour its
//!   `false` answer: a cancelled transfer ends as [`HostError::Cancelled`]
//!   without poisoning the plugin, and a reporter may block to pause the
//!   transfer from inside the guest call. Progress comes only from guests that
//!   report it; the host does not invent its own byte counts.
//!
//! # Typical use
//!
//! ```no_run
//! use std::path::Path;
//! use nohrs_plugin_host::{ContentPlugin, HostOptions, PluginManifest, WasmFieldResult};
//!
//! # fn demo() -> Result<(), nohrs_plugin_host::HostError> {
//! let manifest = PluginManifest::load(Path::new("plugins/linecount"))?;
//! let mut plugin = ContentPlugin::open(
//!     manifest,
//!     Path::new("plugins/linecount/linecount.wasm"),
//!     HostOptions {
//!         plugin_id: "linecount".into(),
//!         data_dir: "appdata/plugins/linecount/data".into(),
//!         cache_dir: "appdata/plugins/linecount/cache".into(),
//!         language: "en".into(),
//!         dark_mode: false,
//!         call_timeout: Some(nohrs_plugin_host::DEFAULT_CALL_TIMEOUT),
//!     },
//! )?;
//! let detect = plugin.detect_string()?;
//! let fields = plugin.fields()?;
//! if let WasmFieldResult::Value(value) = plugin.get(Path::new("README.md"), 0, 0, true)? {
//!     println!("{} = {value}", fields[0].name);
//! }
//! plugin.shutdown();
//! # Ok(())
//! # }
//! ```
//!
//! # Not in this slice
//!
//! * [`ContentPlugin::set`] always returns [`HostError::Unsupported`]; no
//!   writable-blob is ever handed to a guest.
//! * No real credential store, prompt UI, or notification surface: those
//!   imports are wired to the safe defaults listed above.
//! * Viewer plugins: [`WasmViewer`] loads the `viewer-plugin` world and
//!   exposes `detect_string`, `open_file` (text/image/table/paged documents),
//!   `content`, `rows_at`, `render_page`, `search`, `set_options`, `thumbnail`
//!   and `shutdown`. The app does not render WASM viewer documents yet.
//! * Filesystem plugins may use outbound TCP (and WASI hostname lookup)
//!   through the `wasi:sockets` imports in the `fs-plugin` world, but only
//!   when the manifest opts in with `[permissions] sockets = ["host:port",
//!   ...]`. Without rules every socket operation is denied. Rules are checked
//!   against the resolved address/port at connect time: concrete IPs or host
//!   names (resolved once when the plugin opens), `*` for any address/port;
//!   wildcard host names are rejected, and binds, listeners, UDP and HTTP are
//!   not permitted. See [`SocketRule`] for the syntax and matching details.
//! * Guest calls run synchronously on the calling worker thread. Each plugin
//!   has an epoch watchdog ([`HostOptions::call_timeout`], 10 s by default,
//!   configurable with [`HostOptions::with_call_timeout`] or disabled with
//!   [`HostOptions::without_call_timeout`]): a guest that loops forever or
//!   overruns its limit is interrupted and the call returns
//!   [`HostError::Timeout`]. Limits of the mechanism: interruption is checked
//!   at wasm loop back-edges and function entries, so it is accurate to about
//!   the 20 ms ticker interval, and a guest blocked inside a host/WASI import
//!   is not interrupted until that call returns. `shutdown` and viewer
//!   session drops use a short 250 ms limit when the watchdog is enabled.
//! * wasmtime 52 refuses to re-enter a component instance after a trap, so a
//!   trapped [`ContentPlugin`] must be dropped and reopened. Traps surface as
//!   [`HostError::Wasm`]; the app uses that as its crash-isolation signal.
//!   An instance interrupted by the watchdog is poisoned: later calls on the
//!   same value fail fast with [`HostError::Timeout`] (see `is_poisoned()` on
//!   [`ContentPlugin`], [`WasmViewer`] and [`WasmFsPlugin`]), `shutdown` skips
//!   the guest, and the caller must drop the value and open a new instance.
//! * The watchdog bounds one guest call. While a filesystem transfer's
//!   progress reporter runs (including time it blocks waiting out a pause),
//!   the ticker is held, so paused time is not charged to that budget; guest
//!   execution before and after the pause still is. Cancelling (`false`)
//!   returns promptly and is not a timeout.

// Host I/O in this crate happens on the caller's plugin worker thread (the app
// is expected to call ContentPlugin from a background thread, never the GPUI
// foreground thread). The `disallowed_methods` lint targets app/UI code, so it
// is allowed crate-wide here with this rationale.
#![allow(clippy::disallowed_methods)]

mod bindings;
mod bindings_fs;
mod bindings_viewer;
mod blob;
mod content;
mod error;
mod fs;
mod host;
mod manifest;
mod sockets;
#[cfg(test)]
mod test_support;
mod types;
mod viewer;
mod watchdog;

pub use content::{ContentPlugin, HostOptions};
pub use error::HostError;
pub use fs::{
    MAX_TRANSFER_BYTES, WasmExecResult, WasmFsAttrs, WasmFsCapabilities, WasmFsEntry, WasmFsPlugin,
    WasmFsVerb, WasmTimestamp,
};
pub use manifest::{
    API_VERSION, ContentManifest, FsManifest, Permissions, PluginManifest, ViewerManifest,
};
pub use sockets::{SocketHost, SocketPort, SocketRule};
pub use types::{WasmFieldDef, WasmFieldFlags, WasmFieldKind, WasmFieldResult, WasmFieldValue};
pub use viewer::{ViewerOptions, WasmDocument, WasmHit, WasmImage, WasmSearchFlags, WasmViewer};
pub use watchdog::DEFAULT_CALL_TIMEOUT;
