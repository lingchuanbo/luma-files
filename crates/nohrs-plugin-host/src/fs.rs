//! The filesystem-plugin runtime: loading an `fs-plugin` component, listing a
//! virtual tree, transferring files through WASI streams (`get-file` /
//! `put-file`), mutating entries, running verbs and reading previews/icons.
//!
//! Sockets/http are not linked; see the `fs-provider` WIT comments.

use std::path::Path;

use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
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
use crate::viewer::WasmImage;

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
pub struct WasmFsPlugin {
    store: Store<HostState>,
    world: bindings_fs::FsPlugin,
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

        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config)
            .map_err(|error| HostError::wasm(format!("failed to create wasm engine: {error}")))?;
        let component = Component::from_file(&engine, wasm_path).map_err(|error| {
            HostError::wasm(format!(
                "failed to load component {}: {error}",
                wasm_path.display()
            ))
        })?;
        let mut linker: Linker<HostState> = Linker::new(&engine);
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
        let state = HostState::new(
            wasi,
            ResourceTable::new(),
            plugin_id.clone(),
            options.data_dir.clone(),
            options.language.clone(),
            options.dark_mode,
        );
        let mut store = Store::new(&engine, state);
        let world = bindings_fs::FsPlugin::instantiate(&mut store, &component, &linker).map_err(
            |error| {
                HostError::wasm(format!(
                    "failed to instantiate plugin `{}`: {error}",
                    manifest.id
                ))
            },
        )?;
        let config = guest_lifecycle::PluginConfig {
            api_version: API_VERSION.to_owned(),
            language: options.language.clone(),
            settings: None,
        };
        let init = world
            .lumafiles_plugin_lifecycle()
            .call_init(&mut store, &config)
            .map_err(|error| {
                HostError::wasm(format!(
                    "plugin `{}` trapped during lifecycle::init: {error}",
                    manifest.id
                ))
            })?;
        if let Err(message) = init {
            return Err(HostError::plugin(format!(
                "plugin `{}` failed to initialize: {message}",
                manifest.id
            )));
        }
        Ok(Self {
            store,
            world,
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
    pub fn root_name(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        if let Some(name) = &self.root_override {
            return Ok(name.clone());
        }
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_root_name(&mut self.store)
            .map_err(|error| HostError::wasm(format!("fs-provider::root-name trapped: {error}")))
    }

    /// The operations the guest declares it supports.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    pub fn capabilities(&mut self) -> Result<WasmFsCapabilities, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let caps = world.call_capabilities(&mut self.store).map_err(|error| {
            HostError::wasm(format!("fs-provider::capabilities trapped: {error}"))
        })?;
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
    pub fn list(&mut self, path: &str, max: u32) -> Result<Vec<WasmFsEntry>, HostError> {
        self.ensure_running()?;
        let max = max.max(1);
        let world = self.world.lumafiles_plugin_fs_provider();
        let listing = world
            .call_list(&mut self.store, path)
            .map_err(|error| HostError::wasm(format!("fs-provider::list trapped: {error}")))?;
        let listing = listing.map_err(plugin_error_to_host)?;
        let mut entries = Vec::new();
        let outcome = (|| -> Result<(), HostError> {
            loop {
                let batch = world
                    .listing()
                    .call_next(&mut self.store, listing, max)
                    .map_err(|error| HostError::wasm(format!("listing::next trapped: {error}")))?
                    .map_err(plugin_error_to_host)?;
                if batch.is_empty() {
                    break;
                }
                for entry in batch {
                    let entry = convert_entry(entry);
                    if entry.name.is_empty()
                        || entry.name == "."
                        || entry.name == ".."
                        || entry.name.contains('/')
                        || entry.name.contains('\\')
                    {
                        return Err(HostError::plugin(format!(
                            "plugin `{}` returned an invalid entry name {:?}",
                            self.plugin_id, entry.name
                        )));
                    }
                    entries.push(entry);
                }
            }
            Ok(())
        })();
        let _ = listing.resource_drop(&mut self.store);
        outcome?;
        Ok(entries)
    }

    /// Download `remote` from the guest into memory, collecting the bytes the
    /// guest writes to the host-provided sink. `offset > 0` asks the guest to
    /// resume at that byte offset.
    ///
    /// The guest receives a progress reporter; the host reports every call as
    /// "not cancelled" for now. At most [`MAX_TRANSFER_BYTES`] are accepted
    /// (counting from the start of the file, so `offset + returned.len()` is
    /// the file size).
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error`, the
    /// transfer exceeds [`MAX_TRANSFER_BYTES`], or the plugin is shut down;
    /// [`HostError::Wasm`] on a trap.
    pub fn get_file(&mut self, remote: &str, offset: u64) -> Result<Vec<u8>, HostError> {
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
        let (sink_res, progress_res) = self.push_transfer_resources(stream)?;
        let sink_rep = sink_res.rep();
        let progress_rep = progress_res.rep();
        let world = self.world.lumafiles_plugin_fs_provider();
        let outcome = world.call_get_file(&mut self.store, remote, sink_res, offset, progress_res);
        self.release::<DynOutputStream>(sink_rep);
        self.release::<Progress>(progress_rep);
        outcome
            .map_err(|error| HostError::wasm(format!("fs-provider::get-file trapped: {error}")))?
            .map_err(plugin_error_to_host)?;
        Ok(sink.contents().to_vec())
    }

    /// Upload `data` to `remote` through a host-provided source stream the
    /// guest reads to EOF. `overwrite` allows replacing an existing file and
    /// `offset > 0` asks the guest to resume at that byte offset. The guest is
    /// told the expected total file size (`offset + data.len()`), and receives
    /// a progress reporter.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error`, the
    /// resulting file would exceed [`MAX_TRANSFER_BYTES`], or the plugin is
    /// shut down; [`HostError::Wasm`] on a trap.
    pub fn put_file(
        &mut self,
        remote: &str,
        data: &[u8],
        overwrite: bool,
        offset: u64,
    ) -> Result<(), HostError> {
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
        let (source_res, progress_res) = self.push_transfer_resources(source)?;
        let source_rep = source_res.rep();
        let progress_rep = progress_res.rep();
        let world = self.world.lumafiles_plugin_fs_provider();
        let outcome = world.call_put_file(
            &mut self.store,
            remote,
            source_res,
            Some(total),
            overwrite,
            offset,
            progress_res,
        );
        self.release::<DynInputStream>(source_rep);
        self.release::<Progress>(progress_rep);
        outcome
            .map_err(|error| HostError::wasm(format!("fs-provider::put-file trapped: {error}")))?
            .map_err(plugin_error_to_host)?;
        Ok(())
    }

    /// Copy (or, when `move_file` is true, move) `from` to `to` inside the
    /// guest. `overwrite` allows replacing an existing destination.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn transfer_within(
        &mut self,
        from: &str,
        to: &str,
        move_file: bool,
        overwrite: bool,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_transfer_within(&mut self.store, from, to, move_file, overwrite)
            .map_err(|error| {
                HostError::wasm(format!("fs-provider::transfer-within trapped: {error}"))
            })?
            .map_err(plugin_error_to_host)
    }

    /// Delete the file at `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn delete(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_delete(&mut self.store, path)
            .map_err(|error| HostError::wasm(format!("fs-provider::delete trapped: {error}")))?
            .map_err(plugin_error_to_host)
    }

    /// Create the directory `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn make_dir(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_make_dir(&mut self.store, path)
            .map_err(|error| HostError::wasm(format!("fs-provider::make-dir trapped: {error}")))?
            .map_err(plugin_error_to_host)
    }

    /// Remove the empty directory `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn remove_dir(&mut self, path: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_remove_dir(&mut self.store, path)
            .map_err(|error| HostError::wasm(format!("fs-provider::remove-dir trapped: {error}")))?
            .map_err(plugin_error_to_host)
    }

    /// Replace the attributes of `path` inside the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn set_attrs(&mut self, path: &str, attrs: WasmFsAttrs) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_set_attrs(&mut self.store, path, convert_attrs_to_guest(attrs))
            .map_err(|error| HostError::wasm(format!("fs-provider::set-attrs trapped: {error}")))?
            .map_err(plugin_error_to_host)
    }

    /// Replace the timestamps of `path` inside the guest; `None` leaves that
    /// timestamp unchanged.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when the guest reports a `plugin-error` or the
    /// plugin is shut down; [`HostError::Wasm`] on a trap.
    pub fn set_times(
        &mut self,
        path: &str,
        modified: Option<WasmTimestamp>,
        created: Option<WasmTimestamp>,
        accessed: Option<WasmTimestamp>,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_set_times(
                &mut self.store,
                path,
                modified.map(convert_timestamp_to_guest),
                created.map(convert_timestamp_to_guest),
                accessed.map(convert_timestamp_to_guest),
            )
            .map_err(|error| HostError::wasm(format!("fs-provider::set-times trapped: {error}")))?
            .map_err(plugin_error_to_host)
    }

    /// Run `verb` on a plugin-internal path.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] for a guest
    /// `plugin-error` or after shutdown.
    pub fn execute(&mut self, path: &str, verb: WasmFsVerb) -> Result<WasmExecResult, HostError> {
        self.ensure_running()?;
        let verb = match verb {
            WasmFsVerb::Open => Verb::Open,
            WasmFsVerb::Properties => Verb::Properties,
            WasmFsVerb::Chmod(mode) => Verb::Chmod(mode),
            WasmFsVerb::Command(command) => Verb::Command(command),
        };
        let world = self.world.lumafiles_plugin_fs_provider();
        let result = world
            .call_execute(&mut self.store, path, &verb)
            .map_err(|error| HostError::wasm(format!("fs-provider::execute trapped: {error}")))?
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
    pub fn disconnect(&mut self, root: &str) -> Result<(), HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        world
            .call_disconnect(&mut self.store, root)
            .map_err(|error| HostError::wasm(format!("fs-provider::disconnect trapped: {error}")))
    }

    /// Ask the plugin for a preview image of a file, at most `width`×`height`.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    pub fn preview(
        &mut self,
        path: &str,
        width: u32,
        height: u32,
    ) -> Result<Option<WasmImage>, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let image = world
            .call_preview(&mut self.store, path, width, height)
            .map_err(|error| HostError::wasm(format!("fs-provider::preview trapped: {error}")))?;
        Ok(image.map(convert_image))
    }

    /// Ask the plugin for an icon image of an entry (`size`×`size`).
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] on a trap; [`HostError::Plugin`] after shutdown.
    pub fn icon(&mut self, path: &str, size: u32) -> Result<Option<WasmImage>, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_fs_provider();
        let image = world
            .call_icon(&mut self.store, path, size)
            .map_err(|error| HostError::wasm(format!("fs-provider::icon trapped: {error}")))?;
        Ok(image.map(convert_image))
    }

    /// Call `lifecycle::shutdown` once. Idempotent; also called by `Drop`.
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if let Err(error) = self
            .world
            .lumafiles_plugin_lifecycle()
            .call_shutdown(&mut self.store)
        {
            tracing::warn!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "plugin trapped during lifecycle::shutdown: {error}"
            );
        }
    }

    /// Whether [`WasmFsPlugin::shutdown`] has run.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    fn ensure_running(&self) -> Result<(), HostError> {
        if self.shut_down {
            Err(HostError::plugin(format!(
                "plugin `{}` has been shut down",
                self.plugin_id
            )))
        } else {
            Ok(())
        }
    }

    /// Put a transfer stream and a fresh `Progress` reporter into the store's
    /// resource table. On failure neither resource is left behind.
    fn push_transfer_resources<T: 'static + Send>(
        &mut self,
        stream: T,
    ) -> Result<(Resource<T>, Resource<Progress>), HostError> {
        let table = &mut self.store.data_mut().table;
        let stream_res = table
            .push(stream)
            .map_err(|error| HostError::wasm(format!("resource table is full: {error}")))?;
        match table.push(Progress) {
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
