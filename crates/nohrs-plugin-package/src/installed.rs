//! The installed-plugin registry: `installed.toml` beside the plugin
//! directories it describes.
//!
//! `noh plugin install` and the Settings page's package installer record one
//! `[[plugin]]` entry per package they unpack; `noh plugin list`, `update`,
//! `rollback` and `uninstall` read the same file. The registry lives at
//! [`installed_registry_path`]: `<install root>/installed.toml`, where the
//! default install root is `<config dir>/plugins/wasm` — so the default file
//! is `<config dir>/plugins/wasm/installed.toml`, and `--install-dir DIR`
//! puts it at `DIR/installed.toml` beside the installed plugin folders.
//!
//! # Format (version 1)
//!
//! ```toml
//! version = 1
//!
//! [[plugin]]
//! id = "linecount"
//! version = "0.1.0"
//! source = "D:\\packages\\linecount-0.1.0.lfp"
//! sha256 = "<64 lowercase hex: SHA-256 of the .lfp file>"
//! signature = "trusted"           # trusted | untrusted | checksums-only | unsigned
//! fingerprint = "<64 lowercase hex>"   # when signed
//! signer = "BoBO"                      # when trusted
//! installed_at = 1767...               # unix seconds
//! install_dir = "D:\\...\\plugins\\wasm\\linecount"
//! previous = { version = "0.0.9", sha256 = "<64 hex>", source = "D:\\...", backup_dir = "linecount.prev" }
//! ```
//!
//! `source` is where the package came from: an absolute `.lfp` path (local
//! file, or the package a repository resolved to), the `https://` URL it was
//! downloaded from, or `settings:<absolute path>` for packages installed from
//! the Settings page. `noh plugin update` re-reads that source when `--from`
//! is not given.
//! `sha256` identifies the package file that was installed (so a later
//! `--from FILE` can be compared by eye); it is not a hash of the unpacked
//! directory. `signature` is the publisher-trust state at install time:
//! `trusted` (valid signature from a key in [`TrustStore`]), `untrusted`
//! (valid signature, key not trusted), `checksums-only` (checksums, no
//! signature) or `unsigned` (legacy package without `META-INF/`).
//!
//! `previous` is present only after `noh plugin update`; it names the backup
//! folder `<install root>/<id>.prev` and the metadata of the version that was
//! replaced, so `noh plugin rollback` can restore it. Only one backup is kept.
//! [`PreviousInstall`] also carries the replaced version's signature fields as
//! optional keys (`signature`, `fingerprint`, `signer`), written by `update`
//! and restored by `rollback`.
//!
//! A missing file is an empty registry. A file that exists but cannot be
//! parsed, carries another version, or fails validation is an error: callers
//! refuse to list, install, update, roll back or uninstall rather than guess
//! (a corrupt registry never turns into "no managed plugins").
//!
//! Writes are atomic: the new text is written to a temporary file beside
//! `installed.toml` and renamed over it only when complete. The file holds
//! metadata only; plugin payloads and `plugins.toml` stay where they were.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::checksum::sha256_hex;
use crate::{PackageError, TrustStatus, short_fingerprint};

/// File name of the installed-plugin registry inside an install root.
pub const INSTALLED_REGISTRY_FILE: &str = "installed.toml";

/// Version of the registry format this crate reads and writes.
pub const INSTALLED_REGISTRY_VERSION: u32 = 1;

/// Header comment written above every registry file.
const REGISTRY_HEADER: &str = "\
# LumaFiles installed plugin registry.
# Managed by `noh plugin install`, `update`, `rollback` and `uninstall`, and
# by the Settings page's package installer. Lives beside the installed plugin
# directories: <config>/plugins/wasm/installed.toml by default, or
# <install-dir>/installed.toml when --install-dir is used.
";

/// Path of the installed-plugin registry for `install_root`:
/// `<install_root>/installed.toml`.
///
/// The default install root is `<config dir>/plugins/wasm`, so the default
/// registry is `<config dir>/plugins/wasm/installed.toml`.
pub fn installed_registry_path(install_root: &Path) -> PathBuf {
    install_root.join(INSTALLED_REGISTRY_FILE)
}

/// Whether `id` is a valid plugin id and therefore a safe single directory
/// name under an install root: 1 to 32 characters from `[a-z0-9_]`.
pub fn is_valid_plugin_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// The single rollback backup directory for `id` under `install_root`:
/// `<install_root>/<id>.prev`. `None` when `id` is not a valid plugin id.
pub fn backup_dir(install_root: &Path, id: &str) -> Option<PathBuf> {
    is_valid_plugin_id(id).then(|| install_root.join(format!("{id}.prev")))
}

/// The current time as Unix seconds, saturating to 0 if the clock is before
/// the Unix epoch (or cannot be read).
pub fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Lowercase hexadecimal SHA-256 of the file at `path`, read in full.
///
/// For an `.lfp` file this is the package-file hash recorded as `sha256` in
/// the installed registry.
pub fn sha256_file(path: &Path) -> Result<String, PackageError> {
    let bytes = std::fs::read(path)
        .map_err(|error| PackageError::Io(format!("cannot read {}: {error}", path.display())))?;
    Ok(sha256_hex(&bytes))
}

/// How a package's publisher signature verified when it was installed.
///
/// Mirrors [`TrustStatus`] in a form that can be stored in `installed.toml`:
/// `trusted`, `untrusted`, `checksums-only` or `unsigned`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstalledSignature {
    /// A valid signature from a key in the trust store.
    Trusted,
    /// A valid signature from a key that was not in the trust store.
    Untrusted,
    /// Checksums are present and verified, but there is no signature.
    ChecksumsOnly,
    /// A legacy package with no `META-INF/` integrity files.
    Unsigned,
}

impl InstalledSignature {
    /// The value stored in `installed.toml`: `trusted`, `untrusted`,
    /// `checksums-only` or `unsigned`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
            Self::ChecksumsOnly => "checksums-only",
            Self::Unsigned => "unsigned",
        }
    }

    /// Classifies a package's [`TrustStatus`] for the registry.
    pub fn from_trust_status(status: &TrustStatus) -> Self {
        match status {
            TrustStatus::SignedTrusted { .. } => Self::Trusted,
            TrustStatus::SignedUntrusted { .. } => Self::Untrusted,
            TrustStatus::ChecksumsOnly => Self::ChecksumsOnly,
            TrustStatus::Unsigned => Self::Unsigned,
        }
    }

    /// Whether this status came from a signature (trusted or not).
    pub fn is_signed(self) -> bool {
        matches!(self, Self::Trusted | Self::Untrusted)
    }

    /// The signature fields [`InstalledPlugin::from_verified`] records for
    /// this status: `(status, fingerprint, signer)`.
    fn fields(status: &TrustStatus) -> (Self, Option<String>, Option<String>) {
        match status {
            TrustStatus::SignedTrusted { name, fingerprint } => {
                (Self::Trusted, Some(fingerprint.clone()), Some(name.clone()))
            }
            TrustStatus::SignedUntrusted { fingerprint } => {
                (Self::Untrusted, Some(fingerprint.clone()), None)
            }
            TrustStatus::ChecksumsOnly => (Self::ChecksumsOnly, None, None),
            TrustStatus::Unsigned => (Self::Unsigned, None, None),
        }
    }
}

/// The version an `update` replaced, kept for `noh plugin rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviousInstall {
    /// The replaced version string, as it appeared in `plugin.toml`.
    pub version: String,
    /// SHA-256 of the replaced `.lfp` package file.
    pub sha256: String,
    /// Where the replaced package came from: an absolute path, an `https://`
    /// URL, or `settings:<path>`.
    pub source: String,
    /// Backup folder name under the install root; always `<id>.prev`.
    pub backup_dir: String,
    /// The replaced package's trust state, when recorded (written by `update`).
    #[serde(default)]
    pub signature: Option<InstalledSignature>,
    /// Full fingerprint of the replaced package's signer, when it was signed.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// Trusted publisher name of the replaced package, when it was trusted.
    #[serde(default)]
    pub signer: Option<String>,
}

impl PreviousInstall {
    /// Validates the previous-version record against the owning plugin `id`.
    fn validate(&self, id: &str) -> Result<(), String> {
        if self.version.trim().is_empty() {
            return Err(String::from("version must not be empty"));
        }
        if self.source.trim().is_empty() {
            return Err(String::from("source must not be empty"));
        }
        if !is_sha256_hex(&self.sha256) {
            return Err(String::from(
                "sha256 must be 64 lowercase hexadecimal characters",
            ));
        }
        let expected = format!("{id}.prev");
        if self.backup_dir != expected {
            return Err(format!("backup_dir must be {expected:?} for plugin {id:?}"));
        }
        match self.signature {
            Some(signature) => validate_signature_fields(
                signature,
                self.fingerprint.as_deref(),
                self.signer.as_deref(),
            )?,
            None => {
                if self.fingerprint.is_some() || self.signer.is_some() {
                    return Err(String::from(
                        "fingerprint/signer recorded without a signature status",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// One installed package as recorded in `installed.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPlugin {
    /// Plugin id (also its folder name under the install root).
    pub id: String,
    /// Installed plugin version.
    pub version: String,
    /// Where the package came from: an absolute `.lfp` path, an `https://`
    /// URL it was downloaded from, or `settings:<absolute path>` for a
    /// Settings-page install.
    pub source: String,
    /// SHA-256 of the installed `.lfp` file (64 lowercase hex characters).
    pub sha256: String,
    /// Publisher-trust state at install time.
    pub signature: InstalledSignature,
    /// Full fingerprint of the signing key, when the package was signed.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// Trusted publisher name, when the package was signed by a trusted key.
    #[serde(default)]
    pub signer: Option<String>,
    /// Unix seconds when this version was installed (or rolled back to).
    pub installed_at: u64,
    /// The directory the package was unpacked into (normally
    /// `<install root>/<id>`), when recorded.
    #[serde(default)]
    pub install_dir: Option<PathBuf>,
    /// The version an `update` replaced, with its backup folder; `None` for a
    /// fresh install or after a rollback has consumed the backup.
    #[serde(default)]
    pub previous: Option<PreviousInstall>,
}

impl InstalledPlugin {
    /// Builds the registry record for a package that verified and unpacked
    /// successfully.
    ///
    /// `id`, `version` and `status` come from the verified package summary,
    /// `final_dir` is the directory it was unpacked into, `source` is the
    /// recorded origin (absolute package path, `https://` URL, or
    /// `settings:<path>`),
    /// `package_sha256` is the SHA-256 of the `.lfp` file and `installed_at`
    /// is Unix seconds. The record starts with no `previous` version.
    pub fn from_verified(
        id: &str,
        version: &str,
        status: &TrustStatus,
        final_dir: &Path,
        source: impl Into<String>,
        package_sha256: impl Into<String>,
        installed_at: u64,
    ) -> Self {
        let (signature, fingerprint, signer) = InstalledSignature::fields(status);
        Self {
            id: id.to_owned(),
            version: version.to_owned(),
            source: source.into(),
            sha256: package_sha256.into(),
            signature,
            fingerprint,
            signer,
            installed_at,
            install_dir: Some(final_dir.to_path_buf()),
            previous: None,
        }
    }

    /// Validates every field, including the signature fields' consistency and
    /// the backup folder name (which must be `<id>.prev`, a plain folder name
    /// inside the install root).
    fn validate(&self) -> Result<(), String> {
        if !is_valid_plugin_id(&self.id) {
            return Err(format!("id {:?} must match [a-z0-9_]{{1,32}}", self.id));
        }
        if self.version.trim().is_empty() {
            return Err(String::from("version must not be empty"));
        }
        if self.source.trim().is_empty() {
            return Err(String::from("source must not be empty"));
        }
        if !is_sha256_hex(&self.sha256) {
            return Err(String::from(
                "sha256 must be 64 lowercase hexadecimal characters",
            ));
        }
        validate_signature_fields(
            self.signature,
            self.fingerprint.as_deref(),
            self.signer.as_deref(),
        )?;
        if let Some(dir) = &self.install_dir
            && dir.as_os_str().is_empty()
        {
            return Err(String::from("install_dir must not be empty when present"));
        }
        if let Some(previous) = &self.previous {
            previous
                .validate(&self.id)
                .map_err(|why| format!("previous: {why}"))?;
        }
        Ok(())
    }
}

/// The contents of `installed.toml`: every package the Settings page or
/// `noh plugin install` / `update` / `rollback` manages in one install root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRegistry {
    /// Registry format version; always [`INSTALLED_REGISTRY_VERSION`] when
    /// written by this crate.
    pub version: u32,
    /// Managed plugins, in the order they were first recorded; `upsert`
    /// replaces an existing id in place.
    plugins: Vec<InstalledPlugin>,
}

impl Default for InstalledRegistry {
    fn default() -> Self {
        Self {
            version: INSTALLED_REGISTRY_VERSION,
            plugins: Vec::new(),
        }
    }
}

/// What went wrong while reading a registry's text, before it is given a path
/// context.
enum RegistryProblem {
    Malformed(String),
    UnsupportedVersion(u32),
    Invalid(String),
}

impl RegistryProblem {
    fn with_subject(self, subject: &str) -> String {
        match self {
            Self::Malformed(detail) => format!("{subject} is malformed: {detail}"),
            Self::UnsupportedVersion(version) => format!(
                "{subject} has unsupported version {version} (this build reads version {INSTALLED_REGISTRY_VERSION})"
            ),
            Self::Invalid(detail) => format!("{subject} is invalid: {detail}"),
        }
    }
}

impl InstalledRegistry {
    /// An empty registry at the current format version.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads `<install_root>/installed.toml`.
    ///
    /// A missing file is an empty registry. An unreadable file, malformed
    /// TOML, another format version or an invalid entry is a
    /// [`PackageError::Registry`] naming the file; the registry is never
    /// treated as empty when it exists but is broken.
    pub fn load(install_root: &Path) -> Result<Self, PackageError> {
        Self::load_from(&installed_registry_path(install_root))
    }

    /// Loads the registry at `path` (see [`Self::load`]).
    pub fn load_from(path: &Path) -> Result<Self, PackageError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(PackageError::Registry(format!(
                    "cannot read installed registry {}: {error}",
                    path.display()
                )));
            }
        };
        Self::parse_text(&text).map_err(|problem| {
            PackageError::Registry(
                problem.with_subject(&format!("installed registry {}", path.display())),
            )
        })
    }

    /// Parses and validates registry TOML without touching the filesystem.
    pub fn from_toml_str(text: &str) -> Result<Self, PackageError> {
        Self::parse_text(text)
            .map_err(|problem| PackageError::Registry(problem.with_subject("installed registry")))
    }

    /// Parses the file shape, checks the format version, then validates every
    /// entry and rejects duplicate ids.
    fn parse_text(text: &str) -> Result<Self, RegistryProblem> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RegistryFile {
            version: u32,
            #[serde(default, rename = "plugin")]
            plugins: Vec<InstalledPlugin>,
        }

        // Check the format version before deserialising the entries: a file
        // from a newer build may spell its tables differently, and should be
        // reported as an unsupported version rather than as a malformed v1
        // registry.
        let table: toml::Table =
            toml::from_str(text).map_err(|error| RegistryProblem::Malformed(error.to_string()))?;
        if let Some(version) = table.get("version").and_then(toml::Value::as_integer)
            && version != i64::from(INSTALLED_REGISTRY_VERSION)
        {
            return Err(RegistryProblem::UnsupportedVersion(
                u32::try_from(version).unwrap_or(u32::MAX),
            ));
        }
        let raw: RegistryFile =
            toml::from_str(text).map_err(|error| RegistryProblem::Malformed(error.to_string()))?;
        if raw.version != INSTALLED_REGISTRY_VERSION {
            return Err(RegistryProblem::UnsupportedVersion(raw.version));
        }
        let registry = Self {
            version: raw.version,
            plugins: raw.plugins,
        };
        registry.validate().map_err(RegistryProblem::Invalid)?;
        Ok(registry)
    }

    /// Validates the version, every plugin entry and id uniqueness.
    fn validate(&self) -> Result<(), String> {
        if self.version != INSTALLED_REGISTRY_VERSION {
            return Err(format!(
                "unsupported version {} (this build writes version {INSTALLED_REGISTRY_VERSION})",
                self.version
            ));
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for plugin in &self.plugins {
            plugin
                .validate()
                .map_err(|why| format!("plugin {:?}: {why}", plugin.id))?;
            if !seen.insert(plugin.id.as_str()) {
                return Err(format!("duplicate plugin id {:?}", plugin.id));
            }
        }
        Ok(())
    }

    /// Renders the registry as the TOML text written to `installed.toml`,
    /// after validating it. Entries are written in order; `previous` is an
    /// inline table on the plugin's own line.
    pub fn to_toml_string(&self) -> Result<String, PackageError> {
        self.validate().map_err(|why| {
            PackageError::Registry(format!("installed registry is invalid: {why}"))
        })?;
        let mut text = String::from(REGISTRY_HEADER);
        text.push_str(&format!("version = {}\n", self.version));
        for plugin in &self.plugins {
            text.push_str("\n[[plugin]]\n");
            text.push_str(&format!("id = {}\n", toml_string(&plugin.id)));
            text.push_str(&format!("version = {}\n", toml_string(&plugin.version)));
            text.push_str(&format!("source = {}\n", toml_string(&plugin.source)));
            text.push_str(&format!("sha256 = {}\n", toml_string(&plugin.sha256)));
            text.push_str(&format!(
                "signature = {}\n",
                toml_string(plugin.signature.as_str())
            ));
            if let Some(fingerprint) = &plugin.fingerprint {
                text.push_str(&format!("fingerprint = {}\n", toml_string(fingerprint)));
            }
            if let Some(signer) = &plugin.signer {
                text.push_str(&format!("signer = {}\n", toml_string(signer)));
            }
            text.push_str(&format!("installed_at = {}\n", plugin.installed_at));
            if let Some(dir) = &plugin.install_dir {
                text.push_str(&format!(
                    "install_dir = {}\n",
                    toml_string(&dir.to_string_lossy())
                ));
            }
            if let Some(previous) = &plugin.previous {
                let mut fields = vec![
                    format!("version = {}", toml_string(&previous.version)),
                    format!("sha256 = {}", toml_string(&previous.sha256)),
                    format!("source = {}", toml_string(&previous.source)),
                    format!("backup_dir = {}", toml_string(&previous.backup_dir)),
                ];
                if let Some(signature) = previous.signature {
                    fields.push(format!("signature = {}", toml_string(signature.as_str())));
                    if let Some(fingerprint) = &previous.fingerprint {
                        fields.push(format!("fingerprint = {}", toml_string(fingerprint)));
                    }
                    if let Some(signer) = &previous.signer {
                        fields.push(format!("signer = {}", toml_string(signer)));
                    }
                }
                text.push_str(&format!("previous = {{ {} }}\n", fields.join(", ")));
            }
        }
        Ok(text)
    }

    /// Writes `<install_root>/installed.toml` atomically: the rendered text
    /// goes to a temporary file beside the destination and is renamed over it
    /// only after the write succeeds. Parent directories are created.
    pub fn save(&self, install_root: &Path) -> Result<(), PackageError> {
        self.save_to(&installed_registry_path(install_root))
    }

    /// Writes the registry to `path` atomically (see [`Self::save`]).
    pub fn save_to(&self, path: &Path) -> Result<(), PackageError> {
        let text = self.to_toml_string().map_err(|error| match error {
            PackageError::Registry(detail) => {
                PackageError::Registry(format!("cannot write {}: {detail}", path.display()))
            }
            other => other,
        })?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                PackageError::Registry(format!(
                    "cannot create {} for installed registry: {error}",
                    parent.display()
                ))
            })?;
        }
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".tmp-{}", unique_suffix()));
        let temporary = PathBuf::from(temporary);
        if let Err(error) = std::fs::write(&temporary, text) {
            let _ = std::fs::remove_file(&temporary);
            return Err(PackageError::Registry(format!(
                "cannot write installed registry {}: {error}",
                path.display()
            )));
        }
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(PackageError::Registry(format!(
                "cannot write installed registry {}: {error}",
                path.display()
            )));
        }
        Ok(())
    }

    /// The managed plugins, in registry order.
    pub fn plugins(&self) -> &[InstalledPlugin] {
        &self.plugins
    }

    /// The metadata for `id`, when it is a managed plugin.
    pub fn get(&self, id: &str) -> Option<&InstalledPlugin> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }

    /// Whether no plugin is recorded.
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// How many plugins are recorded.
    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    /// Records `plugin`, replacing an existing entry with the same id in
    /// place (keeping its position) or appending a new one. Returns the
    /// replaced entry, if any.
    pub fn upsert(&mut self, plugin: InstalledPlugin) -> Option<InstalledPlugin> {
        if let Some(existing) = self
            .plugins
            .iter_mut()
            .find(|existing| existing.id == plugin.id)
        {
            Some(std::mem::replace(existing, plugin))
        } else {
            self.plugins.push(plugin);
            None
        }
    }

    /// Removes and returns the metadata for `id`, if it was recorded.
    pub fn remove(&mut self, id: &str) -> Option<InstalledPlugin> {
        let index = self.plugins.iter().position(|plugin| plugin.id == id)?;
        Some(self.plugins.remove(index))
    }
}

/// Whether `value` is exactly 64 lowercase hexadecimal characters.
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Validates the optional signer fields against the recorded signature state.
fn validate_signature_fields(
    signature: InstalledSignature,
    fingerprint: Option<&str>,
    signer: Option<&str>,
) -> Result<(), String> {
    match signature {
        InstalledSignature::Trusted => {
            let Some(fingerprint) = fingerprint else {
                return Err(String::from("signature \"trusted\" needs a fingerprint"));
            };
            if !is_sha256_hex(fingerprint) {
                return Err(String::from(
                    "fingerprint must be 64 lowercase hexadecimal characters",
                ));
            }
            match signer {
                Some(name) if !name.trim().is_empty() => Ok(()),
                _ => Err(String::from(
                    "signature \"trusted\" needs a non-empty signer name",
                )),
            }
        }
        InstalledSignature::Untrusted => {
            let Some(fingerprint) = fingerprint else {
                return Err(String::from("signature \"untrusted\" needs a fingerprint"));
            };
            if !is_sha256_hex(fingerprint) {
                return Err(String::from(
                    "fingerprint must be 64 lowercase hexadecimal characters",
                ));
            }
            if signer.is_some() {
                return Err(String::from(
                    "signature \"untrusted\" must not carry a trusted signer name",
                ));
            }
            Ok(())
        }
        InstalledSignature::ChecksumsOnly | InstalledSignature::Unsigned => {
            if fingerprint.is_some() || signer.is_some() {
                return Err(format!(
                    "signature \"{}\" must not carry a fingerprint or signer",
                    signature.as_str()
                ));
            }
            Ok(())
        }
    }
}

/// Renders a TOML basic string using the `toml` crate's own escaping.
fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

/// A short unique suffix for temporary file names: process id and the
/// current time in nanoseconds.
fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// The user-facing trust phrase for a recorded signature: the same wording
/// the Settings page uses, shortened to `signature` line length by callers.
/// Kept here so `list` and `rollback` describe recorded metadata identically.
pub fn describe_recorded_signature(plugin: &InstalledPlugin) -> String {
    match plugin.signature {
        InstalledSignature::Trusted => {
            let signer = plugin.signer.as_deref().unwrap_or("?");
            let fingerprint = plugin
                .fingerprint
                .as_deref()
                .map(short_fingerprint)
                .unwrap_or("?");
            format!("trusted \"{signer}\" ({fingerprint})")
        }
        InstalledSignature::Untrusted => {
            let fingerprint = plugin
                .fingerprint
                .as_deref()
                .map(short_fingerprint)
                .unwrap_or("?");
            format!("untrusted ({fingerprint})")
        }
        InstalledSignature::ChecksumsOnly => {
            String::from("checksums-only (publisher not verified)")
        }
        InstalledSignature::Unsigned => String::from("unsigned (no checksums)"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::{SigningKey, TrustStore};

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// A fresh scratch directory under `target/verify/` (the system temp
    /// directory is not always writable from the test sandbox).
    fn scratch(name: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join(format!(
                "plugin-package-installed-{name}-{}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn record(id: &str, version: &str, signature: InstalledSignature) -> InstalledPlugin {
        let (fingerprint, signer) = match signature {
            InstalledSignature::Trusted => (Some(FP.to_owned()), Some("BoBO".to_owned())),
            InstalledSignature::Untrusted => (Some(FP.to_owned()), None),
            InstalledSignature::ChecksumsOnly | InstalledSignature::Unsigned => (None, None),
        };
        InstalledPlugin {
            id: id.to_owned(),
            version: version.to_owned(),
            source: format!(r"D:\packages\{id}-{version}.lfp"),
            sha256: SHA_A.to_owned(),
            signature,
            fingerprint,
            signer,
            installed_at: 1_767_000_000,
            install_dir: Some(PathBuf::from(format!(r"D:\config\plugins\wasm\{id}"))),
            previous: None,
        }
    }

    #[test]
    fn a_missing_registry_is_empty_and_roundtrips_every_field() {
        let tmp = scratch("roundtrip");
        let root = tmp.join("plugins").join("wasm");
        assert_eq!(
            InstalledRegistry::load(&root).unwrap(),
            InstalledRegistry::new()
        );

        let mut registry = InstalledRegistry::new();
        let mut linecount = record("linecount", "0.2.0", InstalledSignature::Trusted);
        linecount.source = r"D:\packages\with space\linecount-0.2.0.lfp".to_owned();
        linecount.previous = Some(PreviousInstall {
            version: "0.1.0".to_owned(),
            sha256: SHA_B.to_owned(),
            source: r"D:\packages\linecount-0.1.0.lfp".to_owned(),
            backup_dir: "linecount.prev".to_owned(),
            signature: Some(InstalledSignature::ChecksumsOnly),
            fingerprint: None,
            signer: None,
        });
        registry.upsert(linecount.clone());
        registry.upsert(record("other", "1.0.0", InstalledSignature::Unsigned));
        registry.save(&root).unwrap();

        let path = installed_registry_path(&root);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 1"), "{text}");
        assert!(text.contains("[[plugin]]"), "{text}");
        assert!(text.contains("signature = \"trusted\""), "{text}");
        assert!(text.contains("fingerprint = \"0123"), "{text}");
        assert!(text.contains("signer = \"BoBO\""), "{text}");
        assert!(text.contains("previous = { version = \"0.1.0\""), "{text}");
        assert!(text.contains("backup_dir = \"linecount.prev\""), "{text}");
        assert!(text.contains("signature = \"checksums-only\""), "{text}");
        // The TOML value is a literal or basic string; either way it loads back
        // to the exact Windows path (with backslashes, not escape sequences).
        assert!(
            text.contains(r"source = 'D:\packages\with space\linecount-0.2.0.lfp'")
                || text.contains(r#"source = "D:\\packages\\with space\\linecount-0.2.0.lfp""#),
            "{text}"
        );

        let loaded = InstalledRegistry::load(&root).unwrap();
        assert_eq!(loaded, registry);
        assert_eq!(loaded.get("linecount"), Some(&linecount));
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.plugins()[0].id, "linecount");
        assert_eq!(loaded.plugins()[1].id, "other");

        // Saving leaves no temporary file behind.
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["installed.toml".to_owned()]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn all_signature_states_roundtrip_and_recorded_signature_matches() {
        let mut registry = InstalledRegistry::new();
        for (id, signature) in [
            ("trusted_one", InstalledSignature::Trusted),
            ("untrusted_one", InstalledSignature::Untrusted),
            ("checksums_one", InstalledSignature::ChecksumsOnly),
            ("unsigned_one", InstalledSignature::Unsigned),
        ] {
            registry.upsert(record(id, "1.0.0", signature));
        }
        let text = registry.to_toml_string().unwrap();
        let loaded = InstalledRegistry::from_toml_str(&text).unwrap();
        assert_eq!(loaded, registry);
        let descriptions: Vec<String> = loaded
            .plugins()
            .iter()
            .map(describe_recorded_signature)
            .collect();
        assert_eq!(descriptions[0], "trusted \"BoBO\" (0123456789abcdef)");
        assert_eq!(descriptions[1], "untrusted (0123456789abcdef)");
        assert_eq!(descriptions[2], "checksums-only (publisher not verified)");
        assert_eq!(descriptions[3], "unsigned (no checksums)");
    }

    #[test]
    fn a_fresh_record_maps_every_trust_status() {
        let dir = PathBuf::from(r"D:\config\plugins\wasm\demo");
        let checksums = record("demo", "1.0.0", InstalledSignature::ChecksumsOnly);
        let legacy = record("demo", "1.0.0", InstalledSignature::Unsigned);
        let untrusted = record("demo", "1.0.0", InstalledSignature::Untrusted);
        let trusted = record("demo", "1.0.0", InstalledSignature::Trusted);

        let make = |status: &TrustStatus| {
            InstalledPlugin::from_verified(
                "demo",
                "1.0.0",
                status,
                &dir,
                r"D:\packages\demo-1.0.0.lfp",
                SHA_A,
                1_767_000_000,
            )
        };
        assert_eq!(make(&TrustStatus::ChecksumsOnly), checksums);
        assert_eq!(make(&TrustStatus::Unsigned), legacy);
        assert_eq!(
            make(&TrustStatus::SignedUntrusted {
                fingerprint: FP.to_owned()
            }),
            untrusted
        );
        assert_eq!(
            make(&TrustStatus::SignedTrusted {
                name: "BoBO".to_owned(),
                fingerprint: FP.to_owned()
            }),
            trusted
        );
        assert!(trusted.signature.is_signed());
        assert!(!checksums.signature.is_signed());
        assert_eq!(trusted.install_dir.as_deref(), Some(dir.as_path()));
        assert!(trusted.previous.is_none());

        // The real TrustStore classification lands in the same fields.
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let mut store = TrustStore::default();
        store.trust("BoBO", &public);
        let status = TrustStatus::signed(&public, &store);
        let fresh = InstalledPlugin::from_verified(
            "demo",
            "1.0.0",
            &status,
            &dir,
            r"D:\packages\demo-1.0.0.lfp",
            SHA_A,
            1_767_000_000,
        );
        assert_eq!(fresh.signature, InstalledSignature::Trusted);
        assert_eq!(fresh.fingerprint.as_deref(), Some(public.fingerprint()));
        assert_eq!(fresh.signer.as_deref(), Some("BoBO"));
        assert_eq!(fresh.sha256, SHA_A);
        assert!(fresh.validate().is_ok());
    }

    #[test]
    fn upsert_replaces_in_place_and_remove_preserves_order() {
        let mut registry = InstalledRegistry::new();
        registry.upsert(record("alpha", "1.0.0", InstalledSignature::ChecksumsOnly));
        registry.upsert(record("beta", "1.0.0", InstalledSignature::ChecksumsOnly));
        registry.upsert(record("gamma", "1.0.0", InstalledSignature::ChecksumsOnly));

        let replacement = record("beta", "2.0.0", InstalledSignature::Trusted);
        let replaced = registry.upsert(replacement.clone());
        assert_eq!(
            replaced,
            Some(record("beta", "1.0.0", InstalledSignature::ChecksumsOnly))
        );
        let ids: Vec<&str> = registry.plugins().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta", "gamma"]);
        assert_eq!(registry.get("beta"), Some(&replacement));

        let removed = registry.remove("beta");
        assert_eq!(removed, Some(replacement));
        assert_eq!(registry.remove("beta"), None);
        let ids: Vec<&str> = registry.plugins().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "gamma"]);
        assert_eq!(registry.len(), 2);
        assert!(!registry.is_empty());
    }

    #[test]
    fn a_corrupt_registry_is_an_error_not_an_empty_one() {
        let tmp = scratch("corrupt");
        let root = tmp.join("wasm");
        let path = installed_registry_path(&root);
        std::fs::create_dir_all(&root).unwrap();

        let cases: Vec<(&str, &str)> = vec![
            ("not toml = = =", "is malformed"),
            ("version = 2\n", "unsupported version 2"),
            ("version = 1\n[[plugin]\n", "is malformed"),
            ("version = 1\n[[plugin]]\nid = 5\n", "is malformed"),
            ("version = 1\nfoo = 1\n", "is malformed"),
            (
                "version = 1\n[[plugin]]\nid = \"../evil\"\nversion = \"1\"\nsource = \"x\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nsignature = \"unsigned\"\ninstalled_at = 1\n",
                "is invalid",
            ),
            (
                "version = 1\n[[plugin]]\nid = \"demo\"\nversion = \"1\"\nsource = \"x\"\nsha256 = \"abc\"\nsignature = \"unsigned\"\ninstalled_at = 1\n",
                "sha256",
            ),
            (
                "version = 1\n[[plugin]]\nid = \"demo\"\nversion = \"1\"\nsource = \"x\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nsignature = \"trusted\"\ninstalled_at = 1\n",
                "needs a fingerprint",
            ),
            (
                "version = 1\n[[plugin]]\nid = \"demo\"\nversion = \"1\"\nsource = \"x\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nsignature = \"unsigned\"\nfingerprint = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\ninstalled_at = 1\n",
                "must not carry",
            ),
            (
                "version = 1\n[[plugin]]\nid = \"demo\"\nversion = \"1\"\nsource = \"x\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nsignature = \"checksums-only\"\ninstalled_at = 1\n[[plugin]]\nid = \"demo\"\nversion = \"0002\"\nsource = \"x\"\nsha256 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\nsignature = \"unsigned\"\ninstalled_at = 1\n",
                "duplicate plugin id",
            ),
        ];
        for (text, expected) in cases {
            std::fs::write(&path, text).unwrap();
            let error = InstalledRegistry::load(&root).unwrap_err().to_string();
            assert!(error.contains("installed registry"), "{error}");
            assert!(error.contains(expected), "{expected:?} not in {error:?}");
            assert!(error.contains("installed.toml"), "{error}");
        }
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_previous_backup_must_be_a_plain_folder_beside_the_plugin() {
        let mut registry = InstalledRegistry::new();
        let mut plugin = record("demo", "2.0.0", InstalledSignature::Trusted);
        plugin.previous = Some(PreviousInstall {
            version: "1.0.0".to_owned(),
            sha256: SHA_B.to_owned(),
            source: r"D:\demo-1.0.0.lfp".to_owned(),
            backup_dir: "../outside".to_owned(),
            signature: Some(InstalledSignature::ChecksumsOnly),
            fingerprint: None,
            signer: None,
        });
        registry.upsert(plugin);
        let text = registry.to_toml_string().unwrap_err().to_string();
        assert!(text.contains("backup_dir"), "{text}");

        // A previous record without signature fields is still valid TOML and
        // validates; rollback treats its signature as unrecorded (checksums only).
        let legacy_previous = r#"
version = 1
[[plugin]]
id = "demo"
version = "2.0.0"
source = "D:\\demo-2.0.0.lfp"
sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
signature = "untrusted"
fingerprint = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
installed_at = 10
install_dir = "D:\\cfg\\plugins\\wasm\\demo"
previous = { version = "1.0.0", sha256 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", source = "D:\\demo-1.0.0.lfp", backup_dir = "demo.prev" }
"#;
        let parsed = InstalledRegistry::from_toml_str(legacy_previous).unwrap();
        let previous = parsed.get("demo").unwrap().previous.as_ref().unwrap();
        assert_eq!(previous.backup_dir, "demo.prev");
        assert_eq!(previous.signature, None);
        assert_eq!(previous.fingerprint, None);

        // A backslash or nested path in backup_dir is rejected as well.
        for bad in [r"sub\demo.prev", r"D:\demo.prev", "demo.prev/", ".", ".."] {
            let mut registry = InstalledRegistry::new();
            let mut plugin = record("demo", "2.0.0", InstalledSignature::ChecksumsOnly);
            plugin.previous = Some(PreviousInstall {
                version: "1.0.0".to_owned(),
                sha256: SHA_B.to_owned(),
                source: r"D:\demo-1.0.0.lfp".to_owned(),
                backup_dir: bad.to_owned(),
                signature: None,
                fingerprint: None,
                signer: None,
            });
            registry.upsert(plugin);
            assert!(registry.to_toml_string().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn save_validates_before_writing_and_leaves_the_old_file_on_error() {
        let tmp = scratch("save");
        let path = tmp.join("nested").join("installed.toml");
        let mut registry = InstalledRegistry::new();
        registry.upsert(record("demo", "1.0.0", InstalledSignature::ChecksumsOnly));
        registry.save_to(&path).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let mut bad = registry.clone();
        let mut invalid = record("demo", "2.0.0", InstalledSignature::Unsigned);
        invalid.sha256 = "not-a-sha".to_owned();
        bad.upsert(invalid);
        let error = bad.save_to(&path).unwrap_err().to_string();
        assert!(error.contains("sha256"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["installed.toml".to_owned()]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ids_backup_names_and_hashes_follow_the_documented_rules() {
        for good in ["a", "linecount", "demo_2", &"a".repeat(32)] {
            assert!(is_valid_plugin_id(good), "{good:?}");
        }
        for bad in [
            "",
            "Demo",
            "with-dash",
            "with space",
            "../evil",
            "a/b",
            r"a\b",
            "é",
            &"a".repeat(33),
        ] {
            assert!(!is_valid_plugin_id(bad), "{bad:?}");
        }
        assert_eq!(
            backup_dir(Path::new("root"), "demo"),
            Some(PathBuf::from("root").join("demo.prev"))
        );
        assert_eq!(backup_dir(Path::new("root"), "../evil"), None);
        assert!(is_sha256_hex(SHA_A));
        assert!(!is_sha256_hex(&SHA_A.to_uppercase()));
        assert!(!is_sha256_hex(&SHA_A[..63]));

        let tmp = scratch("hash");
        let file = tmp.join("package.lfp");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(sha256_file(&tmp.join("missing.lfp")).is_err());
        assert!(now_unix_seconds() > 1_700_000_000);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
