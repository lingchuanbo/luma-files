//! Native WASM content plugins (P4): the explorer's columns for
//! `[[wasm]]` entries in `plugins.toml`.
//!
//! A WASM content plugin is a component plus its `plugin.toml`; see
//! `nohrs_plugin_host`. `[[wasm]] path` may name the plugin directory, its
//! `plugin.toml`, or a built `.wasm`. The host is opened once per plugin on a
//! background worker and reused; a guest trap makes the component instance
//! unusable, so the cached host is dropped and the next call reopens it.
//!
//! Blocking: every function here talks to wasmtime and must run on a worker
//! thread, never on the GPUI foreground thread.

#![allow(clippy::disallowed_methods)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::SystemTime;

use nohrs_core::config::paths;
use nohrs_plugin_host::{
    ContentPlugin, HostError, HostOptions, PluginManifest, WasmFieldDef, WasmFieldResult,
    WasmFieldValue,
};
use nohrs_plugins::PluginError;
use nohrs_plugins::content::{FieldResult, FieldValue};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Slot {
    plugin: Mutex<ContentPlugin>,
    fields: Vec<WasmFieldDef>,
    /// Identity of the component this host was opened from: path, length and
    /// modification time. A rebuilt `dist/<id>.wasm` (e.g. `noh plugin dev`)
    /// changes it and the next call reopens the plugin without an app restart.
    fingerprint: Fingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    wasm: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

fn fingerprint(wasm: &Path) -> Fingerprint {
    let metadata = std::fs::metadata(wasm).ok();
    Fingerprint {
        wasm: wasm.to_path_buf(),
        len: metadata.as_ref().map(|meta| meta.len()).unwrap_or(0),
        modified: metadata.and_then(|meta| meta.modified().ok()),
    }
}

fn slots() -> &'static Mutex<HashMap<String, Arc<Slot>>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Arc<Slot>>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drops every open WASM content host; the next call reopens from disk.
/// Called when `plugins.toml` changes, so a rebuilt or replaced component is
/// picked up.
pub(crate) fn invalidate() {
    lock(slots()).clear();
}

/// The plugin path as given in `plugins.toml`, resolved against the file's
/// directory when it is relative.
pub(crate) fn resolve_path(base: Option<&Path>, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.unwrap_or_else(|| Path::new(".")).join(path)
    }
}

/// Finds the manifest and the component for what `path` names (plugin
/// directory, `plugin.toml`, or a `.wasm` file).
pub(crate) fn files(path: &Path) -> Result<(PluginManifest, PathBuf), String> {
    if !path.exists() {
        return Err(format!("{}: no such plugin path", path.display()));
    }
    let path = path.to_path_buf();
    if path
        .extension()
        .is_some_and(|extension| extension == "wasm")
    {
        let manifest = path
            .parent()
            .and_then(|parent| {
                let here = parent.join("plugin.toml");
                here.is_file().then_some(here)
            })
            .or_else(|| {
                path.parent()
                    .and_then(Path::parent)
                    .map(|root| root.join("plugin.toml"))
                    .filter(|root| root.is_file())
            })
            .ok_or_else(|| format!("{}: no plugin.toml beside the .wasm", path.display()))?;
        let manifest = PluginManifest::load(&manifest).map_err(|error| error.to_string())?;
        return Ok((manifest, path));
    }
    let root = if path.is_dir() {
        path.clone()
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let manifest = PluginManifest::load(&path).map_err(|error| error.to_string())?;
    let id = &manifest.id;
    let dist = root.join("dist").join(format!("{id}.wasm"));
    let wasm = if dist.is_file() {
        dist
    } else {
        root.join("target")
            .join("wasm32-wasip2")
            .join("release")
            .join(format!("{}.wasm", id.replace('-', "_")))
    };
    if !wasm.is_file() {
        return Err(format!(
            "{}: no built component (run `noh plugin build`)",
            wasm.display()
        ));
    }
    Ok((manifest, wasm))
}

fn open(plugin_id: &str, path: &Path) -> Result<Arc<Slot>, String> {
    let base = paths::active_config_dir().join("plugins").join("wasm");
    open_with_base(plugin_id, path, &base)
}

/// [`open`] with an explicit host data/cache root (tests pass a scratch dir so
/// they never touch the real profile).
fn open_with_base(plugin_id: &str, path: &Path, base: &Path) -> Result<Arc<Slot>, String> {
    let (manifest, wasm) = files(path)?;
    let fingerprint = fingerprint(&wasm);
    if let Some(slot) = lock(slots()).get(plugin_id)
        && slot.fingerprint == fingerprint
    {
        return Ok(Arc::clone(slot));
    }
    let options = HostOptions::new(
        plugin_id,
        base.join("data").join(plugin_id),
        base.join("cache").join(plugin_id),
    );
    let mut plugin =
        ContentPlugin::open(manifest, &wasm, options).map_err(|error| error.to_string())?;
    let fields = plugin.fields().map_err(|error| error.to_string())?;
    let slot = Arc::new(Slot {
        plugin: Mutex::new(plugin),
        fields,
        fingerprint,
    });
    // A rebuilt component under the same id replaces the cached host; tell
    // the old guest to shut down instead of leaking it.
    let old = lock(slots()).insert(plugin_id.to_owned(), Arc::clone(&slot));
    if let Some(old) = old {
        lock(&old.plugin).shutdown();
    }
    Ok(slot)
}

/// The fields of a WASM content plugin, opening it if needed.
pub(crate) fn fields(plugin_id: &str, path: &Path) -> Result<Vec<WasmFieldDef>, String> {
    // Viewer and filesystem plugins have no content fields; the settings page
    // still lists them, just without column chips.
    let (manifest, _) = files(path)?;
    if !manifest.has_kind("content") {
        return Ok(Vec::new());
    }
    Ok(open(plugin_id, path)?.fields.clone())
}

fn map_value(value: WasmFieldValue, fields: &[WasmFieldDef], field: u32) -> FieldValue {
    match value {
        WasmFieldValue::Int(value) => FieldValue::Int64(value),
        WasmFieldValue::Float(value) => FieldValue::Float { value, text: None },
        WasmFieldValue::Boolean(value) => FieldValue::Bool(value),
        WasmFieldValue::Text(text) => FieldValue::Text(text),
        WasmFieldValue::Date { year, month, day } => FieldValue::Date {
            year,
            month: u16::from(month),
            day: u16::from(day),
        },
        WasmFieldValue::Time {
            hour,
            minute,
            second,
        } => FieldValue::Time {
            hour: u16::from(hour),
            minute: u16::from(minute),
            second: u16::from(second),
        },
        WasmFieldValue::DateTime {
            seconds,
            nanoseconds,
        } => {
            let unix = seconds.max(-11_644_473_600);
            let ticks = (unix + 11_644_473_600) as u64 * 10_000_000
                + u64::from(nanoseconds.min(999_999_999)) / 100;
            FieldValue::DateTime(ticks)
        }
        WasmFieldValue::Choice(index) => {
            let label = fields
                .get(field as usize)
                .and_then(|definition| definition.choice(index))
                .map(str::to_owned)
                .unwrap_or_else(|| index.to_string());
            FieldValue::Text(label)
        }
    }
}

fn map_error(error: HostError) -> FieldResult {
    match error {
        HostError::Io(_) | HostError::Plugin(_) => FieldResult::FileError,
        HostError::Unsupported(_) => FieldResult::NotSupported,
        other => FieldResult::Err(PluginError::Other(other.to_string())),
    }
}

/// One field of one local file. Maps the WASM host's answer to the content
/// plugin result the explorer's column code already renders; a trap or a
/// watchdog timeout drops the cached host so the next call opens a fresh one.
pub(crate) fn value(
    plugin_id: &str,
    path: &Path,
    file: &Path,
    field: u32,
    unit: u32,
    allow_slow: bool,
) -> FieldResult {
    let slot = match open(plugin_id, path) {
        Ok(slot) => slot,
        Err(_) => return FieldResult::FileError,
    };
    let result = lock(&slot.plugin).get(file, field, unit, allow_slow);
    match result {
        Ok(WasmFieldResult::Value(value)) => {
            FieldResult::Value(map_value(value, &slot.fields, field))
        }
        Ok(WasmFieldResult::Empty) => FieldResult::Empty,
        Ok(WasmFieldResult::Slow) => FieldResult::Delayed,
        Ok(WasmFieldResult::OnDemand) => FieldResult::OnDemand,
        Ok(WasmFieldResult::Unsupported) => FieldResult::NotSupported,
        Err(error) => {
            if matches!(error, HostError::Wasm(_) | HostError::Timeout(_)) {
                lock(slots()).remove(plugin_id);
            }
            map_error(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_path_resolves_against_the_config_folder() {
        let base = Path::new(r"D:\cfg");
        assert_eq!(
            resolve_path(Some(base), Path::new("plugins/linecount")),
            Path::new(r"D:\cfg\plugins\linecount")
        );
        assert_eq!(
            resolve_path(Some(base), Path::new(r"D:\abs\linecount")),
            Path::new(r"D:\abs\linecount")
        );
    }

    #[test]
    fn dates_and_times_keep_their_fields() {
        let value = map_value(
            WasmFieldValue::Date {
                year: 2026,
                month: 12,
                day: 21,
            },
            &[],
            0,
        );
        assert_eq!(
            value,
            FieldValue::Date {
                year: 2026,
                month: 12,
                day: 21
            }
        );
        let value = map_value(
            WasmFieldValue::DateTime {
                seconds: 0,
                nanoseconds: 500_000_000,
            },
            &[],
            0,
        );
        assert_eq!(
            value,
            FieldValue::DateTime(116_444_736_000_000_000 + 5_000_000)
        );
    }
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn a_rebuilt_component_reopens_and_shuts_the_old_host_down() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("nohrs-plugin-host")
            .join("tests")
            .join("fixtures")
            .join("linecount.wasm");
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join(format!("p4-hot-content-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("dist")).unwrap();
        std::fs::write(
            scratch.join("plugin.toml"),
            "[plugin]\nid = \"hotcontent\"\nname = \"Hot Content\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"content\"]\n",
        )
        .unwrap();
        let wasm = scratch.join("dist").join("hotcontent.wasm");
        std::fs::copy(&fixture, &wasm).unwrap();

        let data = scratch.join("hostdata");
        let first = open_with_base("hotcontent", &scratch, &data).unwrap();
        let again = open_with_base("hotcontent", &scratch, &data).unwrap();
        assert!(Arc::ptr_eq(&first, &again), "unchanged component is reused");

        // Simulate `noh plugin build` replacing the file (new mtime).
        let file = std::fs::OpenOptions::new().write(true).open(&wasm).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        drop(file);
        let rebuilt = open_with_base("hotcontent", &scratch, &data).unwrap();
        assert!(
            !Arc::ptr_eq(&first, &rebuilt),
            "a rebuilt component gets a fresh host"
        );
        assert!(
            lock(&first.plugin).is_shut_down(),
            "the replaced host is shut down"
        );
        assert!(!lock(&rebuilt.plugin).is_shut_down());
        invalidate();
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
