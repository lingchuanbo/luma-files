//! The content-plugin runtime: loading a component, calling its exports and
//! translating between WIT values and the host-side types.

use std::path::{Path, PathBuf};

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::bindings;
use crate::bindings::exports::lumafiles::plugin::content as guest_content;
use crate::bindings::exports::lumafiles::plugin::lifecycle as guest_lifecycle;
use crate::blob::Blob;
use crate::error::HostError;
use crate::host::HostState;
use crate::manifest::{API_VERSION, PluginManifest};
use crate::types::{WasmFieldDef, WasmFieldFlags, WasmFieldKind, WasmFieldResult, WasmFieldValue};

/// Options the host passes when opening a content plugin.
///
/// `data_dir` and `cache_dir` are the plugin's own directories (the caller is
/// expected to place them below a per-plugin path). They are created if
/// missing and preopened into the guest as `/data` and `/cache`
/// respectively. The key-value store lives in `data_dir/kv/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOptions {
    /// Plugin id used in log records. When empty, the manifest id is used.
    pub plugin_id: String,
    /// Persistent per-plugin directory, preopened as `/data`.
    pub data_dir: PathBuf,
    /// Disposable per-plugin directory, preopened as `/cache`.
    pub cache_dir: PathBuf,
    /// UI language reported by `host::language` (e.g. `"en"`, `"zh"`).
    pub language: String,
    /// Whether the UI is in dark mode, reported by `host::dark-mode`.
    pub dark_mode: bool,
}

impl HostOptions {
    /// Convenience constructor with `plugin_id` taken from the manifest and
    /// `language` set to `"en"` and `dark_mode` to `false`.
    pub fn new(
        plugin_id: impl Into<String>,
        data_dir: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            data_dir: data_dir.into(),
            cache_dir: cache_dir.into(),
            language: "en".to_owned(),
            dark_mode: false,
        }
    }
}

/// A loaded content plugin (the `content-plugin` world of
/// `lumafiles:plugin@0.2.0`).
///
/// One `ContentPlugin` owns one wasm store and one component instance. All
/// calls are synchronous and must come from the thread that owns the value;
/// the type is `Send` so it can live on a background worker thread. Calls are
/// not re-entrant: the host serialises them through `&mut self`.
///
/// Calling [`ContentPlugin::shutdown`] (or dropping the value) calls the
/// guest's `lifecycle::shutdown` exactly once. Every other method returns
/// [`HostError::Plugin`] after shutdown.
///
/// A guest trap is reported as [`HostError::Wasm`]. wasmtime 52 does not
/// permit re-entering a component instance after it trapped, so every later
/// guest call on the same value also fails with [`HostError::Wasm`] (`cannot
/// enter component instance`); the caller should drop the value and open a
/// fresh instance for crash isolation.
pub struct ContentPlugin {
    store: Store<HostState>,
    world: bindings::ContentPlugin,
    plugin_id: String,
    /// `[content] detect` from the manifest; when set it overrides the
    /// guest's exported detect string.
    detect_override: Option<String>,
    shut_down: bool,
}

impl ContentPlugin {
    /// Compile `wasm_path`, link the host imports, instantiate the component
    /// and call `lifecycle::init`.
    ///
    /// The manifest is validated by [`PluginManifest::load`] before it gets
    /// here. `options.data_dir` and `options.cache_dir` are created if they do
    /// not exist and preopened as `/data` and `/cache`.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — a host data directory could not be created.
    /// * [`HostError::Wasm`] — the component is invalid, imports do not match,
    ///   instantiation fails, or the guest trapped during `init`.
    /// * [`HostError::Plugin`] — the guest's `init` returned an error string.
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
        bindings::ContentPlugin::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| {
            HostError::wasm(format!("failed to link lumafiles plugin imports: {error}"))
        })?;

        let mut wasi = WasiCtxBuilder::new();
        // Content plugins run on the host's worker thread and may use WASI
        // filesystem calls under /data and /cache; let them block that thread
        // instead of bouncing through an async executor.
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
        let world = bindings::ContentPlugin::instantiate(&mut store, &component, &linker).map_err(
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

        let detect_override = manifest.content.detect.clone();
        Ok(Self {
            store,
            world,
            plugin_id,
            detect_override,
            shut_down: false,
        })
    }

    /// The plugin id used in log records (`HostOptions::plugin_id`, or the
    /// manifest id when that was empty).
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// The effective detection string.
    ///
    /// If the manifest has a non-empty `[content] detect`, that override is
    /// returned without calling the guest. Otherwise the guest's exported
    /// `detect-string` is called.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown.
    pub fn detect_string(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        if let Some(override_string) = &self.detect_override {
            return Ok(override_string.clone());
        }
        self.guest_detect_string()
    }

    /// The guest's exported `detect-string`, ignoring the manifest override.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown.
    pub fn guest_detect_string(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        self.world
            .lumafiles_plugin_content()
            .call_detect_string(&mut self.store)
            .map_err(|error| HostError::wasm(format!("content::detect-string trapped: {error}")))
    }

    /// The fields declared by the plugin, in index order.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown.
    pub fn fields(&mut self) -> Result<Vec<WasmFieldDef>, HostError> {
        self.ensure_running()?;
        let fields = self
            .world
            .lumafiles_plugin_content()
            .call_fields(&mut self.store)
            .map_err(|error| HostError::wasm(format!("content::fields trapped: {error}")))?;
        Ok(fields.into_iter().map(convert_field_def).collect())
    }

    /// Ask for `field`'s value for the file at `file`, which becomes a
    /// read-only `blob` resource for the duration of the call.
    ///
    /// `unit` indexes the field's `units` list; `allow_slow` is `false` on the
    /// first, fast pass and `true` when the host is prepared to wait for a
    /// field flagged `slow`.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not stat the file.
    /// * [`HostError::Plugin`] — the guest returned a `plugin-error`, or the
    ///   plugin has been shut down.
    /// * [`HostError::Wasm`] — the guest trapped.
    pub fn get(
        &mut self,
        file: &Path,
        field: u32,
        unit: u32,
        allow_slow: bool,
    ) -> Result<WasmFieldResult, HostError> {
        self.ensure_running()?;
        let blob = Blob::open(file)?;
        let handle = self.push_blob(blob)?;
        let rep = handle.rep();
        let outcome = self.world.lumafiles_plugin_content().call_get(
            &mut self.store,
            handle,
            field,
            unit,
            allow_slow,
        );
        self.delete_blob(rep);
        let result =
            outcome.map_err(|error| HostError::wasm(format!("content::get trapped: {error}")))?;
        match result {
            Ok(value) => Ok(convert_get_result(value)),
            Err(error) => Err(plugin_error_to_host(error)),
        }
    }

    /// Read the next chunk of a `fulltext` field starting at `offset`.
    ///
    /// `Ok(None)` means there is no more text.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not stat the file.
    /// * [`HostError::Plugin`] — the guest returned a `plugin-error`, or the
    ///   plugin has been shut down.
    /// * [`HostError::Wasm`] — the guest trapped.
    pub fn fulltext(
        &mut self,
        file: &Path,
        field: u32,
        offset: u64,
    ) -> Result<Option<String>, HostError> {
        self.ensure_running()?;
        let blob = Blob::open(file)?;
        let handle = self.push_blob(blob)?;
        let rep = handle.rep();
        let outcome = self.world.lumafiles_plugin_content().call_fulltext(
            &mut self.store,
            handle,
            field,
            offset,
        );
        self.delete_blob(rep);
        let result = outcome
            .map_err(|error| HostError::wasm(format!("content::fulltext trapped: {error}")))?;
        result.map_err(plugin_error_to_host)
    }

    /// Change the value of an editable field.
    ///
    /// Editing fields is not supported by this host slice yet: the call
    /// always returns [`HostError::Unsupported`] and never invokes the guest
    /// (there is no writable-blob implementation).
    ///
    /// # Errors
    ///
    /// Always [`HostError::Unsupported`].
    pub fn set(
        &mut self,
        _file: &Path,
        _field: u32,
        _unit: u32,
        _value: WasmFieldValue,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        Err(HostError::Unsupported(
            "editing content fields (content::set) is not implemented yet".to_owned(),
        ))
    }

    /// Tell the plugin that the user entered `dir` or refreshed, so it may
    /// drop per-directory caches. The path is passed as a string exactly as
    /// the host prints it.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown.
    pub fn dir_changed(&mut self, dir: &Path) -> Result<(), HostError> {
        self.ensure_running()?;
        let dir = dir.to_string_lossy();
        self.world
            .lumafiles_plugin_content()
            .call_dir_changed(&mut self.store, &dir)
            .map_err(|error| HostError::wasm(format!("content::dir-changed trapped: {error}")))
    }

    /// Call the guest's `lifecycle::shutdown`. Idempotent; also invoked by
    /// `Drop`. A trap during shutdown is logged and swallowed (the plugin is
    /// being unloaded anyway).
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

    /// Whether [`ContentPlugin::shutdown`] has run.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    /// Fail with a plugin error once shutdown has started.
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

    /// Create a host-owned blob resource in the store's resource table.
    fn push_blob(&mut self, blob: Blob) -> Result<wasmtime::component::Resource<Blob>, HostError> {
        self.store
            .data_mut()
            .table
            .push(blob)
            .map_err(|error| HostError::wasm(format!("blob resource table is full: {error}")))
    }

    /// Release a blob resource after the guest call returned (or trapped).
    fn delete_blob(&mut self, rep: u32) {
        let _ = self
            .store
            .data_mut()
            .table
            .delete(wasmtime::component::Resource::<Blob>::new_own(rep));
    }
}

impl Drop for ContentPlugin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Translate a guest `plugin-error` into [`HostError::Plugin`].
fn plugin_error_to_host(error: impl std::fmt::Debug) -> HostError {
    HostError::plugin(format!("{error:?}"))
}

/// Convert the generated field definition into the public host type.
fn convert_field_def(def: guest_content::FieldDef) -> WasmFieldDef {
    let flags = def.flags;
    WasmFieldDef {
        name: def.name,
        kind: convert_field_kind(def.kind),
        units: def.units,
        choices: def.choices,
        flags: WasmFieldFlags {
            editable: flags.contains(guest_content::FieldFlags::EDITABLE),
            slow: flags.contains(guest_content::FieldFlags::SLOW),
            on_demand: flags.contains(guest_content::FieldFlags::ON_DEMAND),
        },
        sort_descending: def.sort_descending,
    }
}

/// Convert the generated field kind enum.
fn convert_field_kind(kind: guest_content::FieldKind) -> WasmFieldKind {
    match kind {
        guest_content::FieldKind::Int32 => WasmFieldKind::Int32,
        guest_content::FieldKind::Int64 => WasmFieldKind::Int64,
        guest_content::FieldKind::Float => WasmFieldKind::Float,
        guest_content::FieldKind::Date => WasmFieldKind::Date,
        guest_content::FieldKind::Time => WasmFieldKind::Time,
        guest_content::FieldKind::Datetime => WasmFieldKind::DateTime,
        guest_content::FieldKind::Boolean => WasmFieldKind::Boolean,
        guest_content::FieldKind::Choice => WasmFieldKind::Choice,
        guest_content::FieldKind::Text => WasmFieldKind::Text,
        guest_content::FieldKind::Fulltext => WasmFieldKind::FullText,
    }
}

/// Convert the generated `get-result` variant.
fn convert_get_result(result: guest_content::GetResult) -> WasmFieldResult {
    match result {
        guest_content::GetResult::Value(value) => {
            WasmFieldResult::Value(convert_field_value(value))
        }
        guest_content::GetResult::Empty => WasmFieldResult::Empty,
        guest_content::GetResult::Slow => WasmFieldResult::Slow,
        guest_content::GetResult::OnDemand => WasmFieldResult::OnDemand,
        guest_content::GetResult::Unsupported => WasmFieldResult::Unsupported,
    }
}

/// Convert the generated `field-value` variant.
fn convert_field_value(value: guest_content::FieldValue) -> WasmFieldValue {
    match value {
        guest_content::FieldValue::Int(number) => WasmFieldValue::Int(number),
        guest_content::FieldValue::Float(number) => WasmFieldValue::Float(number),
        guest_content::FieldValue::Boolean(flag) => WasmFieldValue::Boolean(flag),
        guest_content::FieldValue::Text(text) => WasmFieldValue::Text(text),
        guest_content::FieldValue::Date(date) => WasmFieldValue::Date {
            year: date.year,
            month: date.month,
            day: date.day,
        },
        guest_content::FieldValue::Time(time) => WasmFieldValue::Time {
            hour: time.hour,
            minute: time.minute,
            second: time.second,
        },
        guest_content::FieldValue::Datetime(timestamp) => WasmFieldValue::DateTime {
            seconds: timestamp.seconds,
            nanoseconds: timestamp.nanoseconds,
        },
        guest_content::FieldValue::Choice(index) => WasmFieldValue::Choice(index),
    }
}
