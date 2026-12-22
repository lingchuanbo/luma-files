//! Reading, verifying, writing and unpacking `.lfp` zip packages.
//!
//! The archive is read into memory once; verification and extraction always
//! use those same bytes so what was checked is exactly what is unpacked.
//! Extraction writes the payload into a hidden staging directory beside the
//! destination and swaps it in only after everything succeeded, leaving the
//! previously installed plugin untouched on any failure.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::checksum::{ChecksumEntry, render_checksum_file, verify_checksums};
use crate::keys::{PublicKey, SigningKey, verify_signature};
use crate::trust::{TrustStatus, TrustStore};
use crate::{CHECKSUMS_PATH, META_INF_DIR, PackageError, SIGNATURE_PATH, SIGNER_PATH};

/// The parts of `plugin.toml` the package layer validates and reports.
///
/// The rules mirror `nohrs_plugin_host::PluginManifest`: id `[a-z0-9_]{1,32}`,
/// non-empty name and version, API `0.2` or `0.2.*`, and a non-empty list of
/// known kinds (`content`, `viewer`, `fs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestInfo {
    /// Plugin id; also the directory name under the install root.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Plugin version string.
    pub version: String,
    /// Target plugin API (`0.2` or `0.2.*`).
    pub api: String,
    /// Declared kinds (`content`, `viewer`, `fs`).
    pub kinds: Vec<String>,
}

impl ManifestInfo {
    /// Whether the manifest declares the given kind.
    pub fn has_kind(&self, kind: &str) -> bool {
        self.kinds.iter().any(|candidate| candidate == kind)
    }
}

/// Parses and validates the `plugin.toml` text carried by a package.
pub fn parse_manifest(text: &str) -> Result<ManifestInfo, PackageError> {
    #[derive(Deserialize)]
    struct RawManifest {
        plugin: RawPlugin,
    }
    #[derive(Deserialize)]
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
    }

    let raw: RawManifest = toml::from_str(text)
        .map_err(|error| PackageError::InvalidManifest(format!("cannot parse TOML: {error}")))?;
    let plugin = raw.plugin;
    let valid_id = (1..=32).contains(&plugin.id.len())
        && plugin
            .id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if !valid_id {
        return Err(PackageError::InvalidManifest(format!(
            "`plugin.id` ({:?}) must match [a-z0-9_]{{1,32}}",
            plugin.id
        )));
    }
    if plugin.name.trim().is_empty() {
        return Err(PackageError::InvalidManifest(String::from(
            "`plugin.name` must not be empty",
        )));
    }
    if plugin.version.trim().is_empty() {
        return Err(PackageError::InvalidManifest(String::from(
            "`plugin.version` must not be empty",
        )));
    }
    if !(plugin.api == "0.2" || plugin.api.starts_with("0.2.")) {
        return Err(PackageError::InvalidManifest(format!(
            "`plugin.api` ({:?}) is not compatible with plugin API 0.2",
            plugin.api
        )));
    }
    if plugin.kinds.is_empty()
        || plugin
            .kinds
            .iter()
            .any(|kind| !matches!(kind.as_str(), "content" | "viewer" | "fs"))
    {
        let listed = if plugin.kinds.is_empty() {
            String::from("(none)")
        } else {
            plugin.kinds.join(", ")
        };
        return Err(PackageError::UnsupportedKind(listed));
    }
    Ok(ManifestInfo {
        id: plugin.id,
        name: plugin.name,
        version: plugin.version,
        api: plugin.api,
        kinds: plugin.kinds,
    })
}

/// Whether a zip entry name is a plain relative path that stays inside the
/// directory the package is unpacked into: no absolute paths, drive letters
/// or backslashes, and no empty, `.` or `..` segments. Mirrors the rules both
/// installers used before the format moved into this crate.
pub fn safe_archive_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.starts_with('\\')
        && !name.contains(':')
        && !name.contains('\\')
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// One payload file to put into a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    /// Archive name, forward-slash separated (`plugin.toml`, `component.wasm`,
    /// `README.md`, `i18n/pt.toml`, ...). Must be a safe relative name and
    /// must not start with `META-INF/`.
    pub name: String,
    /// The file's exact bytes.
    pub bytes: Vec<u8>,
}

impl PackageEntry {
    /// Creates a payload entry from a name and its bytes.
    pub fn new(name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            bytes: bytes.into(),
        }
    }
}

/// What [`write_package`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedPackage {
    /// Where the package was written.
    pub path: PathBuf,
    /// Size of the finished file in bytes.
    pub size: u64,
    /// Every archive entry, in the order the zip holds them (payload first,
    /// then the `META-INF/` files).
    pub entries: Vec<String>,
    /// The checksum entries, sorted by archive name.
    pub checksums: Vec<ChecksumEntry>,
    /// The public key of the signing key, when the package was signed.
    pub signer: Option<PublicKey>,
}

/// Writes an `.lfp` package to `out_path`.
///
/// The payload entries are validated first (safe names, no duplicates, no
/// `META-INF/`, `plugin.toml` and `component.wasm` present, manifest valid),
/// then written in the given order. `META-INF/checksums.sha256` is always
/// added; with `signing_key` the package also gets `META-INF/signature.ed25519`
/// (64 raw bytes over `b"lumafiles-lfp-v1\0" || checksums bytes`) and
/// `META-INF/signer.pub` (64 hex characters + newline).
///
/// The zip is built in a temporary file beside `out_path` and renamed into
/// place when complete, so a failed pack never leaves a truncated `.lfp`.
pub fn write_package(
    out_path: &Path,
    entries: &[PackageEntry],
    signing_key: Option<&SigningKey>,
) -> Result<PackedPackage, PackageError> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for entry in entries {
        if !safe_archive_name(&entry.name) {
            return Err(PackageError::UnsafePath(entry.name.clone()));
        }
        if entry.name.starts_with(META_INF_DIR) {
            return Err(PackageError::ReservedEntry(entry.name.clone()));
        }
        if !seen.insert(entry.name.as_str()) {
            return Err(PackageError::DuplicateEntry(entry.name.clone()));
        }
    }
    for required in ["plugin.toml", "component.wasm"] {
        if !seen.contains(required) {
            return Err(PackageError::MissingFile(required.to_owned()));
        }
    }
    let Some(manifest_entry) = entries.iter().find(|entry| entry.name == "plugin.toml") else {
        return Err(PackageError::MissingFile(String::from("plugin.toml")));
    };
    let manifest_text = std::str::from_utf8(&manifest_entry.bytes).map_err(|_| {
        PackageError::InvalidManifest(String::from("plugin.toml is not valid UTF-8"))
    })?;
    parse_manifest(manifest_text)?;

    let mut checksums: Vec<ChecksumEntry> = entries
        .iter()
        .map(|entry| ChecksumEntry::for_bytes(entry.name.clone(), &entry.bytes))
        .collect();
    checksums.sort_by(|left, right| left.name.cmp(&right.name));
    let checksum_bytes = render_checksum_file(&checksums);

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            PackageError::Io(format!("cannot create {}: {error}", parent.display()))
        })?;
    }
    let mut temporary = out_path.as_os_str().to_owned();
    temporary.push(format!(".tmp-{}", std::process::id()));
    let temporary = PathBuf::from(temporary);

    let mut archive_entries: Vec<String> = Vec::new();
    let mut signer: Option<PublicKey> = None;
    let written = (|| -> Result<(), PackageError> {
        let file = std::fs::File::create(&temporary).map_err(|error| {
            PackageError::Io(format!("cannot create {}: {error}", temporary.display()))
        })?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for entry in entries {
            zip.start_file(entry.name.clone(), options)
                .map_err(|error| {
                    PackageError::Io(format!("cannot write {}: {error}", entry.name))
                })?;
            zip.write_all(&entry.bytes).map_err(|error| {
                PackageError::Io(format!("cannot write {}: {error}", entry.name))
            })?;
            archive_entries.push(entry.name.clone());
        }
        zip.start_file(CHECKSUMS_PATH, options)
            .map_err(|error| PackageError::Io(format!("cannot write {CHECKSUMS_PATH}: {error}")))?;
        zip.write_all(&checksum_bytes)
            .map_err(|error| PackageError::Io(format!("cannot write {CHECKSUMS_PATH}: {error}")))?;
        archive_entries.push(CHECKSUMS_PATH.to_owned());
        if let Some(key) = signing_key {
            let signature = key.sign_checksums(&checksum_bytes);
            zip.start_file(SIGNATURE_PATH, options).map_err(|error| {
                PackageError::Io(format!("cannot write {SIGNATURE_PATH}: {error}"))
            })?;
            zip.write_all(&signature).map_err(|error| {
                PackageError::Io(format!("cannot write {SIGNATURE_PATH}: {error}"))
            })?;
            archive_entries.push(SIGNATURE_PATH.to_owned());
            let public = key.public_key();
            zip.start_file(SIGNER_PATH, options).map_err(|error| {
                PackageError::Io(format!("cannot write {SIGNER_PATH}: {error}"))
            })?;
            zip.write_all(format!("{}\n", public.to_hex()).as_bytes())
                .map_err(|error| {
                    PackageError::Io(format!("cannot write {SIGNER_PATH}: {error}"))
                })?;
            archive_entries.push(SIGNER_PATH.to_owned());
            signer = Some(public);
        }
        let file = zip.finish().map_err(|error| {
            PackageError::Io(format!("cannot finish {}: {error}", temporary.display()))
        })?;
        drop(file);
        rename_with_retry(&temporary, out_path).map_err(|error| {
            PackageError::Io(format!("cannot write {}: {error}", out_path.display()))
        })?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    let size = std::fs::metadata(out_path)
        .map(|meta| meta.len())
        .map_err(|error| {
            PackageError::Io(format!("cannot read {}: {error}", out_path.display()))
        })?;
    Ok(PackedPackage {
        path: out_path.to_path_buf(),
        size,
        entries: archive_entries,
        checksums,
        signer,
    })
}

/// What [`verify_package`] learned about a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageSummary {
    /// The file that was verified.
    pub path: PathBuf,
    /// The validated manifest fields.
    pub manifest: ManifestInfo,
    /// Payload entry names in archive order (never includes `META-INF/`).
    pub entries: Vec<String>,
    /// The checksum entries the package carries; empty for a legacy
    /// [`TrustStatus::Unsigned`] package.
    pub checksums: Vec<ChecksumEntry>,
    /// The embedded signer public key, when the package is signed.
    pub signer: Option<PublicKey>,
    /// Integrity and publisher trust status.
    pub status: TrustStatus,
}

/// The in-memory contents of an archive after structural checks.
struct ArchiveRead {
    /// Payload files by archive name (sorted, for deterministic unpacking).
    payload: BTreeMap<String, Vec<u8>>,
    /// Payload names in the order the zip holds them.
    payload_order: Vec<String>,
    /// Known `META-INF/` files by archive name.
    metadata: BTreeMap<String, Vec<u8>>,
}

/// Opens the zip, checks every entry name and splits payload from metadata.
fn read_archive(path: &Path) -> Result<ArchiveRead, PackageError> {
    let file = std::fs::File::open(path).map_err(|source| PackageError::Open {
        path: path.to_path_buf(),
        source,
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|source| {
        // The zip reader already refuses two files with the same name; report
        // that as the duplicate-entry error it is rather than as "not a zip".
        let duplicate = match &source {
            zip::result::ZipError::InvalidArchive(message)
                if message.starts_with("Duplicate filename:") =>
            {
                Some(message["Duplicate filename:".len()..].trim().to_owned())
            }
            _ => None,
        };
        match duplicate {
            Some(name) => PackageError::DuplicateEntry(name),
            None => PackageError::NotZip {
                path: path.to_path_buf(),
                source,
            },
        }
    })?;
    let mut payload: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut payload_order: Vec<String> = Vec::new();
    let mut metadata: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|source| PackageError::ReadEntry {
                name: format!("entry #{index}"),
                source,
            })?;
        let name = entry.name().to_owned();
        if entry.is_dir() {
            // Directory entries are not created; only their names are
            // checked, so a package cannot point one outside the stage.
            let directory = name.strip_suffix('/').unwrap_or(&name);
            if !safe_archive_name(directory) {
                return Err(PackageError::UnsafePath(name));
            }
            continue;
        }
        if !safe_archive_name(&name) {
            return Err(PackageError::UnsafePath(name));
        }
        let is_metadata = name.starts_with(META_INF_DIR);
        if is_metadata && !matches!(name.as_str(), CHECKSUMS_PATH | SIGNATURE_PATH | SIGNER_PATH) {
            return Err(PackageError::UnexpectedEntry(name));
        }
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|source| PackageError::ReadEntryIo {
                name: name.clone(),
                source,
            })?;
        if is_metadata {
            if metadata.insert(name.clone(), bytes).is_some() {
                return Err(PackageError::DuplicateEntry(name));
            }
        } else {
            if payload.contains_key(&name) {
                return Err(PackageError::DuplicateEntry(name));
            }
            payload_order.push(name.clone());
            payload.insert(name, bytes);
        }
    }
    Ok(ArchiveRead {
        payload,
        payload_order,
        metadata,
    })
}

/// Reads and fully verifies an archive, returning both the in-memory payload
/// (for [`unpack_package`]) and the public summary.
///
/// Failure precedence is deliberate: unsafe/duplicate/unexpected entry names
/// and missing or invalid required files are reported before integrity
/// metadata, so a legacy malformed package gets the same diagnosis as before.
/// For a signed package the signature over the raw checksum bytes is checked
/// first, then the checksum listing is matched against the payload.
fn analyze(path: &Path, trust: &TrustStore) -> Result<(ArchiveRead, PackageSummary), PackageError> {
    let archive = read_archive(path)?;
    for required in ["plugin.toml", "component.wasm"] {
        if !archive.payload.contains_key(required) {
            return Err(PackageError::MissingFile(required.to_owned()));
        }
    }
    let Some(manifest_bytes) = archive.payload.get("plugin.toml") else {
        return Err(PackageError::MissingFile(String::from("plugin.toml")));
    };
    let manifest_text = std::str::from_utf8(manifest_bytes).map_err(|_| {
        PackageError::InvalidManifest(String::from("plugin.toml is not valid UTF-8"))
    })?;
    let manifest = parse_manifest(manifest_text)?;

    let checksums_bytes = archive.metadata.get(CHECKSUMS_PATH);
    let signature_bytes = archive.metadata.get(SIGNATURE_PATH);
    let signer_bytes = archive.metadata.get(SIGNER_PATH);
    let (status, signer, checksums) = if let Some(checksums_bytes) = checksums_bytes {
        let signer = match (signature_bytes, signer_bytes) {
            (Some(signature), Some(public)) => {
                let text = std::str::from_utf8(public)
                    .map_err(|_| PackageError::InvalidSigner(String::from("it is not UTF-8")))?;
                let public_key = PublicKey::from_hex(text).map_err(|error| match error {
                    PackageError::Key(message) => PackageError::InvalidSigner(message),
                    other => other,
                })?;
                verify_signature(&public_key, checksums_bytes, signature)?;
                Some(public_key)
            }
            (Some(_), None) => {
                return Err(PackageError::MissingCompanion {
                    present: SIGNATURE_PATH,
                    missing: SIGNER_PATH,
                });
            }
            (None, Some(_)) => {
                return Err(PackageError::MissingCompanion {
                    present: SIGNER_PATH,
                    missing: SIGNATURE_PATH,
                });
            }
            (None, None) => None,
        };
        let status = match &signer {
            Some(key) => TrustStatus::signed(key, trust),
            None => TrustStatus::ChecksumsOnly,
        };
        let entries = verify_checksums(checksums_bytes, &archive.payload)?;
        (status, signer, entries)
    } else {
        if signature_bytes.is_some() {
            return Err(PackageError::MissingCompanion {
                present: SIGNATURE_PATH,
                missing: CHECKSUMS_PATH,
            });
        }
        if signer_bytes.is_some() {
            return Err(PackageError::MissingCompanion {
                present: SIGNER_PATH,
                missing: CHECKSUMS_PATH,
            });
        }
        (TrustStatus::Unsigned, None, Vec::new())
    };
    let summary = PackageSummary {
        path: path.to_path_buf(),
        manifest,
        entries: archive.payload_order.clone(),
        checksums,
        signer,
        status,
    };
    Ok((archive, summary))
}

/// Verifies an `.lfp` package without writing anything.
///
/// * The zip must be readable and every entry name safe.
/// * `plugin.toml` and `component.wasm` must exist and the manifest validate.
/// * Legacy packages (no `META-INF/` at all) verify as
///   [`TrustStatus::Unsigned`], with no checksum or signature checks.
/// * `META-INF/checksums.sha256` must list exactly the payload entries with
///   matching SHA-256 values in canonical sorted form; otherwise an error is
///   returned and nothing may be installed.
/// * When signed, `META-INF/signer.pub` and `META-INF/signature.ed25519`
///   must both exist and the signature must verify over the domain-separated
///   message. The status is then [`TrustStatus::SignedTrusted`] when the key
///   is in `trust`, else [`TrustStatus::SignedUntrusted`].
pub fn verify_package(path: &Path, trust: &TrustStore) -> Result<PackageSummary, PackageError> {
    analyze(path, trust).map(|(_, summary)| summary)
}

/// What [`unpack_package`] installed, with the verification summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    /// Manifest, checksums, signer and trust status of the verified package.
    pub summary: PackageSummary,
    /// The directory the package was unpacked into (`<install_root>/<id>`).
    pub final_dir: PathBuf,
}

impl InstalledPackage {
    /// The manifest id; also the directory name under the install root.
    pub fn id(&self) -> &str {
        &self.summary.manifest.id
    }

    /// How the package's integrity and signature verified.
    pub fn status(&self) -> &TrustStatus {
        &self.summary.status
    }
}

/// Verifies the package at `package` and unpacks it into
/// `install_root/<id>/`.
///
/// Verification happens before anything is written, and unpacking uses the
/// exact bytes that were verified. The payload is staged in a hidden
/// directory beside the destination, the component moves to
/// `dist/<id>.wasm` (the layout the explorer resolves), and the staging
/// directory is swapped into place with the previous plugin kept in a backup
/// until the swap has succeeded. `META-INF/` files are not installed: the
/// installed directory holds only verified payload files.
///
/// On any error the staging directory is removed and an existing plugin
/// under the same id is left as it was.
pub fn unpack_package(
    package: &Path,
    install_root: &Path,
    trust: &TrustStore,
) -> Result<InstalledPackage, PackageError> {
    let (archive, summary) = analyze(package, trust)?;
    let id = summary.manifest.id.clone();

    std::fs::create_dir_all(install_root).map_err(|error| {
        PackageError::Io(format!("cannot create {}: {error}", install_root.display()))
    })?;
    let install_root =
        std::path::absolute(install_root).unwrap_or_else(|_| install_root.to_path_buf());
    let pid = std::process::id();
    let final_dir = install_root.join(&id);
    let staging = install_root.join(format!(".{id}.installing-{pid}"));
    let backup = install_root.join(format!(".{id}.old-{pid}"));

    // A staging directory left over from an interrupted run under the same pid
    // is not a plugin; start clean.
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|error| {
        PackageError::Io(format!("cannot create {}: {error}", staging.display()))
    })?;

    let unpacked = (|| -> Result<(), PackageError> {
        for (name, bytes) in &archive.payload {
            let target = staging.join(name);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    PackageError::Io(format!("cannot create {}: {error}", parent.display()))
                })?;
            }
            let mut file = std::fs::File::create(&target).map_err(|error| {
                PackageError::Io(format!("cannot create {}: {error}", target.display()))
            })?;
            file.write_all(bytes).map_err(|error| {
                PackageError::Io(format!("cannot write {}: {error}", target.display()))
            })?;
        }
        Ok(())
    })();
    if let Err(error) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }

    // The explorer resolves `dist/<id>.wasm` inside the plugin directory, so
    // keep the component there and point `[[wasm]]` at the directory.
    let dist = staging.join("dist");
    let prepared = std::fs::create_dir_all(&dist).and_then(|()| {
        rename_with_retry(
            &staging.join("component.wasm"),
            &dist.join(format!("{id}.wasm")),
        )
    });
    if let Err(error) = prepared {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(PackageError::Io(format!(
            "cannot place the component in {}: {error}",
            dist.display()
        )));
    }

    // Swap the staged plugin in. The old directory is moved aside first and
    // only removed once the new one is in place; if the swap fails it is moved
    // back so the previously installed plugin keeps working.
    let _ = std::fs::remove_dir_all(&backup);
    if final_dir.exists()
        && let Err(error) = rename_with_retry(&final_dir, &backup)
    {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(PackageError::Install(format!(
            "cannot move the previous plugin at {} aside: {error}",
            final_dir.display()
        )));
    }
    if let Err(error) = rename_with_retry(&staging, &final_dir) {
        let restored = if backup.exists() {
            rename_with_retry(&backup, &final_dir)
        } else {
            Ok(())
        };
        let _ = std::fs::remove_dir_all(&staging);
        return Err(match restored {
            Ok(()) => PackageError::Install(format!(
                "cannot place the plugin at {}: {error}",
                final_dir.display()
            )),
            Err(restore_error) => PackageError::Install(format!(
                "cannot place the plugin at {}: {error}; the previous plugin could not be restored from {}: {restore_error}",
                final_dir.display(),
                backup.display()
            )),
        });
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(InstalledPackage { summary, final_dir })
}

/// Renames a file or directory, retrying briefly when Windows reports
/// `PermissionDenied`/sharing violations because a virus scanner or indexer
/// still holds the freshly written files open. Up to 20 attempts with a
/// short backoff (under two seconds in total); every other error is returned
/// at once, and on non-Windows platforms there is no retry.
pub(crate) fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt: u32 = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let transient = cfg!(windows)
                    && (error.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(5 | 32 | 33)));
                if !transient || attempt >= 20 {
                    return Err(error);
                }
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(
                    25 * u64::from(attempt.min(4)),
                ));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    const MANIFEST: &str = "[plugin]\nid = \"demo\"\nname = \"Demo\"\nversion = \"1.2.3\"\napi = \"0.2\"\nkinds = [\"content\"]\n";

    fn payload() -> Vec<PackageEntry> {
        vec![
            PackageEntry::new("plugin.toml", MANIFEST.as_bytes()),
            PackageEntry::new("component.wasm", b"component bytes".as_slice()),
            PackageEntry::new("README.md", b"read me".as_slice()),
            PackageEntry::new("i18n/pt.toml", b"name = \"Demo\"\n".as_slice()),
        ]
    }

    #[test]
    fn manifests_are_validated_like_the_host() {
        let manifest = parse_manifest(MANIFEST).unwrap();
        assert_eq!(manifest.id, "demo");
        assert_eq!(manifest.version, "1.2.3");
        assert!(manifest.has_kind("content"));
        assert!(!manifest.has_kind("viewer"));
        assert!(parse_manifest("[plugin]\nid = \"Bad-Id\"\nname = \"x\"\nversion = \"1\"\napi = \"0.2\"\nkinds = [\"content\"]\n").is_err());
        assert!(parse_manifest("[plugin]\nid = \"demo\"\nname = \"\"\nversion = \"1\"\napi = \"0.2\"\nkinds = [\"content\"]\n").is_err());
        assert!(parse_manifest("[plugin]\nid = \"demo\"\nname = \"x\"\nversion = \"\"\napi = \"0.2\"\nkinds = [\"content\"]\n").is_err());
        assert!(parse_manifest("[plugin]\nid = \"demo\"\nname = \"x\"\nversion = \"1\"\napi = \"0.3\"\nkinds = [\"content\"]\n").is_err());
        let error = parse_manifest("[plugin]\nid = \"demo\"\nname = \"x\"\nversion = \"1\"\napi = \"0.2\"\nkinds = [\"widget\"]\n").unwrap_err();
        assert!(error.to_string().contains("plugin.toml"), "{error}");
        assert!(parse_manifest("not toml = =").is_err());
        assert!(matches!(
            parse_manifest(""),
            Err(PackageError::InvalidManifest(_))
        ));
    }

    #[test]
    fn archive_names_follow_the_existing_safe_path_rules() {
        for good in ["plugin.toml", "i18n/pt.toml", "assets/logo.png"] {
            assert!(safe_archive_name(good), "{good}");
        }
        for bad in [
            "",
            "../evil.txt",
            "/absolute.txt",
            "\\absolute.txt",
            "dir\\evil.txt",
            "C:evil.txt",
            "a/../evil.txt",
            "a/./evil.txt",
            "a//evil.txt",
            "./evil.txt",
            "..",
            ".",
            "trailing/",
        ] {
            assert!(!safe_archive_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn write_package_rejects_bad_payloads_before_touching_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out.lfp");
        // Missing component.
        let entries = vec![PackageEntry::new("plugin.toml", MANIFEST.as_bytes())];
        let error = write_package(&out, &entries, None).unwrap_err();
        assert!(
            matches!(&error, PackageError::MissingFile(name) if name == "component.wasm"),
            "{error:?}"
        );
        // Unsafe name.
        let mut unsafe_entries = payload();
        unsafe_entries.push(PackageEntry::new("../evil.txt", b"x".as_slice()));
        assert!(matches!(
            write_package(&out, &unsafe_entries, None).unwrap_err(),
            PackageError::UnsafePath(_)
        ));
        // Reserved metadata name.
        let mut reserved = payload();
        reserved.push(PackageEntry::new(
            "META-INF/checksums.sha256",
            b"x".as_slice(),
        ));
        assert!(matches!(
            write_package(&out, &reserved, None).unwrap_err(),
            PackageError::ReservedEntry(_)
        ));
        // Duplicate names.
        let mut duplicate = payload();
        duplicate.push(PackageEntry::new("README.md", b"again".as_slice()));
        assert!(
            matches!(write_package(&out, &duplicate, None).unwrap_err(), PackageError::DuplicateEntry(name) if name == "README.md")
        );
        // Invalid manifest.
        let bad = vec![
            PackageEntry::new("plugin.toml", b"not toml = =".as_slice()),
            PackageEntry::new("component.wasm", b"wasm".as_slice()),
        ];
        assert!(matches!(
            write_package(&out, &bad, None).unwrap_err(),
            PackageError::InvalidManifest(_)
        ));
        assert!(!out.exists(), "nothing is written for an invalid package");
    }
}
