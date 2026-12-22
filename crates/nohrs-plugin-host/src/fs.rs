//! The filesystem-plugin runtime: loading an `fs-plugin` component, listing a
//! virtual tree, transferring files through WASI streams (`get-file` /
//! `put-file`), mutating entries, running verbs and reading previews/icons.
//!
//! WASI sockets are linked by wasmtime-wasi (`add_to_linker_sync`), but every
//! socket use is gated by the manifest's `[permissions] sockets` allowlist
//! (see [`crate::sockets`] and [`WasmFsPlugin::open`]): with no rules TCP, UDP
//! and name lookup are denied; with rules only outbound TCP connects to an
//! allowed resolved address/port succeed. HTTP is not linked.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime_wasi::p2::pipe::{MemoryInputPipe, MemoryOutputPipe};
use wasmtime_wasi::p2::{DynInputStream, DynOutputStream};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::bindings_fs;
use crate::bindings_fs::exports::lumafiles::plugin::fs_provider::{
    ExecResult, FsCapabilities, Verb,
};
use crate::bindings_fs::exports::lumafiles::plugin::lifecycle as guest_lifecycle;
use crate::bindings_fs::lumafiles::plugin::types::{Attrs, Entry, Image, Timestamp};
use crate::content::HostOptions;
use crate::error::HostError;
use crate::host::{HostState, Progress};
use crate::manifest::{API_VERSION, PluginManifest};
use crate::sockets::SocketAllowlist;
use crate::viewer::WasmImage;
use crate::watchdog::{SHUTDOWN_TIMEOUT, Watchdog, guard_call, guard_call_with_limit};

/// Largest file one `get-file` or `put-file` call may move, and the largest
/// resulting file size a `put-file` may produce (64 MiB). The host buffers a
/// download in memory and uploads from a caller-provided slice, so this bound
/// keeps a guest from exhausting host memory; larger files need a future
/// streaming API.
pub const MAX_TRANSFER_BYTES: u64 = 64 * 1024 * 1024;

/// File attribute bits of one [`WasmFsEntry`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WasmFsAttrs {
    /// The entry is a directory.
    pub directory: bool,
    /// Read-only.
    pub readonly: bool,
    /// Hidden.
    pub hidden: bool,
    /// System file.
    pub system: bool,
    /// Archive bit.
    pub archive: bool,
    /// Symbolic link.
    pub symlink: bool,
    /// Executable file.
    pub executable: bool,
}

/// One entry returned by [`WasmFsPlugin::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmFsEntry {
    /// Name only (never contains a path separator).
    pub name: String,
    /// Attribute bits.
    pub attrs: WasmFsAttrs,
    /// Size in bytes, when known.
    pub size: Option<u64>,
    /// Last modification time.
    pub modified: Option<WasmTimestamp>,
    /// Creation time.
    pub created: Option<WasmTimestamp>,
    /// Last access time.
    pub accessed: Option<WasmTimestamp>,
    /// Unix permission bits, when the plugin knows them.
    pub unix_mode: Option<u32>,
    /// Link target, for symlinks.
    pub link_target: Option<String>,
}

impl WasmFsEntry {
    /// Whether the entry is a directory (a convenience over `attrs.directory`).
    pub fn is_dir(&self) -> bool {
        self.attrs.directory
    }
}

/// A point in time as Unix seconds plus nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmTimestamp {
    /// Seconds since 1970-01-01 UTC (may be negative).
    pub seconds: i64,
    /// Nanoseconds within the second, 0..1_000_000_000.
    pub nanoseconds: u32,
}

/// Which optional operations a filesystem plugin supports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WasmFsCapabilities {
    /// `get-file`.
    pub get: bool,
    /// `put-file`.
    pub put: bool,
    /// `transfer-within` rename.
    pub rename: bool,
    /// `transfer-within` copy.
    pub copy_within: bool,
    /// `delete`.
    pub delete: bool,
    /// `make-dir`.
    pub make_dir: bool,
    /// `remove-dir`.
    pub remove_dir: bool,
    /// `set-attrs`.
    pub set_attrs: bool,
    /// `set-times`.
    pub set_times: bool,
    /// `execute`.
    pub execute: bool,
    /// Resume of transfers (`get-file`/`put-file` with `offset > 0`).
    pub resume: bool,
    /// `preview`.
    pub preview: bool,
    /// `icon`.
    pub icons: bool,
}

/// What [`WasmFsPlugin::execute`] asks the plugin to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmFsVerb {
    /// Double-click / open.
    Open,
    /// Show properties.
    Properties,
    /// Change permissions to this symbolic mode.
    Chmod(String),
    /// Run a plugin-defined command.
    Command(String),
}

/// What came of [`WasmFsPlugin::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmExecResult {
    /// The plugin handled it.
    Done,
    /// Download to a temporary file and open it locally.
    OpenLocally,
    /// Navigate to the given plugin-internal or local path.
    Navigate(String),
}

/// A loaded filesystem plugin (the `fs-plugin` world of
/// `lumafiles:plugin@0.2.0`, P4 slice).
///
/// Holds the wasm store and component instance. Synchronous, not re-entrant,
/// `Send`; after a guest trap later calls fail with [`HostError::Wasm`] and the
/// value should be dropped and reopened.
///
/// Every guest entry point (`lifecycle::init`, `shutdown`, `root-name`,
/// `capabilities`, `list`/`listing.next`, the transfers through WASI streams,
/// mutations, `execute`, `disconnect`, `preview` and `icon`) runs under the
/// epoch watchdog configured by [`HostOptions::call_timeout`] (10 s by
/// default). `list` arms one budget for the whole operation, so its
/// `listing.next` batches share the same deadline as `list` itself.
/// `shutdown` uses a short 250 ms limit when the watchdog is enabled
/// (`call_timeout: Some`). A call that exceeds its limit returns
/// [`HostError::Timeout`] and poisons the value: [`WasmFsPlugin::is_poisoned`]
/// becomes `true` and every later call fails fast with [`HostError::Timeout`]
/// until the value is dropped and reopened.
///
/// Downloads and uploads report byte progress through
/// [`WasmFsPlugin::get_file_with_progress`] /
/// [`WasmFsPlugin::put_file_with_progress`]: the reporter runs inside the
/// guest's `progress.report` import, may block to pause it, and cancels the
/// transfer by returning `false` (a guest `aborted` becomes
/// [`HostError::Cancelled`], which leaves this value usable). While the
/// reporter runs, the watchdog ticker is held: time spent paused inside a
/// reporter does not count against the watchdog's per-call budget.
///
/// Network access follows the manifest's `[permissions] sockets` allowlist
/// for the whole lifetime of this value: no rules denies TCP/UDP/DNS, rules
/// permit only outbound TCP connects to the listed resolved address/port
/// pairs (host names are resolved once in [`WasmFsPlugin::open`]) and enable
/// WASI hostname lookup. Binds, listeners, accepts and UDP are always denied.
/// See [`crate::SocketRule`] for the rule syntax and matching semantics.
pub struct WasmFsPlugin {
    store: Store<HostState>,
    world: bindings_fs::FsPlugin,
    watchdog: Watchdog,
    plugin_id: String,
    root_override: Option<String>,
    shut_down: bool,
}

impl WasmFsPlugin {
    /// Compile `wasm_path`, link the host imports, instantiate the component
    /// and call `lifecycle::init`.
    ///
    /// # Errors
    ///
    /// [`HostError::Io`] if the plugin's data/cache directories cannot be
    /// created, [`HostError::Wasm`] on a load/link/trap error, and
    /// [`HostError::Plugin`] when the guest's `init` returns an error.
    /// [`HostError::Manifest`] when a `[permissions] sockets` host name cannot
    /// be resolved (socket rules cannot be enforced for this instance).
    /// [`HostError::Timeout`] when the guest exceeds `call_timeout` while
    /// instantiating or during `lifecycle::init`; the watchdog is stopped and
    /// no plugin value is returned.
    pub fn open(
        manifest: PluginManifest,
        wasm_path: &Path,
        options: HostOptions,
    ) -> Result<Self, HostError> {
        let plugin_id = if options.plugin_id.is_empty() {
            manifest.id.clone()
        } else {
            options.plugin_id.clone()
        };
        std::fs::create_dir_all(&options.data_dir)?;
        std::fs::create_dir_all(&options.cache_dir)?;

        let watchdog = Watchdog::new(options.call_timeout)?;
        let engine = watchdog.engine();
        let component = Component::from_file(engine, wasm_path).map_err(|error| {
            HostError::wasm(format!(
                "failed to load component {}: {error}",
                wasm_path.display()
            ))
        })?;
        let mut linker: Linker<HostState> = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|error| HostError::wasm(format!("failed to link WASI imports: {error}")))?;
        // Only the lumafiles interfaces: `wasi:io/streams` is already linked by
        // `add_to_linker_sync`, and `FsPlugin::add_to_linker` would register it
        // again against `HostState` instead of the WASI view.
        bindings_fs::lumafiles::plugin::host::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| {
            HostError::wasm(format!("failed to link lumafiles host imports: {error}"))
        })?;
        bindings_fs::lumafiles::plugin::types::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| {
            HostError::wasm(format!("failed to link lumafiles types imports: {error}"))
        })?;

        let mut wasi = WasiCtxBuilder::new();
        wasi.allow_blocking_current_thread(true);
        // Build the socket allowlist before instantiating anything: host-name
        // rules are resolved once here, and an unresolvable rule fails fast
        // when opening instead of silently denying every connection.
        let allowlist =
            SocketAllowlist::resolve(&manifest.permissions.sockets).map_err(|error| {
                HostError::manifest(format!("invalid `permissions.sockets`: {error}"))
            })?;
        let sockets_enabled = !allowlist.is_empty();
        // wasmtime-wasi's address check sees the resolved `SocketAddr`; only
        // outbound TCP connects to an allowed address/port pass (plus the
        // implicit unspecified-address ephemeral bind of an unbound socket).
        wasi.socket_addr_check(move |addr, use_| {
            let allowed = allowlist.allows(addr, use_);
            Box::pin(async move { allowed })
        });
        // No rules: TCP socket creation, UDP and name lookup all fail with
        // permission denied. With rules: TCP and (needed for host-name rules)
        // WASI name lookup are enabled; UDP stays off; the address check above
        // still filters every TCP connect. Only `TcpConnect` and the implicit
        // bind are permitted by `SocketAllowlist::allows`.
        wasi.allow_tcp(sockets_enabled);
        wasi.allow_udp(false);
        wasi.allow_ip_name_lookup(sockets_enabled);
        wasi.preopened_dir(&options.data_dir, "/data", FsPerms::ReadWrite)
            .map_err(|error| {
                HostError::wasm(format!(
                    "failed to preopen data dir {} as /data: {error}",
                    options.data_dir.display()
                ))
            })?;
        wasi.preopened_dir(&options.cache_dir, "/cache", FsPerms::ReadWrite)
            .map_err(|error| {
                HostError::wasm(format!(
                    "failed to preopen cache dir {} as /cache: {error}",
                    options.cache_dir.display()
                ))
            })?;
        let wasi = wasi.build();
        let mut state = HostState::new(
            wasi,
            ResourceTable::new(),
            plugin_id.clone(),
            options.data_dir.clone(),
            options.language.clone(),
            options.dark_mode,
        );
        // Let a blocking progress reporter hold the epoch ticker while it waits
        // out a user Pause: paused time is not guest execution time.
        state.attach_host_hold(watchdog.host_hold());
        let mut store = Store::new(engine, state);
        watchdog.idle(&mut store);
        let world = guard_call(
            &watchdog,
            &mut store,
            &format!("instantiate plugin `{}`", manifest.id),
            |store| bindings_fs::FsPlugin::instantiate(store, &component, &linker),
        )?;
        let config = guest_lifecycle::PluginConfig {
            api_version: API_VERSION.to_owned(),
            language: options.language.clone(),
            settings: None,
        };
        let init = guard_call(
            &watchdog,
            &mut store,
            &format!("plugin `{}` lifecycle::init", manifest.id),
            |store| world.lumafiles_plugin_lifecycle().call_init(store, &config),
        )?;
        if let Err(message) = init {
            return Err(HostError::plugin(format!(
                "plugin `{}` failed to initialize: {message}",
                manifest.id
            )));
        }
        Ok(Self {
            store,
            world,
            watchdog,
            plugin_id,
            root_override: manifest.fs.root_name.clone(),
            shut_down: false,
        })
    }

    /// The plugin id used in log records.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// The root display name: `[fs] root_name` from the manifest when set,
    /// otherwise the guest's `root-name`.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn root_name(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        if let Some(name) = &self.root_override {
            return Ok(name.clone());
        }
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::root-name",
            |store| world.call_root_name(store),
        )
    }

    /// The operations the guest declares it supports.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn capabilities(&mut self) -> Result<WasmFsCapabilities, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let caps = guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::capabilities",
            |store| world.call_capabilities(store),
        )?;
        Ok(convert_capabilities(caps))
    }

    /// List every entry of `path` (a plugin-internal path: `\` is the root),
    /// asking the guest's `listing.next` in batches of `max` until it returns
    /// an empty list. Entry names are checked: a name containing `/` or `\`
    /// or equal to `.`/`..` is rejected as a plugin error.
    ///
    /// # Errors
    ///
    /// [`HostError::Io`] when the path is not valid UTF-8, [`HostError::Wasm`]
    /// on a trap, [`HostError::Plugin`] for a guest `plugin-error`, a bad
    /// entry name, or after shutdown.
    /// [`HostError::Timeout`] when `list` plus all `listing.next` batches
    /// together exceed the watchdog limit; the value is then poisoned.
    pub fn list(&mut self, path: &str, max: u32) -> Result<Vec<WasmFsEntry>, HostError> {
        self.ensure_running()?;
        let max = max.max(1);
        let world = self.world.lumafiles_plugin_fs_provider();
        let plugin_id = &self.plugin_id;
        // One guard covers `list` and every `listing.next` batch, so the
        // timeout bounds the whole listing operation rather than each call.
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::list",
            |store| {
                let listing = match world.call_list(&mut *store, path)? {
                    Ok(listing) => listing,
                    Err(error) => return Ok(Err(plugin_error_to_host(error))),
                };
                let mut entries = Vec::new();
                let result = 'batches: loop {
                    let batch = match world.listing().call_next(&mut *store, listing, max) {
                        Ok(Ok(batch)) => batch,
                        Ok(Err(error)) => break 'batches Err(plugin_error_to_host(error)),
                        // Propagate traps/timeouts so `guard_call` can
                        // classify them (and poison the instance on timeout).
                        Err(error) => return Err(error),
                    };
                    if batch.is_empty() {
                        break 'batches Ok(());
                    }
                    for entry in batch {
                        let entry = convert_entry(entry);
                        if entry.name.is_empty()
                            || entry.name == "."
                            || entry.name == ".."
                            || entry.name.contains('/')
                            || entry.name.contains('\\')
                        {
                            break 'batches Err(HostError::plugin(format!(
                                "plugin `{plugin_id}` returned an invalid entry name {:?}",
                                entry.name
                            )));
                        }
                        entries.push(entry);
                    }
                };
                let _ = listing.resource_drop(&mut *store);
                Ok(result.map(|()| entries))
            },
        )?
    }

    /// Download `remote` from the guest into memory, collecting the bytes the
    /// guest writes to the host-provided sink. `offset > 0` asks the guest to
    /// resume at that byte offset.
    ///
    /// This is [`Self::get_file_with_progress`] with a reporter that always
    /// returns `true`: the guest still reports progress and may return
    /// `aborted`, which is surfaced as [`HostError::Cancelled`]. At most
    /// [`MAX_TRANSFER_BYTES`] are accepted (counting from the start of the
    /// file, so `offset + returned.len()` is the file size).
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error`, the
    /// transfer exceeds [`MAX_TRANSFER_BYTES`], or the plugin is shut down;
    /// [`HostError::Wasm`] on a trap; [`HostError::Cancelled`] when the guest
    /// answers `aborted`.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit; the
    /// value is then poisoned.
    pub fn get_file(&mut self, remote: &str, offset: u64) -> Result<Vec<u8>, HostError> {
        self.get_file_with_progress(remote, offset, |_, _| true)
    }

    /// Like [`Self::get_file`], and additionally mirrors the guest's
    /// `progress.report` calls into `on_progress` so the caller can show byte
    /// progress and stop the transfer from inside a guest call.
    ///
    /// `on_progress(done, total)` receives the cumulative number of file bytes
    /// written so far (for a resumed download it starts at `offset`) and the
    /// expected size of the whole file when the guest knows it. Returning
    /// `false` asks the guest to stop: a conforming guest answers
    /// `plugin-error::aborted` at its next chunk, which this method maps to
    /// [`HostError::Cancelled`] (and no partial bytes are returned). A guest
    /// that ignores `false` and reports success is also reported as cancelled.
    ///
    /// The reporter may block (for example to wait out a pause); it runs
    /// synchronously on the thread driving the guest, and the watchdog ticker
    /// is held for as long as the reporter runs, so paused time does not count
    /// against `HostOptions::call_timeout`. The host only forwards the guest's
    /// own reports: a guest that never calls `report` produces no progress at
    /// all. Cancellation latency is the guest's reporting interval.
    ///
    /// A cancelled download leaves the plugin healthy: the store is not
    /// poisoned and later calls on the same value succeed.
    ///
    /// # Errors
    ///
    /// [`HostError::Cancelled`] when `on_progress` returned `false` or the
    /// guest answered `aborted`; [`HostError::Plugin`] for any other guest
    /// `plugin-error`, a transfer beyond [`MAX_TRANSFER_BYTES`], or after
    /// shutdown; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit; the
    /// value is then poisoned.
    pub fn get_file_with_progress<F>(
        &mut self,
        remote: &str,
        offset: u64,
        on_progress: F,
    ) -> Result<Vec<u8>, HostError>
    where
        F: FnMut(u64, Option<u64>) -> bool + Send + 'static,
    {
        self.ensure_running()?;
        if offset > MAX_TRANSFER_BYTES {
            return Err(HostError::plugin(format!(
                "resume offset {offset} exceeds the {MAX_TRANSFER_BYTES}-byte transfer limit"
            )));
        }
        // The sink holds only the bytes after `offset`; the total file size is
        // bounded by MAX_TRANSFER_BYTES.
        let capacity = usize::try_from(MAX_TRANSFER_BYTES - offset)
            .unwrap_or(usize::MAX)
            .max(1);
        let sink = MemoryOutputPipe::new(capacity);
        let stream: DynOutputStream = Box::new(sink.clone());
        let (reporter, cancelled) = tracked_reporter(on_progress);
        let (sink_res, progress_res) =
            self.push_transfer_resources(stream, Progress::new(reporter))?;
        let sink_rep = sink_res.rep();
        let progress_rep = progress_res.rep();
        let outcome = {
            let world = self.world.lumafiles_plugin_fs_provider();
            guard_call(
                &self.watchdog,
                &mut self.store,
                "fs-provider::get-file",
                |store| world.call_get_file(store, remote, sink_res, offset, progress_res),
            )
        };
        self.release::<DynOutputStream>(sink_rep);
        self.release::<Progress>(progress_rep);
        match outcome? {
            Ok(()) if cancelled.load(Ordering::Relaxed) => Err(HostError::Cancelled),
            Ok(()) => Ok(sink.contents().to_vec()),
            Err(error) => Err(transfer_error_to_host(error)),
        }
    }

    /// Upload `data` to `remote` through a host-provided source stream the
    /// guest reads to EOF. `overwrite` allows replacing an existing file and
    /// `offset > 0` asks the guest to resume at that byte offset. The guest is
    /// told the expected total file size (`offset + data.len()`), and receives
    /// a progress reporter that always answers `true`.
    ///
    /// This is [`Self::put_file_with_progress`] with a reporter that always
    /// returns `true`; a guest `aborted` is surfaced as [`HostError::Cancelled`].
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error`, the
    /// resulting file would exceed [`MAX_TRANSFER_BYTES`], or the plugin is
    /// shut down; [`HostError::Wasm`] on a trap; [`HostError::Cancelled`] when
    /// the guest answers `aborted`.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit; the
    /// value is then poisoned.
    pub fn put_file(
        &mut self,
        remote: &str,
        data: &[u8],
        overwrite: bool,
        offset: u64,
    ) -> Result<(), HostError> {
        self.put_file_with_progress(remote, data, overwrite, offset, |_, _| true)
    }

    /// Like [`Self::put_file`], and additionally mirrors the guest's
    /// `progress.report` calls into `on_progress` so the caller can show byte
    /// progress and stop the transfer from inside a guest call.
    ///
    /// `on_progress(done, total)` receives the cumulative byte count of the
    /// resulting file (the guest starts at `offset`; the host passes `size =
    /// offset + data.len()` as the expected total). Returning `false` asks the
    /// guest to stop; a conforming guest answers `plugin-error::aborted`
    /// without committing the bytes it read, which this method maps to
    /// [`HostError::Cancelled`]. A guest that ignores `false` and reports
    /// success is also reported as cancelled.
    ///
    /// Whether an aborted upload leaves the destination unchanged is up to the
    /// guest: the host cannot roll back bytes a guest already committed (for
    /// example a real remote server). SampleFS buffers the whole upload and
    /// commits only after the final chunk, so a cancelled upload there leaves
    /// an existing file intact and creates no new entry.
    ///
    /// A cancelled upload leaves the plugin healthy: the store is not
    /// poisoned and later calls on the same value succeed.
    ///
    /// # Errors
    ///
    /// [`HostError::Cancelled`] when `on_progress` returned `false` or the
    /// guest answered `aborted`; [`HostError::Plugin`] for any other guest
    /// `plugin-error`, an upload beyond [`MAX_TRANSFER_BYTES`], or after
    /// shutdown; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit; the
    /// value is then poisoned.
    pub fn put_file_with_progress<F>(
        &mut self,
        remote: &str,
        data: &[u8],
        overwrite: bool,
        offset: u64,
        on_progress: F,
    ) -> Result<(), HostError>
    where
        F: FnMut(u64, Option<u64>) -> bool + Send + 'static,
    {
        self.ensure_running()?;
        let total = offset
            .checked_add(data.len() as u64)
            .filter(|total| *total <= MAX_TRANSFER_BYTES)
            .ok_or_else(|| {
                HostError::plugin(format!(
                    "upload to {remote:?} exceeds the {MAX_TRANSFER_BYTES}-byte transfer limit"
                ))
            })?;
        let source: DynInputStream = Box::new(MemoryInputPipe::new(data.to_vec()));
        let (reporter, cancelled) = tracked_reporter(on_progress);
        let (source_res, progress_res) =
            self.push_transfer_resources(source, Progress::new(reporter))?;
        let source_rep = source_res.rep();
        let progress_rep = progress_res.rep();
        let outcome = {
            let world = self.world.lumafiles_plugin_fs_provider();
            guard_call(
                &self.watchdog,
                &mut self.store,
                "fs-provider::put-file",
                |store| {
                    world.call_put_file(
                        store,
                        remote,
                        source_res,
                        Some(total),
                        overwrite,
                        offset,
                        progress_res,
                    )
                },
            )
        };
        self.release::<DynInputStream>(source_rep);
        self.release::<Progress>(progress_rep);
        match outcome? {
            Ok(()) if cancelled.load(Ordering::Relaxed) => Err(HostError::Cancelled),
            Ok(()) => Ok(()),
            Err(error) => Err(transfer_error_to_host(error)),
        }
    }

    /// Copy (or, when `move_file` is true, move) `from` to `to` inside the
    /// guest. `overwrite` allows replacing an existing destination.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn transfer_within(
        &mut self,
        from: &str,
        to: &str,
        move_file: bool,
        overwrite: bool,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::transfer-within",
            |store| world.call_transfer_within(store, from, to, move_file, overwrite),
        )?
        .map_err(plugin_error_to_host)
    }

    /// Delete the file at `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn delete(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::delete",
            |store| world.call_delete(store, path),
        )?
        .map_err(plugin_error_to_host)
    }

    /// Create the directory `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn make_dir(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::make-dir",
            |store| world.call_make_dir(store, path),
        )?
        .map_err(plugin_error_to_host)
    }

    /// Remove the empty directory `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn remove_dir(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::remove-dir",
            |store| world.call_remove_dir(store, path),
        )?
        .map_err(plugin_error_to_host)
    }

    /// Replace the attributes of `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn set_attrs(&mut self, path: &str, attrs: WasmFsAttrs) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let attrs = convert_attrs_to_guest(attrs);
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::set-attrs",
            |store| world.call_set_attrs(store, path, attrs),
        )?
        .map_err(plugin_error_to_host)
    }

    /// Replace the timestamps of `path` inside the guest; `None` leaves that
    /// timestamp unchanged.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn set_times(
        &mut self,
        path: &str,
        modified: Option<WasmTimestamp>,
        created: Option<WasmTimestamp>,
        accessed: Option<WasmTimestamp>,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::set-times",
            |store| {
                world.call_set_times(
                    store,
                    path,
                    modified.map(convert_timestamp_to_guest),
                    created.map(convert_timestamp_to_guest),
                    accessed.map(convert_timestamp_to_guest),
                )
            },
        )?
        .map_err(plugin_error_to_host)
    }

    /// Run `verb` on a plugin-internal path.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] for a guest
    /// `plugin-error` or after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn execute(&mut self, path: &str, verb: WasmFsVerb) -> Result<WasmExecResult, HostError> {
        self.ensure_running()?;
        let verb = match verb {
            WasmFsVerb::Open => Verb::Open,
            WasmFsVerb::Properties => Verb::Properties,
            WasmFsVerb::Chmod(mode) => Verb::Chmod(mode),
            WasmFsVerb::Command(command) => Verb::Command(command),
        };
        let world = self.world.lumafiles_plugin_fs_provider();
        let result = guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::execute",
            |store| world.call_execute(store, path, &verb),
        )?
        .map_err(plugin_error_to_host)?;
        Ok(match result {
            ExecResult::Done => WasmExecResult::Done,
            ExecResult::OpenLocally => WasmExecResult::OpenLocally,
            ExecResult::Navigate(path) => WasmExecResult::Navigate(path),
        })
    }

    /// Tell the plugin a root was disconnected (`root` as passed to
    /// `root-name`/`disconnect`).
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn disconnect(&mut self, root: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::disconnect",
            |store| world.call_disconnect(store, root),
        )
    }

    /// Ask the plugin for a preview image of a file, at most `width`×`height`.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn preview(
        &mut self,
        path: &str,
        width: u32,
        height: u32,
    ) -> Result<Option<WasmImage>, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let image = guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::preview",
            |store| world.call_preview(store, path, width, height),
        )?;
        Ok(image.map(convert_image))
    }

    /// Ask the plugin for an icon image of an entry (`size`×`size`).
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn icon(&mut self, path: &str, size: u32) -> Result<Option<WasmImage>, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let image = guard_call(
            &self.watchdog,
            &mut self.store,
            "fs-provider::icon",
            |store| world.call_icon(store, path, size),
        )?;
        Ok(image.map(convert_image))
    }

    /// Call `lifecycle::shutdown` once. Idempotent; also called by `Drop`.
    ///
    /// The guest call is bounded by a short 250 ms watchdog limit when the
    /// watchdog is enabled; a trap or timeout is logged and swallowed and the
    /// ticker thread is stopped. After an earlier timeout the guest is not
    /// called at all (the instance cannot be re-entered).
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if self.is_poisoned() {
            tracing::debug!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "skipping lifecycle::shutdown for a plugin stopped by the watchdog"
            );
            self.watchdog.stop();
            return;
        }
        let world = self.world.lumafiles_plugin_lifecycle();
        if let Err(error) = guard_call_with_limit(
            &self.watchdog,
            &mut self.store,
            "lifecycle::shutdown",
            SHUTDOWN_TIMEOUT,
            |store| world.call_shutdown(store),
        ) {
            tracing::warn!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "lifecycle::shutdown failed: {error}"
            );
        }
        self.watchdog.stop();
    }

    /// Whether [`WasmFsPlugin::shutdown`] has run.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    /// Whether a guest call was interrupted by the watchdog.
    ///
    /// The wasmtime component instance cannot be re-entered after an
    /// interruption, so a poisoned filesystem plugin fails every later guest
    /// call fast with [`HostError::Timeout`]; drop it and open a fresh
    /// instance to recover.
    pub fn is_poisoned(&self) -> bool {
        self.store.data().is_poisoned()
    }

    fn ensure_running(&self) -> Result<(), HostError> {
        if self.shut_down {
            Err(HostError::plugin(format!(
                "plugin `{}` has been shut down",
                self.plugin_id
            )))
        } else if self.is_poisoned() {
            Err(HostError::timeout(format!(
                "an earlier call was interrupted by the watchdog; drop and reopen plugin `{}`",
                self.plugin_id
            )))
        } else {
            Ok(())
        }
    }

    /// Put a transfer stream and its `Progress` reporter into the store's
    /// resource table. On failure neither resource is left behind.
    fn push_transfer_resources<T: 'static + Send>(
        &mut self,
        stream: T,
        progress: Progress,
    ) -> Result<(Resource<T>, Resource<Progress>), HostError> {
        let table = &mut self.store.data_mut().table;
        let stream_res = table
            .push(stream)
            .map_err(|error| HostError::wasm(format!("resource table is full: {error}")))?;
        match table.push(progress) {
            Ok(progress_res) => Ok((stream_res, progress_res)),
            Err(error) => {
                let _ = table.delete(stream_res);
                Err(HostError::wasm(format!("resource table is full: {error}")))
            }
        }
    }

    /// Drop a host resource the guest may already have dropped (a guest that
    /// follows the WIT contract drops the owned stream itself), ignoring the
    /// "already gone" error.
    fn release<T: 'static>(&mut self, rep: u32) {
        let _ = self
            .store
            .data_mut()
            .table
            .delete(Resource::<T>::new_own(rep));
    }
}

impl Drop for WasmFsPlugin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn plugin_error_to_host(error: impl std::fmt::Debug) -> HostError {
    HostError::plugin(format!("{error:?}"))
}

/// Map a guest error from `get-file` / `put-file`. A guest that honours the
/// reporter's `false` answers `aborted`; that is the user's cancellation, not
/// a generic plugin fault. Every other guest error keeps the usual mapping.
fn transfer_error_to_host(
    error: crate::bindings_fs::lumafiles::plugin::types::PluginError,
) -> HostError {
    use crate::bindings_fs::lumafiles::plugin::types::PluginError as E;
    match error {
        E::Aborted => HostError::Cancelled,
        other => plugin_error_to_host(other),
    }
}

/// Wrap a caller's progress callback so the host can also tell whether it ever
/// declined to continue (`false`), even if a guest ignores that answer and
/// reports success anyway. The flag is set before the callback returns.
fn tracked_reporter<F>(
    mut on_progress: F,
) -> (
    impl FnMut(u64, Option<u64>) -> bool + Send + 'static,
    Arc<AtomicBool>,
)
where
    F: FnMut(u64, Option<u64>) -> bool + Send + 'static,
{
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let reporter = move |done, total| {
        let keep_going = on_progress(done, total);
        if !keep_going {
            flag.store(true, Ordering::Relaxed);
        }
        keep_going
    };
    (reporter, cancelled)
}

fn convert_entry(entry: Entry) -> WasmFsEntry {
    WasmFsEntry {
        name: entry.name,
        attrs: convert_attrs(entry.attrs),
        size: entry.size,
        modified: entry.modified.map(convert_timestamp),
        created: entry.created.map(convert_timestamp),
        accessed: entry.accessed.map(convert_timestamp),
        unix_mode: entry.unix_mode,
        link_target: entry.link_target,
    }
}

fn convert_attrs(attrs: Attrs) -> WasmFsAttrs {
    WasmFsAttrs {
        directory: attrs.contains(Attrs::DIRECTORY),
        readonly: attrs.contains(Attrs::READONLY),
        hidden: attrs.contains(Attrs::HIDDEN),
        system: attrs.contains(Attrs::SYSTEM),
        archive: attrs.contains(Attrs::ARCHIVE),
        symlink: attrs.contains(Attrs::SYMLINK),
        executable: attrs.contains(Attrs::EXECUTABLE),
    }
}

fn convert_attrs_to_guest(attrs: WasmFsAttrs) -> Attrs {
    let mut out = Attrs::empty();
    if attrs.directory {
        out |= Attrs::DIRECTORY;
    }
    if attrs.readonly {
        out |= Attrs::READONLY;
    }
    if attrs.hidden {
        out |= Attrs::HIDDEN;
    }
    if attrs.system {
        out |= Attrs::SYSTEM;
    }
    if attrs.archive {
        out |= Attrs::ARCHIVE;
    }
    if attrs.symlink {
        out |= Attrs::SYMLINK;
    }
    if attrs.executable {
        out |= Attrs::EXECUTABLE;
    }
    out
}

fn convert_timestamp_to_guest(timestamp: WasmTimestamp) -> Timestamp {
    Timestamp {
        seconds: timestamp.seconds,
        nanoseconds: timestamp.nanoseconds,
    }
}

fn convert_timestamp(
    timestamp: crate::bindings_fs::lumafiles::plugin::types::Timestamp,
) -> WasmTimestamp {
    WasmTimestamp {
        seconds: timestamp.seconds,
        nanoseconds: timestamp.nanoseconds,
    }
}

fn convert_capabilities(caps: FsCapabilities) -> WasmFsCapabilities {
    WasmFsCapabilities {
        get: caps.contains(FsCapabilities::GET),
        put: caps.contains(FsCapabilities::PUT),
        rename: caps.contains(FsCapabilities::RENAME),
        copy_within: caps.contains(FsCapabilities::COPY_WITHIN),
        delete: caps.contains(FsCapabilities::DELETE),
        make_dir: caps.contains(FsCapabilities::MAKE_DIR),
        remove_dir: caps.contains(FsCapabilities::REMOVE_DIR),
        set_attrs: caps.contains(FsCapabilities::SET_ATTRS),
        set_times: caps.contains(FsCapabilities::SET_TIMES),
        execute: caps.contains(FsCapabilities::EXECUTE),
        resume: caps.contains(FsCapabilities::RESUME),
        preview: caps.contains(FsCapabilities::PREVIEW),
        icons: caps.contains(FsCapabilities::ICONS),
    }
}

fn convert_image(image: Image) -> WasmImage {
    WasmImage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
    }
}
