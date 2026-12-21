//! `plugins.toml`: the plugins the user added (design document §6).
//!
//! Modelled here: `[[content]]` entries (Total Commander content plugins,
//! WDX), `[[viewer]]` entries (viewer plugins, WLX), `[[fs]]` entries (file
//! system plugins, WFX) and `[[wasm]]` entries (native WASM plugins, P4),
//! each pointing at a 64-bit plugin on disk. An unknown
//! table is left to the future rather than refused, so a file written by a
//! newer build is not destroyed by an older one.
//!
//! Where the file lives is the caller's to say ([`nohrs_core::config::paths`]);
//! this crate stays free of `nohrs-core`, as the bridge does.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The version this build writes.
pub const SCHEMA_VERSION: u32 = 1;

/// One content plugin (WDX): shown by name, called through the bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentPlugin {
    /// Stable name in `plugins.toml`, `[a-z0-9_]{1,32}`, unique across the file.
    pub id: String,
    /// The DLL to load. An absolute path, or a path relative to `plugins.toml`.
    pub path: PathBuf,
    /// A detection expression overriding the one the plugin carries. Empty
    /// means the plugin's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detect: String,
    /// Whether the plugin takes part in lookups.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

/// One viewer plugin (WLX): the F3 Lister's candidates, in the order the user
/// added them — that order is their priority (design §6 `[[viewer]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerPlugin {
    /// Stable name in `plugins.toml`, `[a-z0-9_]{1,32}`, unique across the file.
    pub id: String,
    /// The DLL to load. An absolute path, or a path relative to `plugins.toml`.
    pub path: PathBuf,
    /// A detection expression overriding the one the plugin carries. Empty
    /// means the plugin's own (`ListGetDetectString`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detect: String,
    /// Whether the plugin takes part in F3's choice of viewer.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

/// One file system plugin (WFX): a root in the plugin file system (design §6
/// `[[fs]]`, §8). The order is the order the roots are offered in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsPlugin {
    /// Stable name in `plugins.toml`, `[a-z0-9_]{1,32}`, unique across the file.
    pub id: String,
    /// The DLL to load. An absolute path, or a path relative to `plugins.toml`.
    pub path: PathBuf,
    /// What the root is called instead of the plugin's own `FsGetDefRootName`.
    /// Empty means the plugin's own name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub root_name: String,
    /// Whether the plugin's root is offered.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

/// One native WASM plugin (P4): a component directory or `.wasm` file whose
/// manifest (`plugin.toml`) says what it exports. The host reads the manifest
/// from the path or its parent; see `nohrs_plugin_host::PluginManifest::load`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmPlugin {
    /// Stable name in `plugins.toml`, `[a-z0-9_]{1,32}`, unique across the file.
    pub id: String,
    /// The plugin directory, its `plugin.toml`, or a built `.wasm` file. An
    /// absolute path, or a path relative to `plugins.toml`.
    pub path: PathBuf,
    /// Whether the plugin takes part in lookups.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

/// `plugins.toml` as a whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsFile {
    /// Format version; a file from a newer build is read but not written back.
    pub schema_version: u32,
    /// Content plugins, in the order the user added them.
    pub content: Vec<ContentPlugin>,
    /// Viewer plugins (WLX), in priority order for F3.
    pub viewer: Vec<ViewerPlugin>,
    /// File system plugins (WFX), in the order their roots are offered.
    pub fs: Vec<FsPlugin>,
    /// Native WASM plugins (P4), in the order they were added.
    pub wasm: Vec<WasmPlugin>,
}

impl Default for PluginsFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            content: Vec::new(),
            viewer: Vec::new(),
            fs: Vec::new(),
            wasm: Vec::new(),
        }
    }
}

/// What reading or writing `plugins.toml` can come to.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("could not read {path}: {source}")]
    Read {
        /// The file that was asked for.
        path: PathBuf,
        /// The system's reason.
        source: io::Error,
    },
    /// The file is not a `plugins.toml` this build understands.
    #[error("{path} is not a plugins.toml this build understands: {source}")]
    Parse {
        /// The file that was read.
        path: PathBuf,
        /// Where the text stopped making sense.
        source: toml::de::Error,
    },
    /// The file could not be written.
    #[error("could not write {path}: {source}")]
    Write {
        /// The file that was being written.
        path: PathBuf,
        /// The system's reason.
        source: io::Error,
    },
}

impl PluginsFile {
    /// Whether `id` is spelled the way `plugins.toml` allows: one to thirty-two
    /// characters of `a-z`, `0-9` and `_`.
    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 32
            && id.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
            })
    }

    /// A free id for the plugin at `path`: its file stem, lower-cased and
    /// reduced to what an id may contain, numbered when already taken.
    pub fn next_id(&self, path: &Path) -> String {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("plugin");
        let mut base: String = stem
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .take(28)
            .collect();
        if base.is_empty() {
            base = "plugin".to_owned();
        }
        let mut id = base.clone();
        let mut number = 2;
        while self.content.iter().any(|plugin| plugin.id == id)
            || self.viewer.iter().any(|plugin| plugin.id == id)
            || self.fs.iter().any(|plugin| plugin.id == id)
            || self.wasm.iter().any(|plugin| plugin.id == id)
        {
            id = format!("{base}_{number}");
            number += 1;
        }
        id
    }

    /// The content plugin called `id`, if the list has one.
    pub fn content_plugin(&self, id: &str) -> Option<&ContentPlugin> {
        self.content.iter().find(|plugin| plugin.id == id)
    }

    /// The viewer plugin called `id`, if the list has one.
    pub fn viewer_plugin(&self, id: &str) -> Option<&ViewerPlugin> {
        self.viewer.iter().find(|plugin| plugin.id == id)
    }

    /// The file system plugin called `id`, if the list has one.
    pub fn fs_plugin(&self, id: &str) -> Option<&FsPlugin> {
        self.fs.iter().find(|plugin| plugin.id == id)
    }

    /// The native WASM plugin called `id`, if the list has one.
    pub fn wasm_plugin(&self, id: &str) -> Option<&WasmPlugin> {
        self.wasm.iter().find(|plugin| plugin.id == id)
    }
}

/// Reads `plugins.toml`. A file that is not there yet is an empty list, not an
/// error: the first plugin added creates it.
// Called from background tasks (the CLI's probe, the settings page's
// `background_spawn`); never on the UI thread.
#[allow(clippy::disallowed_methods)]
pub fn load(path: &Path) -> Result<PluginsFile, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(PluginsFile::default());
        }
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

/// Writes `plugins.toml`: beside a `.bak` of the previous file, through a
/// temporary file renamed into place so a half-written file is never seen.
// Called from background tasks, for the same reason as `load`.
#[allow(clippy::disallowed_methods)]
pub fn save(path: &Path, file: &PluginsFile) -> Result<(), ConfigError> {
    let write_error = |source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(write_error)?;
    }
    let text = toml::to_string(file).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source: io::Error::other(source.to_string()),
    })?;
    if path.is_file() {
        let backup = path.with_extension("toml.bak");
        std::fs::copy(path, &backup).map_err(write_error)?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, text).map_err(write_error)?;
    std::fs::rename(&temporary, path).map_err(write_error)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "nohrs-plugins-config-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn a_missing_file_is_an_empty_list_to_be_created_later() {
        let directory = scratch("missing");
        let path = directory.join("plugins.toml");
        let _ = std::fs::remove_file(&path);
        let file = load(&path).unwrap();
        assert_eq!(file, PluginsFile::default());
        assert_eq!(file.schema_version, SCHEMA_VERSION);
        assert!(file.content.is_empty());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn content_entries_default_enabled_and_keep_their_order() {
        let directory = scratch("parse");
        let path = directory.join("plugins.toml");
        std::fs::write(
            &path,
            r#"
schema_version = 1

[[content]]
id = "dirsizecalc"
path = 'D:\TC\plugins\DirSizeCalc\DirSizeCalc.wdx64'

[[content]]
id = "linecount"
path = 'D:\TC\plugins\linecount\linecount.wdx64'
enabled = false
detect = 'EXT="TXT"'
"#,
        )
        .unwrap();
        let file = load(&path).unwrap();
        assert_eq!(file.content.len(), 2);
        assert_eq!(file.content[0].id, "dirsizecalc");
        assert!(file.content[0].enabled);
        assert_eq!(file.content[0].detect, "");
        assert_eq!(file.content[1].id, "linecount");
        assert!(!file.content[1].enabled);
        assert_eq!(file.content[1].detect, "EXT=\"TXT\"");
        assert!(file.content_plugin("linecount").is_some());
        assert!(file.content_plugin("missing").is_none());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_misspelled_entry_field_is_refused_instead_of_ignored() {
        let directory = scratch("typo");
        let path = directory.join("plugins.toml");
        std::fs::write(
            &path,
            "[[content]]\nid = \"x\"\npath = 'C:\\x.wdx64'\nenabeld = false\n",
        )
        .unwrap();
        let error = load(&path).unwrap_err();
        assert!(matches!(error, ConfigError::Parse { .. }), "{error:?}");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn ids_are_stem_based_sanitised_and_unique() {
        let mut file = PluginsFile::default();
        assert_eq!(
            file.next_id(Path::new(r"D:\TC\DirSizeCalc.wdx64")),
            "dirsizecalc"
        );
        file.content.push(ContentPlugin {
            id: "dirsizecalc".into(),
            path: PathBuf::from(r"C:\a.wdx64"),
            detect: String::new(),
            enabled: true,
        });
        assert_eq!(
            file.next_id(Path::new(r"D:\TC\DirSizeCalc.wdx64")),
            "dirsizecalc_2"
        );
        assert_eq!(file.next_id(Path::new("我的 插件+1.wdx64")), "______1");
        assert_eq!(file.next_id(Path::new("")), "plugin");
        assert!(PluginsFile::valid_id("dirsizecalc_2"));
        for bad in ["", "Upper", "has-dash", "has space", &"a".repeat(33)] {
            assert!(!PluginsFile::valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn saving_round_trips_and_leaves_a_backup_of_the_previous_file() {
        let directory = scratch("save");
        let path = directory.join("plugins.toml");
        let _ = std::fs::remove_file(&path);
        let first = PluginsFile {
            schema_version: SCHEMA_VERSION,
            content: vec![ContentPlugin {
                id: "dirsizecalc".into(),
                path: PathBuf::from(r"D:\TC\DirSizeCalc.wdx64"),
                detect: String::new(),
                enabled: true,
            }],
            viewer: vec![ViewerPlugin {
                id: "slister".into(),
                path: PathBuf::from(r"D:\TC\slister.wlx64"),
                detect: String::new(),
                enabled: true,
            }],
            fs: vec![FsPlugin {
                id: "webdav".into(),
                path: PathBuf::from(r"D:\TC\davplug.wfx64"),
                root_name: String::new(),
                enabled: true,
            }],
            wasm: vec![WasmPlugin {
                id: "linecount".into(),
                path: PathBuf::from(r"D:\plugins\linecount"),
                enabled: true,
            }],
        };
        save(&path, &first).unwrap();
        assert!(!path.with_extension("toml.tmp").exists());
        assert_eq!(load(&path).unwrap(), first);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[content]]"), "{text}");
        assert!(text.contains("[[viewer]]"), "{text}");
        assert!(text.contains("[[fs]]"), "{text}");
        assert!(text.contains("[[wasm]]"), "{text}");
        assert!(text.contains("enabled = true"), "{text}");
        assert!(
            !text.contains("detect"),
            "an empty detect is not written: {text}"
        );

        let mut second = first.clone();
        second.content[0].enabled = false;
        second.content.push(ContentPlugin {
            id: "linecount".into(),
            path: PathBuf::from(r"E:\linecount.wdx64"),
            detect: "EXT=\"TXT\"".into(),
            enabled: true,
        });
        save(&path, &second).unwrap();
        assert_eq!(load(&path).unwrap(), second);
        assert!(
            path.with_extension("toml.bak").is_file(),
            "the previous file is kept"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn viewer_entries_keep_their_priority_order_and_default_enabled() {
        let directory = scratch("viewer");
        let path = directory.join("plugins.toml");
        std::fs::write(
            &path,
            r#"
schema_version = 1

[[viewer]]
id = "slister"
path = 'D:\TC\slister\slister.wlx64'

[[viewer]]
id = "charts"
path = 'D:\TC\DirSizeCalc Charts\DirSizeCalcCharts.wlx64'
enabled = false

[[viewer]]
id = "vlister"
path = 'D:\TC\vlister\vlister.wlx64'
detect = 'EXT="MP4"'
"#,
        )
        .unwrap();
        let file = load(&path).unwrap();
        let ids: Vec<&str> = file
            .viewer
            .iter()
            .map(|plugin| plugin.id.as_str())
            .collect();
        assert_eq!(ids, ["slister", "charts", "vlister"]);
        assert!(file.viewer[0].enabled);
        assert_eq!(file.viewer[0].detect, "");
        assert!(!file.viewer[1].enabled);
        assert_eq!(file.viewer[2].detect, "EXT=\"MP4\"");
        assert!(file.viewer_plugin("vlister").is_some());
        assert!(file.viewer_plugin("missing").is_none());
        // Content and viewer entries share one namespace of ids.
        assert!(file.content_plugin("slister").is_none());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn an_id_is_not_reused_across_content_and_viewer() {
        let mut file = PluginsFile::default();
        file.viewer.push(ViewerPlugin {
            id: "imagine".into(),
            path: PathBuf::from(r"C:\a.wlx64"),
            detect: String::new(),
            enabled: true,
        });
        assert_eq!(file.next_id(Path::new(r"D:\TC\Imagine.wlx64")), "imagine_2");
        file.content.push(ContentPlugin {
            id: "imagine_2".into(),
            path: PathBuf::from(r"C:\b.wdx64"),
            detect: String::new(),
            enabled: true,
        });
        assert_eq!(file.next_id(Path::new(r"D:\TC\Imagine.wlx64")), "imagine_3");
    }

    #[test]
    fn fs_entries_come_back_in_order_with_their_root_names() {
        let directory = scratch("fs");
        let path = directory.join("plugins.toml");
        std::fs::write(
            &path,
            r#"
schema_version = 1

[[fs]]
id = "uninstaller64"
path = 'D:\TC\Uninstaller64\Uninstaller64.wfx64'

[[fs]]
id = "webdav"
path = 'D:\TC\webdav\davplug.wfx64'
root_name = "我的 WebDAV"
enabled = false
"#,
        )
        .unwrap();
        let file = load(&path).unwrap();
        let ids: Vec<&str> = file.fs.iter().map(|plugin| plugin.id.as_str()).collect();
        assert_eq!(ids, ["uninstaller64", "webdav"]);
        assert!(file.fs[0].enabled);
        assert_eq!(file.fs[0].root_name, "");
        assert!(!file.fs[1].enabled);
        assert_eq!(file.fs[1].root_name, "我的 WebDAV");
        assert!(file.fs_plugin("webdav").is_some());
        assert!(file.fs_plugin("missing").is_none());
        // The file system entries share the one namespace of ids.
        file.fs_plugin("webdav").unwrap();
        assert!(file.viewer_plugin("webdav").is_none());
        assert!(file.content_plugin("webdav").is_none());
        let mut taken = PluginsFile::default();
        taken.fs.push(FsPlugin {
            id: "davplug".into(),
            path: PathBuf::from(r"C:\a.wfx64"),
            root_name: String::new(),
            enabled: true,
        });
        assert_eq!(
            taken.next_id(Path::new(r"D:\TC\davplug.wfx64")),
            "davplug_2"
        );
        let _ = std::fs::remove_dir_all(directory);
    }
}
