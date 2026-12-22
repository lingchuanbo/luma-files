//! `plugin.toml` parsing and validation.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::HostError;
use crate::sockets::SocketRule;

/// The API version implemented by this host. Passed to `lifecycle::init` and
/// used to validate the manifest's `plugin.api` field.
pub const API_VERSION: &str = "0.2.0";

/// The `[content]` section of a plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentManifest {
    /// Optional `detect` expression. When present it overrides the guest's
    /// exported `detect-string`.
    pub detect: Option<String>,
}

/// The `[viewer]` section of a plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewerManifest {
    /// Optional `detect` expression; when present it overrides the guest's
    /// exported `detect-string`.
    pub detect: Option<String>,
    /// Where the app may use the viewer: any of `viewer` (F3), `quick_view`
    /// and `thumbnail`. Empty means the host's default (`viewer`).
    pub use_in: Vec<String>,
}

impl ViewerManifest {
    /// Whether the app may use this viewer in `place`: `"viewer"` (F3),
    /// `"quick_view"` or `"thumbnail"`. An empty `use_in` means the host
    /// default: F3 only.
    pub fn allows(&self, place: &str) -> bool {
        if self.use_in.is_empty() {
            place == "viewer"
        } else {
            self.use_in
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(place))
        }
    }
}

/// The `[fs]` section of a plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FsManifest {
    /// Optional display name for the plugin's root; when set it overrides the
    /// guest's `root-name`.
    pub root_name: Option<String>,
}

/// The `[permissions]` section of a plugin manifest.
///
/// Only `sockets` is understood by this host; unknown keys (for example a
/// future `network` key) are ignored like unknown top-level sections.
/// Declaring no socket rules means the plugin gets no socket access at all:
/// filesystem plugins are denied TCP, UDP and name lookup until the manifest
/// lists at least one rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions {
    /// Validated outbound TCP allowlist from `[permissions] sockets = [...]`.
    ///
    /// Each entry is `host:port`; see [`SocketRule`] for the accepted forms
    /// and the module docs for matching semantics. Empty means "no sockets".
    pub sockets: Vec<SocketRule>,
}

/// A validated `plugin.toml`.
///
/// Unknown fields and unknown sections are ignored, so manifests written for a
/// newer host still load as long as the fields this host knows about are
/// valid. `authors` and `description` default to empty; `license`, `homepage`,
/// `icon` and `min_lumafiles` are optional. `[permissions] sockets` entries
/// are validated here (see [`Permissions`] and [`SocketRule`]); a malformed
/// entry is rejected with [`HostError::Manifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    /// Globally unique plugin id, `[a-z0-9_]{1,32}`.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Plugin version (semver, e.g. `1.0.0`).
    pub version: String,
    /// Target plugin API version; must be `0.2` or `0.2.x`.
    pub api: String,
    /// Plugin kinds, a non-empty subset of `content`, `viewer` and `fs`.
    pub kinds: Vec<String>,
    /// Short description shown in the plugin manager.
    pub description: String,
    /// Plugin authors.
    pub authors: Vec<String>,
    /// SPDX license identifier.
    pub license: Option<String>,
    /// Project homepage URL.
    pub homepage: Option<String>,
    /// Icon file name relative to the plugin directory (64x64 PNG).
    pub icon: Option<String>,
    /// Minimum LumaFiles version required by the plugin.
    pub min_lumafiles: Option<String>,
    /// Parsed `[content]` section.
    pub content: ContentManifest,
    /// Parsed `[viewer]` section.
    pub viewer: ViewerManifest,
    /// Parsed `[fs]` section.
    pub fs: FsManifest,
    /// Parsed and validated `[permissions]` section.
    pub permissions: Permissions,
}

/// The raw `[plugin]` table as it appears in TOML.
#[derive(Debug, Deserialize)]
struct RawPlugin {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    api: String,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    min_lumafiles: Option<String>,
}

/// The raw `[content]` table; every field is optional.
#[derive(Debug, Default, Deserialize)]
struct RawContent {
    #[serde(default)]
    detect: Option<String>,
}

/// The raw `[viewer]` table; every field is optional.
#[derive(Debug, Default, Deserialize)]
struct RawViewer {
    #[serde(default)]
    detect: Option<String>,
    #[serde(default)]
    use_in: Vec<String>,
}

/// The raw `[fs]` table; every field is optional.
#[derive(Debug, Default, Deserialize)]
struct RawFs {
    #[serde(default)]
    root_name: Option<String>,
}

/// The raw `[permissions]` table; only `sockets` is known. Unknown keys are
/// ignored for forward compatibility (a manifest may already carry an
/// unrelated permission such as `network`).
#[derive(Debug, Default, Deserialize)]
struct RawPermissions {
    #[serde(default)]
    sockets: Vec<String>,
}

/// The raw manifest document.
#[derive(Debug, Deserialize)]
struct RawManifest {
    plugin: RawPlugin,
    #[serde(default)]
    content: Option<RawContent>,
    #[serde(default)]
    viewer: Option<RawViewer>,
    #[serde(default)]
    fs: Option<RawFs>,
    #[serde(default)]
    permissions: Option<RawPermissions>,
}

impl PluginManifest {
    /// Load and validate a manifest.
    ///
    /// `path` may be either the `plugin.toml` file itself or the plugin
    /// directory that contains it.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Io`] when the file cannot be read and
    /// [`HostError::Manifest`] when it is not valid TOML or fails validation.
    pub fn load(path: &Path) -> Result<Self, HostError> {
        let manifest_path: PathBuf = if path.is_dir() {
            path.join("plugin.toml")
        } else {
            path.to_path_buf()
        };
        let text = std::fs::read_to_string(&manifest_path).map_err(|error| {
            HostError::Io(std::io::Error::new(
                error.kind(),
                format!("{}: {error}", manifest_path.display()),
            ))
        })?;
        Self::from_toml_str(&text).map_err(|error| match error {
            HostError::Manifest(message) => {
                HostError::Manifest(format!("{}: {message}", manifest_path.display()))
            }
            other => other,
        })
    }

    /// Parse and validate a manifest from TOML text.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Manifest`] when the text is not valid TOML or
    /// fails validation.
    pub fn from_toml_str(text: &str) -> Result<Self, HostError> {
        let raw: RawManifest = toml::from_str(text)
            .map_err(|error| HostError::manifest(format!("cannot parse TOML: {error}")))?;
        let plugin = raw.plugin;

        validate_id(&plugin.id)?;
        if plugin.name.trim().is_empty() {
            return Err(HostError::manifest("`plugin.name` must not be empty"));
        }
        if plugin.version.trim().is_empty() {
            return Err(HostError::manifest("`plugin.version` must not be empty"));
        }
        validate_api(&plugin.api)?;
        validate_kinds(&plugin.kinds)?;

        let content = raw.content.unwrap_or_default();
        let detect = content
            .detect
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let viewer = raw.viewer.unwrap_or_default();
        let viewer_detect = viewer
            .detect
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let use_in = viewer
            .use_in
            .into_iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect();
        let fs = raw.fs.unwrap_or_default();
        let root_name = fs
            .root_name
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let raw_permissions = raw.permissions.unwrap_or_default();
        let sockets = raw_permissions
            .sockets
            .iter()
            .enumerate()
            .map(|(index, raw)| {
                SocketRule::parse(raw).map_err(|why| {
                    HostError::manifest(format!(
                        "`permissions.sockets[{index}]` ({raw:?}) is invalid: {why}"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Self {
            id: plugin.id,
            name: plugin.name,
            version: plugin.version,
            api: plugin.api,
            kinds: plugin.kinds,
            description: plugin.description,
            authors: plugin.authors,
            license: plugin.license.filter(|value| !value.is_empty()),
            homepage: plugin.homepage.filter(|value| !value.is_empty()),
            icon: plugin.icon.filter(|value| !value.is_empty()),
            min_lumafiles: plugin
                .min_lumafiles
                .filter(|value| !value.trim().is_empty()),
            content: ContentManifest { detect },
            viewer: ViewerManifest {
                detect: viewer_detect,
                use_in,
            },
            fs: FsManifest { root_name },
            permissions: Permissions { sockets },
        })
    }

    /// Whether the manifest declares the given kind (`content`, `viewer` or
    /// `fs`).
    pub fn has_kind(&self, kind: &str) -> bool {
        self.kinds.iter().any(|candidate| candidate == kind)
    }
}

/// Validate a plugin id: `[a-z0-9_]{1,32}`.
fn validate_id(id: &str) -> Result<(), HostError> {
    let valid_length = (1..=32).contains(&id.len());
    let valid_chars = id
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if valid_length && valid_chars {
        Ok(())
    } else {
        Err(HostError::manifest(format!(
            "`plugin.id` ({id:?}) must match [a-z0-9_]{{1,32}}"
        )))
    }
}

/// Validate the target API version: `0.2` or `0.2.<anything>`.
fn validate_api(api: &str) -> Result<(), HostError> {
    let compatible = api == "0.2" || api.starts_with("0.2.");
    if compatible {
        Ok(())
    } else {
        Err(HostError::manifest(format!(
            "`plugin.api` ({api:?}) is not compatible with plugin API 0.2"
        )))
    }
}

/// Validate that `kinds` is a non-empty list of known plugin kinds.
fn validate_kinds(kinds: &[String]) -> Result<(), HostError> {
    if kinds.is_empty() {
        return Err(HostError::manifest(
            "`plugin.kinds` must list at least one of: content, viewer, fs",
        ));
    }
    for kind in kinds {
        if !matches!(kind.as_str(), "content" | "viewer" | "fs") {
            return Err(HostError::manifest(format!(
                "unknown plugin kind {kind:?} (expected content, viewer or fs)"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
[plugin]
id = "linecount"
name = "Line count"
version = "1.0.0"
api = "0.2"
kinds = ["content"]
description = "Counts lines"
authors = ["BoBO"]
license = "MIT"
homepage = "https://example.invalid/linecount"
icon = "icon.png"
min_lumafiles = "0.4.0"
some_future_field = { nested = true }

[content]
detect = 'EXT="TXT" | EXT="MD"'

[permissions]
network = ["api.example.invalid"]

[future_section]
whatever = 1
"#;

    fn manifest_text(id: &str, api: &str, kinds: &str) -> String {
        format!(
            "[plugin]\nid = \"{id}\"\nname = \"X\"\nversion = \"1.0.0\"\napi = \"{api}\"\nkinds = [{kinds}]\n"
        )
    }

    #[test]
    fn parses_a_full_manifest_and_tolerates_unknown_fields() {
        let manifest = PluginManifest::from_toml_str(VALID).expect("valid manifest");
        assert_eq!(manifest.id, "linecount");
        assert_eq!(manifest.name, "Line count");
        assert_eq!(manifest.version, "1.0.0");
        assert_eq!(manifest.api, "0.2");
        assert_eq!(manifest.kinds, vec!["content"]);
        assert_eq!(manifest.description, "Counts lines");
        assert_eq!(manifest.authors, vec!["BoBO"]);
        assert_eq!(manifest.license.as_deref(), Some("MIT"));
        assert_eq!(
            manifest.homepage.as_deref(),
            Some("https://example.invalid/linecount")
        );
        assert_eq!(manifest.icon.as_deref(), Some("icon.png"));
        assert_eq!(manifest.min_lumafiles.as_deref(), Some("0.4.0"));
        assert_eq!(
            manifest.content.detect.as_deref(),
            Some(r#"EXT="TXT" | EXT="MD""#)
        );
        assert!(manifest.has_kind("content"));
        assert!(!manifest.has_kind("viewer"));
        // The legacy `[permissions] network` key is unknown and ignored; no
        // `sockets` rules means no socket access.
        assert!(manifest.permissions.sockets.is_empty());
    }

    #[test]
    fn defaults_optional_fields_and_accepts_minimal_manifest() {
        let manifest = PluginManifest::from_toml_str(
            "[plugin]\nid = \"minimal\"\nname = \"Minimal\"\nversion = \"0.1.0\"\napi = \"0.2.7\"\nkinds = [\"content\", \"viewer\", \"fs\"]\n",
        )
        .expect("minimal manifest");
        assert_eq!(manifest.description, "");
        assert!(manifest.authors.is_empty());
        assert_eq!(manifest.license, None);
        assert_eq!(manifest.homepage, None);
        assert_eq!(manifest.icon, None);
        assert_eq!(manifest.min_lumafiles, None);
        assert_eq!(manifest.content.detect, None);
        assert!(manifest.has_kind("viewer"));
        assert!(manifest.has_kind("fs"));
        assert!(manifest.permissions.sockets.is_empty());
    }

    #[test]
    fn permissions_sockets_are_parsed_and_validated() {
        let text = format!(
            "{}[permissions]\nsockets = [\"127.0.0.1:2222\", \"Sftp.Example.COM.:22\", \"[::1]:*\", \"*:8022\"]\nunknown_key = true\n",
            manifest_text("sftpdemo", "0.2", "\"fs\"")
        );
        let manifest = PluginManifest::from_toml_str(&text).expect("valid sockets permission");
        let rules: Vec<String> = manifest
            .permissions
            .sockets
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            rules,
            ["127.0.0.1:2222", "sftp.example.com:22", "[::1]:*", "*:8022"]
        );
        assert_eq!(
            manifest.permissions.sockets[1].host,
            crate::sockets::SocketHost::Name("sftp.example.com".to_owned())
        );
        assert!(manifest.permissions.sockets[1].is_hostname());
    }

    #[test]
    fn malformed_socket_rules_are_manifest_errors() {
        for bad in [
            "*.example.com:22",
            "example.com",
            "example.com:0",
            "example.com:65536",
            "example.com:abc",
            ":22",
            "",
            "  ",
            "[::1:22",
            "https://example.com:22",
        ] {
            let text = format!(
                "{}[permissions]\nsockets = [\"127.0.0.1:22\", {bad:?}]\n",
                manifest_text("demo", "0.2", "\"fs\"")
            );
            let error = PluginManifest::from_toml_str(&text)
                .err()
                .unwrap_or_else(|| panic!("{bad:?} should be rejected"));
            match &error {
                HostError::Manifest(message) => {
                    assert!(message.contains("permissions.sockets[1]"), "{message}");
                    assert!(message.contains(bad), "{message}");
                }
                other => panic!("expected manifest error for {bad:?}, got {other:?}"),
            }
        }

        let wrong_type = format!(
            "{}[permissions]\nsockets = \"127.0.0.1:22\"\n",
            manifest_text("demo", "0.2", "\"fs\"")
        );
        assert!(matches!(
            PluginManifest::from_toml_str(&wrong_type),
            Err(HostError::Manifest(_))
        ));

        // `sockets` on a non-fs plugin is still validated, not silently ignored.
        let content_plugin = format!(
            "{}[permissions]\nsockets = [\"*.example.com:22\"]\n",
            manifest_text("demo", "0.2", "\"content\"")
        );
        assert!(matches!(
            PluginManifest::from_toml_str(&content_plugin),
            Err(HostError::Manifest(_))
        ));
    }

    #[test]
    fn id_must_be_lowercase_alphanumeric_or_underscore_and_at_most_32_chars() {
        for good in [
            "a",
            "linecount",
            "a_b_9",
            "a1234567890123456789012345678901",
        ] {
            let text = manifest_text(good, "0.2", "\"content\"");
            assert!(
                PluginManifest::from_toml_str(&text).is_ok(),
                "expected {good:?} to be a valid id"
            );
        }
        for bad in [
            "",
            "LineCount",
            "line-count",
            "line count",
            "line.count",
            "line/count",
            "é",
            "a12345678901234567890123456789012",
        ] {
            let text = manifest_text(bad, "0.2", "\"content\"");
            let error = PluginManifest::from_toml_str(&text).expect_err("invalid id");
            assert!(
                matches!(error, HostError::Manifest(_)),
                "unexpected error for {bad:?}: {error}"
            );
        }
    }

    #[test]
    fn api_must_target_0_2() {
        for good in ["0.2", "0.2.0", "0.2.1", "0.2.99"] {
            let text = manifest_text("demo", good, "\"content\"");
            assert!(
                PluginManifest::from_toml_str(&text).is_ok(),
                "expected api {good:?} to be accepted"
            );
        }
        for bad in ["", "0.1", "0.1.9", "0.20", "0.3", "1.0", "0.2x", "v0.2"] {
            let text = manifest_text("demo", bad, "\"content\"");
            assert!(
                matches!(
                    PluginManifest::from_toml_str(&text),
                    Err(HostError::Manifest(_))
                ),
                "expected api {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn kinds_must_be_non_empty_and_known() {
        for good in [
            "\"content\"",
            "\"viewer\"",
            "\"fs\"",
            "\"content\", \"viewer\", \"fs\"",
        ] {
            let text = manifest_text("demo", "0.2", good);
            assert!(PluginManifest::from_toml_str(&text).is_ok());
        }
        for bad in [
            "",
            "\"preview\"",
            "\"content\", \"decorations\"",
            "\"Content\"",
        ] {
            let text = manifest_text("demo", "0.2", bad);
            assert!(
                matches!(
                    PluginManifest::from_toml_str(&text),
                    Err(HostError::Manifest(_))
                ),
                "expected kinds [{bad}] to be rejected"
            );
        }
    }

    #[test]
    fn malformed_toml_and_missing_sections_are_manifest_errors() {
        for bad in [
            "",
            "not toml at all [[[",
            "[content]\ndetect = 'x'\n",
            "[plugin]\nid = \"demo\"\n",
        ] {
            let error = PluginManifest::from_toml_str(bad).expect_err("invalid manifest");
            assert!(matches!(error, HostError::Manifest(_)), "{error:?}");
        }
    }

    #[test]
    fn empty_detect_is_treated_as_absent() {
        let text = format!(
            "{}[content]\ndetect = \"   \"\n",
            manifest_text("demo", "0.2", "\"content\"")
        );
        let manifest = PluginManifest::from_toml_str(&text).expect("manifest");
        assert_eq!(manifest.content.detect, None);
    }

    #[test]
    fn load_accepts_a_file_or_a_directory() {
        let dir = crate::test_support::TempDir::new();
        let main = dir.path().join("plugin.toml");
        std::fs::write(&main, manifest_text("fromdir", "0.2", "\"content\"")).expect("write");
        let from_file = PluginManifest::load(&main).expect("load file");
        let from_dir = PluginManifest::load(dir.path()).expect("load dir");
        assert_eq!(from_file.id, "fromdir");
        assert_eq!(from_file, from_dir);
    }

    #[test]
    fn load_reports_io_and_manifest_errors() {
        let dir = crate::test_support::TempDir::new();
        let missing = PluginManifest::load(&dir.path().join("nope.toml")).expect_err("missing");
        assert!(matches!(missing, HostError::Io(_)), "{missing:?}");

        let bad = dir.path().join("plugin.toml");
        std::fs::write(&bad, "[plugin]\nid = \"BAD ID\"\n").expect("write");
        let error = PluginManifest::load(&bad).expect_err("bad manifest");
        match &error {
            HostError::Manifest(message) => {
                assert!(message.contains("plugin.toml"), "{message}");
            }
            other => panic!("expected manifest error, got {other:?}"),
        }
    }
    #[test]
    fn viewer_use_in_defaults_to_viewer_only_and_honours_the_list() {
        let base = manifest_text("demo", "0.2", "\"viewer\"");
        let default = PluginManifest::from_toml_str(&base).expect("viewer manifest");
        assert!(default.viewer.allows("viewer"));
        assert!(!default.viewer.allows("thumbnail"));
        assert!(!default.viewer.allows("quick_view"));

        let listed = format!("{base}[viewer]\nuse_in = [\"Quick_View\", \"thumbnail\"]\n");
        let manifest = PluginManifest::from_toml_str(&listed).expect("viewer manifest with use_in");
        assert_eq!(
            manifest.viewer.use_in,
            vec!["Quick_View".to_owned(), "thumbnail".to_owned()]
        );
        assert!(!manifest.viewer.allows("viewer"), "not listed for F3");
        assert!(manifest.viewer.allows("quick_view"));
        assert!(manifest.viewer.allows("thumbnail"));
    }
}
