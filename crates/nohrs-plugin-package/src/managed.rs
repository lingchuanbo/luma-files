//! Safe lifecycle operations for managed plugins installed from `.lfp`
//! packages: version ordering, install-root containment checks, update and
//! rollback swaps, and undoable directory removal.
//!
//! The Settings page uses these from a background thread instead of shelling
//! out to `noh plugin update|rollback|uninstall`. They mirror the CLI's safe
//! sequences: only `<install root>/<id>` and its `<id>.prev` backup (canonical
//! paths inside the install root) are moved, the registry is written atomically
//! through [`InstalledRegistry::save`], and every failure path tries to put the
//! previous directories, registry and install back. `plugins.toml` is the
//! caller's responsibility: the settings page validates/removes its `[[wasm]]`
//! entry and passes the recorded `source`.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::installed::{
    InstalledPlugin, InstalledRegistry, InstalledSignature, PreviousInstall, backup_dir,
    installed_registry_path, is_valid_plugin_id, now_unix_seconds, sha256_file,
};
use crate::package::{parse_manifest, rename_with_retry, unpack_package, verify_package};
use crate::trust::TrustStore;

/// Compares two dot-separated numeric versions (`0.2.0` > `0.1.0`, `1.0` ==
/// `1.0.0`), like `noh plugin update`. Anything else (pre-release suffixes,
/// letters, empty parts) is a clear error rather than a guess.
pub fn compare_versions(candidate: &str, installed: &str) -> Result<Ordering, String> {
    let mut candidate_parts = numeric_version(candidate)?;
    let mut installed_parts = numeric_version(installed)?;
    let length = candidate_parts.len().max(installed_parts.len());
    candidate_parts.resize(length, 0);
    installed_parts.resize(length, 0);
    Ok(candidate_parts.cmp(&installed_parts))
}

/// Parses a version made only of dot-separated decimal numbers.
fn numeric_version(version: &str) -> Result<Vec<u64>, String> {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return Err(format!("version {version:?} is empty"));
    }
    trimmed
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(format!(
                    "version {version:?} is not dot-separated numbers (for example 1.2.3)"
                ));
            }
            part.parse::<u64>()
                .map_err(|_| format!("version {version:?} has a numeric part that is too large"))
        })
        .collect()
}

/// Whether both paths name the same location: canonical paths when both
/// exist, otherwise absolute paths compared case-insensitively on Windows.
pub fn same_location(left: &Path, right: &Path) -> bool {
    if let (Ok(left), Ok(right)) = (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        return left == right;
    }
    let left = std::path::absolute(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::path::absolute(right).unwrap_or_else(|_| right.to_path_buf());
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

/// Checks that `dir` is a direct child called `expected_name` of
/// `install_root` once both are canonicalised: a symlink or junction that
/// resolves outside the install root is refused before anything is touched.
pub fn check_inside_install_root(
    install_root: &Path,
    dir: &Path,
    expected_name: &str,
) -> Result<(), String> {
    let root = std::fs::canonicalize(install_root).map_err(|error| {
        format!(
            "cannot resolve the install root {}: {error}",
            install_root.display()
        )
    })?;
    let resolved = std::fs::canonicalize(dir)
        .map_err(|error| format!("cannot resolve {}: {error}", dir.display()))?;
    let name_matches = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case(expected_name)
            } else {
                name == expected_name
            }
        });
    if !name_matches || resolved.parent() != Some(root.as_path()) {
        return Err(format!(
            "{} resolves to {}, outside the managed location {}; refusing to touch it",
            dir.display(),
            resolved.display(),
            install_root.join(expected_name).display()
        ));
    }
    Ok(())
}

/// Refuses to act when the metadata's recorded install directory no longer
/// names the managed folder `<install root>/<id>`.
pub fn ensure_recorded_dir(metadata: &InstalledPlugin, expected_dir: &Path) -> Result<(), String> {
    if let Some(recorded) = &metadata.install_dir
        && !same_location(recorded, expected_dir)
    {
        return Err(format!(
            "the metadata for {} records the install directory {}, not the managed directory {}; refusing to continue",
            metadata.id,
            recorded.display(),
            expected_dir.display()
        ));
    }
    Ok(())
}

/// Validates that the `<id>.prev` backup kept for `metadata` is the recorded
/// previous version and usable: a real directory directly inside the install
/// root, whose `plugin.toml` names the same id and `previous.version` and
/// which holds `dist/<id>.wasm`. Returns the backup directory.
pub fn verify_rollback_backup(
    install_root: &Path,
    metadata: &InstalledPlugin,
) -> Result<PathBuf, String> {
    let id = metadata.id.as_str();
    let Some(previous) = metadata.previous.as_ref() else {
        return Err(format!(
            "{id} has no previous version to roll back to; only a completed update keeps one backup"
        ));
    };
    let backup =
        backup_dir(install_root, id).ok_or_else(|| format!("{id:?} is not a valid plugin id"))?;
    let backup_meta = match std::fs::symlink_metadata(&backup) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "the backup directory {} is missing; cannot roll back {id}",
                backup.display()
            ));
        }
        Err(error) => {
            return Err(format!("cannot inspect {}: {error}", backup.display()));
        }
    };
    if !backup_meta.is_dir() {
        return Err(format!(
            "the backup path {} is not a directory; cannot roll back {id}",
            backup.display()
        ));
    }
    check_inside_install_root(install_root, &backup, &format!("{id}.prev"))?;
    let manifest_path = backup.join("plugin.toml");
    let manifest_text = std::fs::read_to_string(&manifest_path).map_err(|error| {
        format!(
            "the backup directory {} is not a usable {id} install: cannot read {}: {error}",
            backup.display(),
            manifest_path.display()
        )
    })?;
    let manifest = parse_manifest(&manifest_text).map_err(|error| {
        format!(
            "the backup directory {} is not a usable {id} install: {error}",
            backup.display()
        )
    })?;
    if manifest.id != id || manifest.version != previous.version {
        return Err(format!(
            "the backup directory {} holds {} {}, not the recorded {id} {}; refusing to roll back",
            backup.display(),
            manifest.id,
            manifest.version,
            previous.version
        ));
    }
    if !backup.join("dist").join(format!("{id}.wasm")).is_file() {
        return Err(format!(
            "the backup directory {} has no dist/{id}.wasm component; refusing to roll back",
            backup.display()
        ));
    }
    Ok(backup)
}

/// What [`update_installed`] changed, on success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    /// The registry as written to disk.
    pub registry: InstalledRegistry,
    /// The new metadata record (with `previous` set to the replaced version).
    pub record: InstalledPlugin,
    /// Version replaced by this update.
    pub previous_version: String,
    /// Version now installed.
    pub new_version: String,
    /// Non-fatal cleanup problems (for example a superseded backup that
    /// could not be deleted); the update itself succeeded.
    pub warnings: Vec<String>,
}

/// Updates the managed plugin `id` in `install_root` from the verified `.lfp`
/// at `package`, keeping the replaced install as `<id>.prev` for rollback.
///
/// The package must verify against `trust`, carry the same plugin id and a
/// strictly newer dot-numeric version; otherwise nothing is changed. The
/// verified package is staged under a hidden directory inside the install
/// root, the current install is moved to `<id>.prev` (an older backup is set
/// aside), the staged version is moved into `<id>`, and the registry is saved
/// with `previous` pointing at the replaced version. If the registry write
/// fails the directory swap is undone and the previous install and backup are
/// restored. `source` is what the new registry record stores as `source`
/// (`settings:<path>`, an absolute path or an `https://` URL).
pub fn update_installed(
    install_root: &Path,
    id: &str,
    package: &Path,
    trust: &TrustStore,
    source: impl Into<String>,
) -> Result<UpdateOutcome, String> {
    if !is_valid_plugin_id(id) {
        return Err(format!("{id:?} is not a valid plugin id"));
    }
    let install_root =
        std::path::absolute(install_root).unwrap_or_else(|_| install_root.to_path_buf());
    let mut registry = InstalledRegistry::load(&install_root).map_err(|error| error.to_string())?;
    let Some(metadata) = registry.get(id).cloned() else {
        return Err(format!(
            "{id} is not a managed plugin installed from a .lfp; only managed plugins can be updated"
        ));
    };
    let expected_dir = install_root.join(id);
    ensure_recorded_dir(&metadata, &expected_dir)?;

    let summary = verify_package(package, trust).map_err(|error| error.to_string())?;
    if summary.manifest.id != id {
        return Err(format!(
            "the package is for plugin {:?}, not the installed plugin {id:?}; nothing was changed",
            summary.manifest.id
        ));
    }
    match compare_versions(&summary.manifest.version, &metadata.version) {
        Err(why) => {
            return Err(format!(
                "cannot tell whether {} is newer than {id} {}: {why}; nothing was changed",
                summary.manifest.version, metadata.version
            ));
        }
        Ok(Ordering::Equal) => {
            return Err(format!(
                "plugin {id} is already up to date at version {}; nothing was changed",
                metadata.version
            ));
        }
        Ok(Ordering::Less) => {
            return Err(format!(
                "{} {} is not newer than the installed {id} {}; use Rollback for the previous version or choose a newer package (nothing was changed)",
                summary.manifest.id, summary.manifest.version, metadata.version
            ));
        }
        Ok(Ordering::Greater) => {}
    }
    let package_sha256 = sha256_file(package).map_err(|error| error.to_string())?;

    match std::fs::symlink_metadata(&expected_dir) {
        Ok(meta) if meta.is_dir() => {
            check_inside_install_root(&install_root, &expected_dir, id)?;
        }
        Ok(_) => {
            return Err(format!(
                "{} is not a directory; refusing to update {id}",
                expected_dir.display()
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "the installed directory {} is missing; uninstall {id} and install the package again",
                expected_dir.display()
            ));
        }
        Err(error) => {
            return Err(format!(
                "cannot inspect {}: {error}",
                expected_dir.display()
            ));
        }
    }
    let backup =
        backup_dir(&install_root, id).ok_or_else(|| format!("{id:?} is not a valid plugin id"))?;
    let old_backup_exists = match std::fs::symlink_metadata(&backup) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(format!(
                    "the rollback backup path {} is not a directory; refusing to update {id}",
                    backup.display()
                ));
            }
            check_inside_install_root(&install_root, &backup, &format!("{id}.prev"))?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(format!("cannot inspect {}: {error}", backup.display()));
        }
    };

    // Stage the verified package in a hidden folder inside the install root;
    // nothing the app loads has changed yet if unpacking fails.
    let suffix = unique_suffix();
    let temp_root = install_root.join(format!(".update-{id}-{suffix}"));
    let staged = match unpack_package(package, &temp_root, trust) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp_root);
            return Err(error.to_string());
        }
    };
    if staged.id() != id
        || staged.summary.manifest.version != summary.manifest.version
        || staged.status() != &summary.status
    {
        let changed_id = staged.id().to_owned();
        let changed_version = staged.summary.manifest.version.clone();
        let _ = std::fs::remove_dir_all(&temp_root);
        return Err(format!(
            "the package changed while it was being verified (expected {id} {}, got {changed_id} {changed_version}); nothing was changed",
            summary.manifest.version
        ));
    }
    let new_version = staged.summary.manifest.version.clone();
    let new_status = staged.status().clone();
    let staged_dir = staged.final_dir.clone();

    // Swap: old backup aside, current -> `<id>.prev`, staged -> `<id>`.
    let old_backup_aside = install_root.join(format!(".update-{id}-{suffix}-old-prev"));
    let mut previous_aside = false;
    if old_backup_exists {
        if let Err(error) = rename_with_retry(&backup, &old_backup_aside) {
            let _ = std::fs::remove_dir_all(&temp_root);
            return Err(format!(
                "cannot set the old rollback backup aside: {error}; nothing was changed"
            ));
        }
        previous_aside = true;
    }
    if let Err(error) = rename_with_retry(&expected_dir, &backup) {
        if previous_aside {
            let _ = rename_with_retry(&old_backup_aside, &backup);
        }
        let _ = std::fs::remove_dir_all(&temp_root);
        return Err(format!(
            "cannot move the current install aside: {error}; nothing was changed"
        ));
    }
    if let Err(error) = rename_with_retry(&staged_dir, &expected_dir) {
        let restored = rename_with_retry(&backup, &expected_dir).is_ok();
        if previous_aside {
            let _ = rename_with_retry(&old_backup_aside, &backup);
        }
        let _ = std::fs::remove_dir_all(&temp_root);
        let detail = if restored {
            "the previous install was restored"
        } else {
            "the previous install is still at the backup path"
        };
        return Err(format!(
            "cannot place the new version at {}: {error}; {detail}",
            expected_dir.display()
        ));
    }

    let source: String = source.into();
    let mut record = InstalledPlugin::from_verified(
        id,
        &new_version,
        &new_status,
        &expected_dir,
        source,
        package_sha256,
        now_unix_seconds(),
    );
    record.previous = Some(PreviousInstall {
        version: metadata.version.clone(),
        sha256: metadata.sha256.clone(),
        source: metadata.source.clone(),
        backup_dir: format!("{id}.prev"),
        signature: Some(metadata.signature),
        fingerprint: metadata.fingerprint.clone(),
        signer: metadata.signer.clone(),
    });
    registry.upsert(record.clone());
    if let Err(error) = registry.save(&install_root) {
        // Undo the swap: new version back into the staging folder, old
        // current back from the backup, old backup back from its aside name.
        let new_aside = temp_root.join(id);
        let moved_new = rename_with_retry(&expected_dir, &new_aside).is_ok();
        let restored_old = moved_new && rename_with_retry(&backup, &expected_dir).is_ok();
        let previous_restored = if restored_old && previous_aside {
            rename_with_retry(&old_backup_aside, &backup).is_ok()
        } else {
            true
        };
        let _ = std::fs::remove_dir_all(&temp_root);
        if !(moved_new && restored_old && previous_restored) {
            return Err(format!(
                "cannot write {}: {error}; undoing the update also failed (new files may remain at {}, old install at {}, old backup at {}); repair the directories by hand",
                installed_registry_path(&install_root).display(),
                new_aside.display(),
                backup.display(),
                old_backup_aside.display()
            ));
        }
        return Err(format!(
            "cannot write {}: {error}; the update was undone and the previous install is still in place",
            installed_registry_path(&install_root).display()
        ));
    }

    let mut warnings = Vec::new();
    let _ = std::fs::remove_dir_all(&temp_root);
    if previous_aside && let Err(error) = std::fs::remove_dir_all(&old_backup_aside) {
        warnings.push(format!(
            "could not remove the superseded backup at {}: {error}; remove it by hand",
            old_backup_aside.display()
        ));
    }
    Ok(UpdateOutcome {
        registry,
        record,
        previous_version: metadata.version,
        new_version,
        warnings,
    })
}

/// What [`rollback_installed`] changed, on success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackOutcome {
    /// The registry as written to disk.
    pub registry: InstalledRegistry,
    /// The restored metadata record (`previous` is cleared).
    pub record: InstalledPlugin,
    /// Version that was installed before the rollback.
    pub from_version: String,
    /// Version now installed again.
    pub to_version: String,
    /// Non-fatal cleanup problems; the rollback itself succeeded.
    pub warnings: Vec<String>,
}

/// Rolls the managed plugin `id` in `install_root` back to the version kept
/// in `<id>.prev`.
///
/// Requires recorded `previous` metadata and a valid backup (see
/// [`verify_rollback_backup`]). The current install is moved to a hidden
/// folder, the backup becomes `<id>`, and the registry returns to the previous
/// version with `previous` cleared; the rolled-back-from folder is deleted.
/// If the registry write fails both folders are put back. Rollback is one-way:
/// rolling forward means updating again. `plugins.toml` is not touched (the
/// managed directory path stays the same).
pub fn rollback_installed(install_root: &Path, id: &str) -> Result<RollbackOutcome, String> {
    if !is_valid_plugin_id(id) {
        return Err(format!("{id:?} is not a valid plugin id"));
    }
    let install_root =
        std::path::absolute(install_root).unwrap_or_else(|_| install_root.to_path_buf());
    let mut registry = InstalledRegistry::load(&install_root).map_err(|error| error.to_string())?;
    let Some(metadata) = registry.get(id).cloned() else {
        return Err(format!(
            "{id} is not a managed plugin installed from a .lfp; only managed plugins can be rolled back"
        ));
    };
    let expected_dir = install_root.join(id);
    ensure_recorded_dir(&metadata, &expected_dir)?;
    let Some(previous) = metadata.previous.clone() else {
        return Err(format!(
            "{id} has no previous version to roll back to; only a completed update keeps one backup"
        ));
    };
    let backup = verify_rollback_backup(&install_root, &metadata)?;
    let current_exists = match std::fs::symlink_metadata(&expected_dir) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(format!(
                    "{} is not a directory; refusing to roll back {id}",
                    expected_dir.display()
                ));
            }
            check_inside_install_root(&install_root, &expected_dir, id)?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(format!(
                "cannot inspect {}: {error}",
                expected_dir.display()
            ));
        }
    };

    let suffix = unique_suffix();
    let old_current = install_root.join(format!(".rollback-{id}-{suffix}-current"));
    let mut current_moved = false;
    if current_exists {
        if let Err(error) = rename_with_retry(&expected_dir, &old_current) {
            return Err(format!(
                "cannot move the current install aside: {error}; nothing was changed"
            ));
        }
        current_moved = true;
    }
    if let Err(error) = rename_with_retry(&backup, &expected_dir) {
        if current_moved {
            let _ = rename_with_retry(&old_current, &expected_dir);
        }
        return Err(format!(
            "cannot restore the backup to {}: {error}; nothing was changed",
            expected_dir.display()
        ));
    }

    // A `previous` record written by `update` carries the replaced package's
    // trust state. A hand-written record without one is restored as
    // checksums-only (never as trusted), and the next update records it fully.
    let restored_signature = previous
        .signature
        .unwrap_or(InstalledSignature::ChecksumsOnly);
    let (fingerprint, signer) = match restored_signature {
        InstalledSignature::Trusted | InstalledSignature::Untrusted => {
            (previous.fingerprint.clone(), previous.signer.clone())
        }
        InstalledSignature::ChecksumsOnly | InstalledSignature::Unsigned => (None, None),
    };
    let restored = InstalledPlugin {
        id: id.to_owned(),
        version: previous.version.clone(),
        source: previous.source.clone(),
        sha256: previous.sha256.clone(),
        signature: restored_signature,
        fingerprint,
        signer,
        installed_at: now_unix_seconds(),
        install_dir: Some(expected_dir.clone()),
        previous: None,
    };
    registry.upsert(restored.clone());
    if let Err(error) = registry.save(&install_root) {
        // Undo the swap: restored old version back to the backup folder, the
        // rolled-back-from install back to `<id>`.
        let restored_backup = rename_with_retry(&expected_dir, &backup).is_ok();
        let restored_current = if current_moved {
            restored_backup && rename_with_retry(&old_current, &expected_dir).is_ok()
        } else {
            true
        };
        if !(restored_backup && restored_current) {
            return Err(format!(
                "cannot write {}: {error}; undoing the rollback also failed (backup at {}, old install at {}); move the directories back by hand",
                installed_registry_path(&install_root).display(),
                backup.display(),
                old_current.display()
            ));
        }
        return Err(format!(
            "cannot write {}: {error}; the rollback was undone and the newer version is still installed",
            installed_registry_path(&install_root).display()
        ));
    }

    let mut warnings = Vec::new();
    if current_moved && let Err(error) = std::fs::remove_dir_all(&old_current) {
        warnings.push(format!(
            "could not delete the rolled-back-from install at {}: {error}; remove it by hand",
            old_current.display()
        ));
    }
    Ok(RollbackOutcome {
        registry,
        record: restored,
        from_version: metadata.version,
        to_version: previous.version,
        warnings,
    })
}

/// The managed plugin directory and rollback backup moved aside by
/// [`remove_managed_dirs`], which can either be put back ([`Self::restore`])
/// when a later write fails or deleted ([`Self::finish`]) once every change
/// has been saved.
///
/// The directories are moved to hidden names inside the install root, so the
/// plugin is uninstalled atomically from the app's point of view and a failure
/// while saving `plugins.toml` or `installed.toml` leaves it recoverable.
#[derive(Debug)]
pub struct RemovedManagedDirs {
    plugin: Option<(PathBuf, PathBuf)>,
    backup: Option<(PathBuf, PathBuf)>,
}

/// Moves `<install root>/<id>` and its `<id>.prev` backup aside to hidden
/// trash names inside the install root; see [`RemovedManagedDirs`].
pub fn remove_managed_dirs(install_root: &Path, id: &str) -> Result<RemovedManagedDirs, String> {
    RemovedManagedDirs::begin(install_root, id)
}

impl RemovedManagedDirs {
    /// Whether the plugin directory existed and was moved aside.
    pub fn plugin_removed(&self) -> bool {
        self.plugin.is_some()
    }

    /// Whether the `<id>.prev` backup existed and was moved aside.
    pub fn backup_removed(&self) -> bool {
        self.backup.is_some()
    }

    /// Moves `<install root>/<id>` and `<install root>/<id>.prev` (when they
    /// exist) to hidden trash names inside the install root. Only real
    /// directories directly inside the install root are touched: symlinks or
    /// junctions resolving elsewhere are refused before any rename.
    pub fn begin(install_root: &Path, id: &str) -> Result<Self, String> {
        if !is_valid_plugin_id(id) {
            return Err(format!("{id:?} is not a valid plugin id"));
        }
        let install_root =
            std::path::absolute(install_root).unwrap_or_else(|_| install_root.to_path_buf());
        let expected_dir = install_root.join(id);
        let backup = backup_dir(&install_root, id)
            .ok_or_else(|| format!("{id:?} is not a valid plugin id"))?;

        let dir_exists = match std::fs::symlink_metadata(&expected_dir) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(format!(
                        "{} is not a directory; refusing to uninstall {id}",
                        expected_dir.display()
                    ));
                }
                check_inside_install_root(&install_root, &expected_dir, id)?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(format!(
                    "cannot inspect {}: {error}",
                    expected_dir.display()
                ));
            }
        };
        let backup_name = format!("{id}.prev");
        let prev_exists = match std::fs::symlink_metadata(&backup) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(format!(
                        "the rollback backup path {} is not a directory; refusing to uninstall {id}",
                        backup.display()
                    ));
                }
                check_inside_install_root(&install_root, &backup, &backup_name)?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(format!("cannot inspect {}: {error}", backup.display()));
            }
        };

        let suffix = unique_suffix();
        let trash_plugin = install_root.join(format!(".uninstall-{id}-{suffix}-plugin"));
        let trash_prev = install_root.join(format!(".uninstall-{id}-{suffix}-prev"));
        let mut removed = Self {
            plugin: None,
            backup: None,
        };
        if dir_exists {
            if let Err(error) = rename_with_retry(&expected_dir, &trash_plugin) {
                return Err(format!(
                    "cannot remove {}: {error} (close LumaFiles or anything using its files and retry; nothing was changed)",
                    expected_dir.display()
                ));
            }
            removed.plugin = Some((expected_dir, trash_plugin));
        }
        if prev_exists {
            if let Err(error) = rename_with_retry(&backup, &trash_prev) {
                if let Some((original, trash)) = removed.plugin.take() {
                    let _ = rename_with_retry(&trash, &original);
                }
                return Err(format!(
                    "cannot remove the rollback backup {}: {error}; nothing was changed",
                    backup.display()
                ));
            }
            removed.backup = Some((backup, trash_prev));
        }
        Ok(removed)
    }

    /// Puts the moved directories back where they were. Consumes the handle;
    /// on error the message names the trash paths that still hold the files.
    pub fn restore(mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Some((original, trash)) = self.backup.take()
            && let Err(error) = rename_with_retry(&trash, &original)
        {
            errors.push(format!(
                "cannot restore the rollback backup to {}: {error}",
                original.display()
            ));
        }
        if let Some((original, trash)) = self.plugin.take()
            && let Err(error) = rename_with_retry(&trash, &original)
        {
            errors.push(format!(
                "cannot restore the plugin to {}: {error}",
                original.display()
            ));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Deletes the moved directories now that every write has succeeded.
    /// Returns non-fatal warnings for trash entries that could not be deleted.
    pub fn finish(self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (_, trash) in [self.plugin, self.backup].into_iter().flatten() {
            if let Err(error) = std::fs::remove_dir_all(&trash) {
                warnings.push(format!(
                    "could not delete {}: {error}; remove it by hand",
                    trash.display()
                ));
            }
        }
        warnings
    }
}

/// A unique suffix for temporary directory names: process id and the current
/// time in nanoseconds.
fn unique_suffix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::keys::SigningKey;
    use crate::package::{PackageEntry, write_package};

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "nohrs-plugin-managed-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn manifest(id: &str, version: &str) -> String {
        format!(
            "[plugin]\nid = \"{id}\"\nname = \"Test plugin\"\nversion = \"{version}\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
        )
    }

    fn write_lfp(
        path: &Path,
        id: &str,
        version: &str,
        component: &[u8],
        signing: Option<&SigningKey>,
    ) {
        let entries = [
            PackageEntry::new("plugin.toml", manifest(id, version).into_bytes()),
            PackageEntry::new("component.wasm", component.to_vec()),
        ];
        write_package(path, &entries, signing).unwrap();
    }

    /// Installs a package the way an earlier install/update would have, and
    /// records it in `installed.toml`, returning its metadata.
    fn install_fixture(
        install_root: &Path,
        packages: &Path,
        id: &str,
        version: &str,
        component: &[u8],
        source: &str,
        signing: Option<&SigningKey>,
    ) -> InstalledPlugin {
        let package = packages.join(format!("{id}-{version}.lfp"));
        write_lfp(&package, id, version, component, signing);
        let mut trust = TrustStore::default();
        if let Some(key) = signing {
            trust.trust("BoBO", &key.public_key());
        }
        let installed = unpack_package(&package, install_root, &trust).unwrap();
        let record = InstalledPlugin::from_verified(
            id,
            version,
            installed.status(),
            &installed.final_dir,
            source,
            sha256_file(&package).unwrap(),
            now_unix_seconds(),
        );
        let mut registry = InstalledRegistry::load(install_root).unwrap();
        registry.upsert(record.clone());
        registry.save(install_root).unwrap();
        record
    }

    fn dotted_entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    fn component(install_root: &Path, id: &str) -> Vec<u8> {
        std::fs::read(
            install_root
                .join(id)
                .join("dist")
                .join(format!("{id}.wasm")),
        )
        .unwrap()
    }

    /// Rewrites one entry of a written package in place, leaving every other
    /// entry (and the checksum/signature metadata) as it was.
    fn rewrite_entry(path: &Path, entry_name: &str, edit: impl FnOnce(&mut Vec<u8>)) {
        use std::io::{Read as _, Write as _};
        let file = std::fs::File::open(path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut entries = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            entries.push((entry.name().to_owned(), bytes));
        }
        drop(archive);
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut edit = Some(edit);
        for (name, mut bytes) in entries {
            if name == entry_name
                && let Some(edit) = edit.take()
            {
                edit(&mut bytes);
            }
            zip.start_file(name, options).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn version_ordering_is_numeric_and_strict() {
        assert_eq!(
            compare_versions("0.2.0", "0.1.0").unwrap(),
            Ordering::Greater
        );
        assert_eq!(compare_versions("2.0.0", "10.0.0").unwrap(), Ordering::Less);
        assert_eq!(
            compare_versions("1.10.0", "1.9.9").unwrap(),
            Ordering::Greater
        );
        assert_eq!(compare_versions("1.0", "1.0.0").unwrap(), Ordering::Equal);
        assert_eq!(compare_versions(" 1.2 ", "1.2.0").unwrap(), Ordering::Equal);
        for bad in ["", "  ", "1..2", "1.2-beta", "v1.2", "1.a", ".1", "1."] {
            let error = compare_versions(bad, "1.0.0").unwrap_err();
            assert!(error.contains("version"), "{bad:?}: {error}");
        }
    }

    /// Updating swaps the verified new version into `<id>`, keeps the replaced
    /// install in `<id>.prev` and records the previous version's metadata;
    /// rolling back restores it and consumes the backup.
    #[test]
    fn updating_swaps_and_keeps_a_rollback_backup() {
        let scratch = scratch("update-rollback");
        let install_root = scratch.join("wasm");
        let packages = scratch.join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let mut trust = TrustStore::default();
        trust.trust("BoBO", &public);

        let v1 = install_fixture(
            &install_root,
            &packages,
            "demo",
            "1.0.0",
            b"component v1",
            "settings:C:\\pkgs\\demo-1.0.0.lfp",
            Some(&key),
        );
        let v2_package = packages.join("demo-2.0.0.lfp");
        write_lfp(&v2_package, "demo", "2.0.0", b"component v2", Some(&key));
        let v2_source = "settings:C:\\pkgs\\demo-2.0.0.lfp";

        let outcome =
            update_installed(&install_root, "demo", &v2_package, &trust, v2_source).unwrap();
        assert_eq!(outcome.previous_version, "1.0.0");
        assert_eq!(outcome.new_version, "2.0.0");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(component(&install_root, "demo"), b"component v2");
        let backup = install_root.join("demo.prev");
        assert_eq!(
            std::fs::read(backup.join("dist").join("demo.wasm")).unwrap(),
            b"component v1",
            "the replaced install is kept as <id>.prev"
        );

        let registry = InstalledRegistry::load(&install_root).unwrap();
        let record = registry.get("demo").unwrap();
        assert_eq!(record.version, "2.0.0");
        assert_eq!(record.source, v2_source);
        assert_eq!(record.sha256, sha256_file(&v2_package).unwrap());
        assert_eq!(record.signature, InstalledSignature::Trusted);
        assert_eq!(record.signer.as_deref(), Some("BoBO"));
        assert_eq!(
            record.install_dir.as_deref(),
            Some(install_root.join("demo").as_path())
        );
        let previous = record.previous.as_ref().expect("previous recorded");
        assert_eq!(previous.version, "1.0.0");
        assert_eq!(previous.sha256, v1.sha256);
        assert_eq!(previous.source, v1.source);
        assert_eq!(previous.backup_dir, "demo.prev");
        assert_eq!(previous.signature, Some(InstalledSignature::Trusted));
        assert_eq!(previous.fingerprint, v1.fingerprint);
        assert_eq!(previous.signer.as_deref(), Some("BoBO"));
        assert_eq!(&outcome.registry, &registry);
        assert_eq!(outcome.record, *record);
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Rollback: the backup becomes the install, metadata returns to v1.
        let rolled = rollback_installed(&install_root, "demo").unwrap();
        assert_eq!(rolled.from_version, "2.0.0");
        assert_eq!(rolled.to_version, "1.0.0");
        assert_eq!(component(&install_root, "demo"), b"component v1");
        assert!(!backup.exists(), "the backup was consumed");
        let registry = InstalledRegistry::load(&install_root).unwrap();
        let record = registry.get("demo").unwrap();
        assert_eq!(record.version, "1.0.0");
        assert_eq!(record.sha256, v1.sha256);
        assert_eq!(record.source, v1.source);
        assert_eq!(record.signature, InstalledSignature::Trusted);
        assert_eq!(record.signer.as_deref(), Some("BoBO"));
        assert_eq!(record.fingerprint, v1.fingerprint);
        assert!(record.previous.is_none(), "the rollback point is cleared");
        assert_eq!(rolled.record, *record);
        assert_eq!(&rolled.registry, &registry);
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Rollback is one-way: there is nothing left to roll back to.
        let error = rollback_installed(&install_root, "demo").unwrap_err();
        assert!(error.contains("no previous version"), "{error}");
        assert_eq!(component(&install_root, "demo"), b"component v1");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A second update replaces the rollback backup with the version it
    /// replaces (only one backup is kept), and rollback returns to that one.
    #[test]
    fn a_second_update_replaces_the_rollback_backup() {
        let scratch = scratch("second-update");
        let install_root = scratch.join("wasm");
        let packages = scratch.join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let trust = TrustStore::default();
        install_fixture(
            &install_root,
            &packages,
            "demo",
            "1.0.0",
            b"component v1",
            "C:\\pkgs\\demo-1.0.0.lfp",
            None,
        );
        let v2_package = packages.join("demo-2.0.0.lfp");
        write_lfp(&v2_package, "demo", "2.0.0", b"component v2", None);
        update_installed(
            &install_root,
            "demo",
            &v2_package,
            &trust,
            "C:\\pkgs\\demo-2.0.0.lfp",
        )
        .unwrap();

        let v3_package = packages.join("demo-3.0.0.lfp");
        write_lfp(&v3_package, "demo", "3.0.0", b"component v3", None);
        let outcome = update_installed(
            &install_root,
            "demo",
            &v3_package,
            &trust,
            "C:\\pkgs\\demo-3.0.0.lfp",
        )
        .unwrap();
        assert_eq!(outcome.previous_version, "2.0.0");
        assert_eq!(outcome.new_version, "3.0.0");
        assert_eq!(component(&install_root, "demo"), b"component v3");
        let backup = install_root.join("demo.prev");
        assert_eq!(
            std::fs::read(backup.join("dist").join("demo.wasm")).unwrap(),
            b"component v2",
            "only the immediately replaced version is kept"
        );
        assert_eq!(outcome.record.previous.as_ref().unwrap().version, "2.0.0");
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        let rolled = rollback_installed(&install_root, "demo").unwrap();
        assert_eq!(rolled.to_version, "2.0.0");
        assert_eq!(component(&install_root, "demo"), b"component v2");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Wrong id, equal or older versions, non-numeric versions and tampered
    /// packages are refused before any directory or the registry changes.
    #[test]
    fn update_refuses_wrong_id_equal_older_and_tampered_packages() {
        let scratch = scratch("update-refusals");
        let install_root = scratch.join("wasm");
        let packages = scratch.join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let trust = TrustStore::default();
        let v2 = install_fixture(
            &install_root,
            &packages,
            "demo",
            "2.0.0",
            b"component v2",
            "C:\\pkgs\\demo-2.0.0.lfp",
            None,
        );
        let registry_before = InstalledRegistry::load(&install_root).unwrap();

        let check_refused = |package: &Path, expected: &[&str]| {
            let error = update_installed(
                &install_root,
                "demo",
                package,
                &trust,
                "C:\\pkgs\\candidate.lfp",
            )
            .unwrap_err();
            for needle in expected {
                assert!(error.contains(needle), "{needle:?} missing from {error}");
            }
            assert_eq!(component(&install_root, "demo"), b"component v2");
            assert!(!install_root.join("demo.prev").exists());
            assert_eq!(
                InstalledRegistry::load(&install_root).unwrap(),
                registry_before
            );
            assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        };

        let wrong_id = packages.join("other-9.0.0.lfp");
        write_lfp(&wrong_id, "other", "9.0.0", b"other component", None);
        check_refused(&wrong_id, &["for plugin", "other", "nothing was changed"]);

        let equal = packages.join("demo-2.0.0-again.lfp");
        write_lfp(&equal, "demo", "2.0.0", b"component v2 again", None);
        check_refused(&equal, &["already up to date", "2.0.0"]);

        let older = packages.join("demo-1.0.0.lfp");
        write_lfp(&older, "demo", "1.0.0", b"component v1", None);
        check_refused(&older, &["not newer", "2.0.0"]);

        let odd = packages.join("demo-next.lfp");
        write_lfp(&odd, "demo", "next", b"component next", None);
        check_refused(&odd, &["cannot tell whether", "dot-separated numbers"]);

        // A tampered payload fails the shared package verification.
        let tampered = packages.join("demo-3.0.0-tampered.lfp");
        write_lfp(&tampered, "demo", "3.0.0", b"component v3", None);
        rewrite_entry(&tampered, "component.wasm", |bytes| {
            bytes[0] ^= 0x01;
        });
        let error = update_installed(
            &install_root,
            "demo",
            &tampered,
            &trust,
            "C:\\pkgs\\candidate.lfp",
        )
        .unwrap_err();
        assert!(
            error.contains("checksum mismatch for component.wasm"),
            "tampering must be detected: {error}"
        );
        assert_eq!(component(&install_root, "demo"), b"component v2");
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap(),
            registry_before
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Not a managed plugin / missing plugin: refused before reading disk.
        let error = update_installed(&install_root, "ghost", &older, &trust, "x").unwrap_err();
        assert!(error.contains("not a managed plugin"), "{error}");
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap().get("demo"),
            Some(&v2)
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Rollback refuses a missing, non-directory or wrong-version backup and
    /// leaves the newer install in place.
    #[test]
    fn rollback_refuses_a_missing_or_wrong_backup() {
        let scratch = scratch("rollback-refusals");
        let install_root = scratch.join("wasm");
        let packages = scratch.join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let trust = TrustStore::default();
        install_fixture(
            &install_root,
            &packages,
            "demo",
            "1.0.0",
            b"component v1",
            "C:\\pkgs\\demo-1.0.0.lfp",
            None,
        );
        let v2_package = packages.join("demo-2.0.0.lfp");
        write_lfp(&v2_package, "demo", "2.0.0", b"component v2", None);
        let updated = update_installed(
            &install_root,
            "demo",
            &v2_package,
            &trust,
            "C:\\pkgs\\demo-2.0.0.lfp",
        )
        .unwrap();
        let backup = install_root.join("demo.prev");

        // Wrong version in the backup folder: refused, current install kept.
        std::fs::write(backup.join("plugin.toml"), manifest("demo", "9.9.9")).unwrap();
        let error = rollback_installed(&install_root, "demo").unwrap_err();
        assert!(error.contains("holds demo 9.9.9"), "{error}");
        assert_eq!(component(&install_root, "demo"), b"component v2");
        assert!(backup.exists());

        // Missing component in the backup folder: refused too.
        std::fs::write(backup.join("plugin.toml"), manifest("demo", "1.0.0")).unwrap();
        std::fs::remove_file(backup.join("dist").join("demo.wasm")).unwrap();
        let error = rollback_installed(&install_root, "demo").unwrap_err();
        assert!(error.contains("no dist/demo.wasm"), "{error}");
        assert_eq!(component(&install_root, "demo"), b"component v2");

        // Missing backup folder: refused, nothing changed.
        std::fs::remove_dir_all(&backup).unwrap();
        let error = rollback_installed(&install_root, "demo").unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert_eq!(component(&install_root, "demo"), b"component v2");
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap(),
            updated.registry
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // A non-directory backup path is refused as well.
        std::fs::write(&backup, b"not a directory").unwrap();
        let error = rollback_installed(&install_root, "demo").unwrap_err();
        assert!(error.contains("not a directory"), "{error}");
        assert_eq!(component(&install_root, "demo"), b"component v2");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Removing managed directories moves the plugin and its backup aside;
    /// restore brings both back, finish deletes them and leaves `data/` and
    /// `cache/` untouched.
    #[test]
    fn removing_managed_dirs_can_be_undone_or_finished() {
        let scratch = scratch("remove-dirs");
        let install_root = scratch.join("wasm");
        let packages = scratch.join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let trust = TrustStore::default();
        install_fixture(
            &install_root,
            &packages,
            "demo",
            "1.0.0",
            b"component v1",
            "C:\\pkgs\\demo-1.0.0.lfp",
            None,
        );
        let v2_package = packages.join("demo-2.0.0.lfp");
        write_lfp(&v2_package, "demo", "2.0.0", b"component v2", None);
        update_installed(
            &install_root,
            "demo",
            &v2_package,
            &trust,
            "C:\\pkgs\\demo-2.0.0.lfp",
        )
        .unwrap();
        // User data and cache live beside the plugin and must survive.
        std::fs::create_dir_all(install_root.join("data").join("demo")).unwrap();
        std::fs::write(install_root.join("data").join("demo").join("kv"), b"keep").unwrap();
        std::fs::create_dir_all(install_root.join("cache").join("demo")).unwrap();
        std::fs::write(install_root.join("cache").join("demo").join("c"), b"cache").unwrap();

        let removed = RemovedManagedDirs::begin(&install_root, "demo").unwrap();
        assert!(removed.plugin_removed());
        assert!(removed.backup_removed());
        assert!(!install_root.join("demo").exists());
        assert!(!install_root.join("demo.prev").exists());
        let hidden = dotted_entries(&install_root);
        assert_eq!(hidden.len(), 2, "{hidden:?}");
        assert!(
            hidden
                .iter()
                .all(|name| name.starts_with(".uninstall-demo-"))
        );
        assert!(install_root.join("data").join("demo").join("kv").is_file());
        assert!(install_root.join("cache").join("demo").join("c").is_file());

        // Undo: both directories come back exactly as they were.
        removed.restore().unwrap();
        assert_eq!(component(&install_root, "demo"), b"component v2");
        assert_eq!(
            std::fs::read(
                install_root
                    .join("demo.prev")
                    .join("dist")
                    .join("demo.wasm")
            )
            .unwrap(),
            b"component v1"
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let registry = InstalledRegistry::load(&install_root).unwrap();
        assert_eq!(
            registry
                .get("demo")
                .unwrap()
                .previous
                .as_ref()
                .unwrap()
                .version,
            "1.0.0"
        );
        assert_eq!(registry.get("demo").unwrap().version, "2.0.0");

        // Remove for real: plugin and backup go, data and cache stay.
        let removed = RemovedManagedDirs::begin(&install_root, "demo").unwrap();
        let warnings = removed.finish();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!install_root.join("demo").exists());
        assert!(!install_root.join("demo.prev").exists());
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        assert!(install_root.join("data").join("demo").join("kv").is_file());
        assert!(install_root.join("cache").join("demo").join("c").is_file());

        // Nothing left to move: begin is a no-op and finish removes nothing.
        let removed = RemovedManagedDirs::begin(&install_root, "demo").unwrap();
        assert!(!removed.plugin_removed());
        assert!(!removed.backup_removed());
        assert!(removed.finish().is_empty());

        // Invalid ids are refused before touching anything.
        let error = RemovedManagedDirs::begin(&install_root, "../evil").unwrap_err();
        assert!(error.contains("not a valid plugin id"), "{error}");
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
