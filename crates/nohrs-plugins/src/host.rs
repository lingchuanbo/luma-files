//! The content plugins a running program keeps open (design document §3.2).
//!
//! The explorer's plugin columns, the settings page and anything else that
//! asks a content plugin for something share one bridge per plugin: a column
//! of values must not start a process per file. A plugin that has ended is
//! started again by the plugin itself on the next call, until it crashes too
//! often (`tc::CRASH_LIMIT`); then the settings page's "read fields" button
//! clears that state.
//!
//! Every method here blocks and belongs on a background thread (§3): nothing
//! in this module may be called on the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::content::{ContentProvider, FieldDef, FieldResult};
use crate::tc::{TcContentPlugin, TcOptions};

/// The content plugins this program has open, one bridge per plugin.
#[derive(Default)]
pub struct ContentHost {
    /// Open plugins, by plugin id and DLL: a changed DLL path is a new plugin.
    open: Mutex<HashMap<(String, PathBuf), Arc<TcContentPlugin>>>,
}

impl ContentHost {
    /// An empty host; [`Self::shared`] is the one the program uses.
    pub fn new() -> Self {
        Self::default()
    }

    /// The host the program shares between the explorer and the settings page.
    pub fn shared() -> &'static Self {
        static HOST: OnceLock<ContentHost> = OnceLock::new();
        HOST.get_or_init(ContentHost::new)
    }

    /// The plugin `id`, with its DLL at `dll` and its settings at `ini`:
    /// opened on first use and kept for later calls. `Err` says why the file
    /// could not be opened as a plugin; a plugin whose bridge is down is still
    /// returned, because the next call starts a new bridge.
    fn plugin(&self, id: &str, dll: &Path, ini: &Path) -> Result<Arc<TcContentPlugin>, String> {
        let key = (id.to_string(), dll.to_path_buf());
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(plugin) = open.get(&key) {
            return Ok(Arc::clone(plugin));
        }
        if let Some(directory) = ini.parent()
            && !directory.as_os_str().is_empty()
        {
            std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        }
        let plugin = TcContentPlugin::open(dll, TcOptions::new(ini.to_path_buf()))
            .map_err(|e| e.to_string())?;
        let plugin = Arc::new(plugin);
        open.insert(key, Arc::clone(&plugin));
        Ok(plugin)
    }

    /// The fields of the plugin, asked through its bridge.
    pub fn fields(&self, id: &str, dll: &Path, ini: &Path) -> Result<Arc<[FieldDef]>, String> {
        let plugin = self.plugin(id, dll, ini)?;
        plugin.fields().map_err(|error| error.to_string())
    }

    /// The fields when the user asks for them again: a plugin left disabled
    /// after crashing too often is enabled again first, so the button really
    /// retries.
    pub fn retry_fields(
        &self,
        id: &str,
        dll: &Path,
        ini: &Path,
    ) -> Result<Arc<[FieldDef]>, String> {
        let plugin = self.plugin(id, dll, ini)?;
        plugin.re_enable();
        plugin.fields().map_err(|error| error.to_string())
    }

    /// One value of one field of `file`, in the field's first unit. With
    /// `allow_slow` false the plugin answers quickly or says
    /// [`FieldResult::Delayed`].
    pub fn value(
        &self,
        id: &str,
        dll: &Path,
        ini: &Path,
        file: &Path,
        field: u16,
        allow_slow: bool,
    ) -> FieldResult {
        match self.plugin(id, dll, ini) {
            Ok(plugin) => plugin.value(file, field, 0, allow_slow),
            Err(error) => FieldResult::Err(crate::PluginError::Other(error)),
        }
    }

    /// Closes the bridge of plugin `id`, whichever DLL it had; the next call
    /// opens it again. Used when its entry is removed or its file changes.
    pub fn forget(&self, id: &str) {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        open.retain(|(open_id, _), _| open_id != id);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_that_is_not_there_says_so_instead_of_failing_the_call() {
        let host = ContentHost::new();
        let directory =
            std::env::temp_dir().join(format!("nohrs-plugins-host-{}", std::process::id()));
        let missing = directory.join("missing.wdx64");
        let ini = directory.join("tc").join("missing.ini");
        assert!(host.fields("missing", &missing, &ini).is_err());
        // A value comes back as an error answer, not a panic: the column
        // shows that it could not be read.
        assert!(matches!(
            host.value("missing", &missing, &ini, &missing, 0, false),
            FieldResult::Err(_)
        ));
        // Forgetting a plugin that was never opened is harmless.
        host.forget("missing");
        let _ = std::fs::remove_dir_all(&directory);
    }
}
