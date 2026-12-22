//! Host state and implementations of the `host` and `types` imports.

use std::fmt::Write as _;
use std::path::PathBuf;

use wasmtime::component::{Resource, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::blob::{Blob, WritableBlob};
use crate::{bindings, bindings_fs, bindings_viewer};

/// Target of `host::log` trace events.
const LOG_TARGET: &str = "nohrs_plugin_host::guest";
/// Target of `host::notify` events.
const NOTIFY_TARGET: &str = "nohrs_plugin_host::notify";

/// Host-side payload of the `host::progress` resource.
///
/// Content plugins receive no `progress` handle from this host slice, but the
/// resource must still be registered with the linker because it is part of the
/// imported `host` interface. `report` always returns `true` (not cancelled)
/// and `describe` is a no-op, as specified for the content world.
pub struct Progress;

/// Per-plugin store data: WASI context, the component resource table, and the
/// settings the host exposes through `host::language` / `host::dark-mode`.
pub(crate) struct HostState {
    wasi: WasiCtx,
    pub(crate) table: ResourceTable,
    plugin_id: String,
    data_dir: PathBuf,
    language: String,
    dark_mode: bool,
    /// Set once a guest call was stopped by the epoch watchdog. wasmtime 52
    /// cannot re-enter the trapped instance, so every later entry point fails
    /// fast until the plugin value is dropped and reopened.
    poisoned: bool,
}

impl HostState {
    /// Build the store data for one plugin instance.
    pub(crate) fn new(
        wasi: WasiCtx,
        table: ResourceTable,
        plugin_id: String,
        data_dir: PathBuf,
        language: String,
        dark_mode: bool,
    ) -> Self {
        Self {
            wasi,
            table,
            plugin_id,
            data_dir,
            language,
            dark_mode,
            poisoned: false,
        }
    }

    /// Whether a guest call was interrupted by the watchdog.
    pub(crate) fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Mark the instance as unusable after an epoch interruption.
    pub(crate) fn poison(&mut self) {
        self.poisoned = true;
    }

    /// Path of the kv directory (`<data_dir>/kv`).
    fn kv_dir(&self) -> PathBuf {
        self.data_dir.join("kv")
    }

    /// Path of the file backing `key`: `<data_dir>/kv/<lowercase hex of the
    /// key bytes>`. The empty key (whose hex encoding would be an empty file
    /// name) maps to the literal name `empty`.
    fn kv_path(&self, key: &str) -> PathBuf {
        let mut hex = String::with_capacity(key.len() * 2);
        for byte in key.as_bytes() {
            // Writing into a String cannot fail.
            let _ = write!(&mut hex, "{byte:02x}");
        }
        if hex.is_empty() {
            hex.push_str("empty");
        }
        self.kv_dir().join(hex)
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Implements the `lumafiles:plugin/host` and `types` imports for one bindgen
/// module's generated traits. Both the content and viewer worlds import the
/// same WIT interfaces but bindgen generates a distinct trait set for each
/// world, so the implementation is expanded once per bindings module.
macro_rules! impl_host_imports {
    ($bindings:ident, $map:ident) => {
impl $bindings::lumafiles::plugin::host::Host for HostState {
    fn log(&mut self, level: $bindings::lumafiles::plugin::host::Level, message: String) -> wasmtime::Result<()> {
        match level {
            $bindings::lumafiles::plugin::host::Level::Trace => {
                tracing::trace!(target: LOG_TARGET, plugin = %self.plugin_id, "{message}");
            }
            $bindings::lumafiles::plugin::host::Level::Debug => {
                tracing::debug!(target: LOG_TARGET, plugin = %self.plugin_id, "{message}");
            }
            $bindings::lumafiles::plugin::host::Level::Info => {
                tracing::info!(target: LOG_TARGET, plugin = %self.plugin_id, "{message}");
            }
            $bindings::lumafiles::plugin::host::Level::Warn => {
                tracing::warn!(target: LOG_TARGET, plugin = %self.plugin_id, "{message}");
            }
            $bindings::lumafiles::plugin::host::Level::Error => {
                tracing::error!(target: LOG_TARGET, plugin = %self.plugin_id, "{message}");
            }
        }
        Ok(())
    }

    fn kv_get(&mut self, key: String) -> wasmtime::Result<Option<Vec<u8>>> {
        let path = self.kv_path(&key);
        match std::fs::read(&path) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => {
                tracing::warn!(
                    target: LOG_TARGET,
                    plugin = %self.plugin_id,
                    "kv-get failed for key {key:?}: {error}"
                );
                Ok(None)
            }
        }
    }

    fn kv_set(&mut self, key: String, value: Vec<u8>) -> wasmtime::Result<()> {
        let result = std::fs::create_dir_all(self.kv_dir())
            .and_then(|()| std::fs::write(self.kv_path(&key), &value));
        if let Err(error) = result {
            // `kv-set` has no error channel in the WIT interface.
            tracing::warn!(
                target: LOG_TARGET,
                plugin = %self.plugin_id,
                "kv-set failed for key {key:?}: {error}"
            );
        }
        Ok(())
    }

    fn kv_delete(&mut self, key: String) -> wasmtime::Result<()> {
        match std::fs::remove_file(self.kv_path(&key)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    target: LOG_TARGET,
                    plugin = %self.plugin_id,
                    "kv-delete failed for key {key:?}: {error}"
                );
            }
        }
        Ok(())
    }

    fn secret_get(&mut self, _name: String) -> wasmtime::Result<Option<String>> {
        // No credential store is wired up for content plugins yet.
        Ok(None)
    }

    fn secret_set(
        &mut self,
        _name: String,
        _value: String,
    ) -> wasmtime::Result<Result<(), $bindings::lumafiles::plugin::types::PluginError>> {
        Ok(Err($bindings::lumafiles::plugin::types::PluginError::NotSupported))
    }

    fn secret_delete(&mut self, _name: String) -> wasmtime::Result<()> {
        // Nothing is stored, so deleting is a successful no-op.
        Ok(())
    }

    fn ask(&mut self, _question: $bindings::lumafiles::plugin::host::Question) -> wasmtime::Result<Option<String>> {
        // `ask` is only meaningful while a filesystem plugin is executing an
        // operation; content plugins always get `none`.
        Ok(None)
    }

    fn notify(&mut self, message: String) -> wasmtime::Result<()> {
        tracing::info!(target: NOTIFY_TARGET, plugin = %self.plugin_id, "{message}");
        Ok(())
    }

    fn language(&mut self) -> wasmtime::Result<String> {
        Ok(self.language.clone())
    }

    fn dark_mode(&mut self) -> wasmtime::Result<bool> {
        Ok(self.dark_mode)
    }
}

impl $bindings::lumafiles::plugin::host::HostProgress for HostState {
    fn report(
        &mut self,
        _self_: Resource<Progress>,
        _done: u64,
        _total: Option<u64>,
    ) -> wasmtime::Result<bool> {
        // Content plugins cannot be cancelled by the user.
        Ok(true)
    }

    fn describe(
        &mut self,
        _self_: Resource<Progress>,
        _source: String,
        _target: String,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    fn drop(&mut self, rep: Resource<Progress>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

impl $bindings::lumafiles::plugin::types::Host for HostState {}

impl $bindings::lumafiles::plugin::types::HostBlob for HostState {
    fn name(&mut self, self_: Resource<Blob>) -> wasmtime::Result<String> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid blob handle: {error}"))?;
        Ok(blob.name().to_owned())
    }

    fn size(&mut self, self_: Resource<Blob>) -> wasmtime::Result<u64> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid blob handle: {error}"))?;
        Ok(blob.size())
    }

    fn read(
        &mut self,
        self_: Resource<Blob>,
        offset: u64,
        len: u32,
    ) -> wasmtime::Result<Result<Vec<u8>, $bindings::lumafiles::plugin::types::PluginError>> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid blob handle: {error}"))?;
        Ok(blob.read(offset, len).map_err($map))
    }

    fn drop(&mut self, rep: Resource<Blob>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

impl $bindings::lumafiles::plugin::types::HostWritableBlob for HostState {
    fn name(&mut self, self_: Resource<WritableBlob>) -> wasmtime::Result<String> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid writable-blob handle: {error}"))?;
        Ok(blob.name().to_owned())
    }

    fn size(&mut self, self_: Resource<WritableBlob>) -> wasmtime::Result<u64> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid writable-blob handle: {error}"))?;
        Ok(blob.size())
    }

    fn read(
        &mut self,
        self_: Resource<WritableBlob>,
        offset: u64,
        len: u32,
    ) -> wasmtime::Result<Result<Vec<u8>, $bindings::lumafiles::plugin::types::PluginError>> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid writable-blob handle: {error}"))?;
        Ok(blob.read(offset, len).map_err($map))
    }

    fn write(
        &mut self,
        _self_: Resource<WritableBlob>,
        _offset: u64,
        _data: Vec<u8>,
    ) -> wasmtime::Result<Result<(), $bindings::lumafiles::plugin::types::PluginError>> {
        Ok(Err($bindings::lumafiles::plugin::types::PluginError::NotSupported))
    }

    fn truncate(
        &mut self,
        _self_: Resource<WritableBlob>,
        _len: u64,
    ) -> wasmtime::Result<Result<(), $bindings::lumafiles::plugin::types::PluginError>> {
        Ok(Err($bindings::lumafiles::plugin::types::PluginError::NotSupported))
    }

    fn drop(&mut self, rep: Resource<WritableBlob>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

    };
}

/// Identity mapping for the content bindings, whose `PluginError` is what
/// [`Blob::read`] already returns.
fn map_blob_error_content(
    error: crate::bindings::lumafiles::plugin::types::PluginError,
) -> crate::bindings::lumafiles::plugin::types::PluginError {
    error
}

/// Map the blob layer's `PluginError` (generated for the content world) into
/// the viewer bindings' structurally identical `PluginError`.
fn map_blob_error_viewer(
    error: crate::bindings::lumafiles::plugin::types::PluginError,
) -> crate::bindings_viewer::lumafiles::plugin::types::PluginError {
    use crate::bindings::lumafiles::plugin::types::PluginError as E;
    use crate::bindings_viewer::lumafiles::plugin::types::PluginError as V;
    match error {
        E::NotFound => V::NotFound,
        E::AccessDenied => V::AccessDenied,
        E::Exists => V::Exists,
        E::ExistsResumable => V::ExistsResumable,
        E::NotSupported => V::NotSupported,
        E::Aborted => V::Aborted,
        E::AuthRequired => V::AuthRequired,
        E::Io(message) => V::Io(message),
        E::Network(message) => V::Network(message),
        E::Other(message) => V::Other(message),
    }
}

/// Map the blob layer's `PluginError` into the filesystem bindings' type.
fn map_blob_error_fs(
    error: crate::bindings::lumafiles::plugin::types::PluginError,
) -> crate::bindings_fs::lumafiles::plugin::types::PluginError {
    use crate::bindings::lumafiles::plugin::types::PluginError as E;
    use crate::bindings_fs::lumafiles::plugin::types::PluginError as V;
    match error {
        E::NotFound => V::NotFound,
        E::AccessDenied => V::AccessDenied,
        E::Exists => V::Exists,
        E::ExistsResumable => V::ExistsResumable,
        E::NotSupported => V::NotSupported,
        E::Aborted => V::Aborted,
        E::AuthRequired => V::AuthRequired,
        E::Io(message) => V::Io(message),
        E::Network(message) => V::Network(message),
        E::Other(message) => V::Other(message),
    }
}

impl_host_imports!(bindings, map_blob_error_content);
impl_host_imports!(bindings_viewer, map_blob_error_viewer);
impl_host_imports!(bindings_fs, map_blob_error_fs);
