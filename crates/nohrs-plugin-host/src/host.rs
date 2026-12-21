//! Host state and implementations of the `host` and `types` imports.

use std::fmt::Write as _;
use std::path::PathBuf;

use wasmtime::component::{Resource, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::bindings::lumafiles::plugin::host::{self, Level, Question};
use crate::bindings::lumafiles::plugin::types::{self, PluginError};
use crate::blob::{Blob, WritableBlob};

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
        }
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

/// Forward a guest log line to `tracing` under the host crate's target.
fn emit_log(plugin_id: &str, level: Level, message: &str) {
    match level {
        Level::Trace => tracing::trace!(target: LOG_TARGET, plugin = %plugin_id, "{message}"),
        Level::Debug => tracing::debug!(target: LOG_TARGET, plugin = %plugin_id, "{message}"),
        Level::Info => tracing::info!(target: LOG_TARGET, plugin = %plugin_id, "{message}"),
        Level::Warn => tracing::warn!(target: LOG_TARGET, plugin = %plugin_id, "{message}"),
        Level::Error => tracing::error!(target: LOG_TARGET, plugin = %plugin_id, "{message}"),
    }
}

impl host::Host for HostState {
    fn log(&mut self, level: Level, message: String) -> wasmtime::Result<()> {
        emit_log(&self.plugin_id, level, &message);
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
    ) -> wasmtime::Result<Result<(), PluginError>> {
        Ok(Err(PluginError::NotSupported))
    }

    fn secret_delete(&mut self, _name: String) -> wasmtime::Result<()> {
        // Nothing is stored, so deleting is a successful no-op.
        Ok(())
    }

    fn ask(&mut self, _question: Question) -> wasmtime::Result<Option<String>> {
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

impl host::HostProgress for HostState {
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

impl types::Host for HostState {}

impl types::HostBlob for HostState {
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
    ) -> wasmtime::Result<Result<Vec<u8>, PluginError>> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid blob handle: {error}"))?;
        Ok(blob.read(offset, len))
    }

    fn drop(&mut self, rep: Resource<Blob>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

impl types::HostWritableBlob for HostState {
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
    ) -> wasmtime::Result<Result<Vec<u8>, PluginError>> {
        let blob = self
            .table
            .get(&self_)
            .map_err(|error| wasmtime::format_err!("invalid writable-blob handle: {error}"))?;
        Ok(blob.read(offset, len))
    }

    fn write(
        &mut self,
        _self_: Resource<WritableBlob>,
        _offset: u64,
        _data: Vec<u8>,
    ) -> wasmtime::Result<Result<(), PluginError>> {
        Ok(Err(PluginError::NotSupported))
    }

    fn truncate(
        &mut self,
        _self_: Resource<WritableBlob>,
        _len: u64,
    ) -> wasmtime::Result<Result<(), PluginError>> {
        Ok(Err(PluginError::NotSupported))
    }

    fn drop(&mut self, rep: Resource<WritableBlob>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}
