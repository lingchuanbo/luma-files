//! The filesystem-plugin runtime (P4 slice): loading an `fs-plugin`
//! component, listing a virtual tree, running verbs and reading previews/icons.
//!
//! File transfer and mutation (WASI streams, sockets/http) are not in this
//! slice; see the `fs-provider` WIT comments.

use std::path::Path;

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::bindings_fs;
use crate::bindings_fs::exports::lumafiles::plugin::fs_provider::{
    ExecResult, FsCapabilities, Verb,
};
use crate::bindings_fs::exports::lumafiles::plugin::lifecycle as guest_lifecycle;
use crate::bindings_fs::lumafiles::plugin::types::{Attrs, Entry, Image};
use crate::content::HostOptions;
use crate::error::HostError;
use crate::host::HostState;
use crate::manifest::{API_VERSION, PluginManifest};
use crate::viewer::WasmImage;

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
    /// `get-file` (not implemented by this host slice).
    pub get: bool,
    /// `put-file` (not implemented by this host slice).
    pub put: bool,
    /// `transfer-within` rename (not implemented by this host slice).
    pub rename: bool,
    /// `transfer-within` copy (not implemented by this host slice).
    pub copy_within: bool,
    /// `delete` (not implemented by this host slice).
    pub delete: bool,
    /// `make-dir` (not implemented by this host slice).
    pub make_dir: bool,
    /// `remove-dir` (not implemented by this host slice).
    pub remove_dir: bool,
    /// `set-attrs` (not implemented by this host slice).
    pub set_attrs: bool,
    /// `set-times` (not implemented by this host slice).
    pub set_times: bool,
    /// `execute`.
    pub execute: bool,
    /// Resume of transfers (not implemented by this host slice).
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
        bindings_fs::FsPlugin::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| {
            HostError::wasm(format!("failed to link lumafiles plugin imports: {error}"))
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
