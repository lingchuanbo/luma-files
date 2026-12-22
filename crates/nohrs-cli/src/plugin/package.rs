//! Publisher keys, package verification and installed-package management for
//! the terminal: `noh plugin keygen`, `verify`, `trust`, `untrust`, `keys`,
//! `list`, `uninstall`, `update` and `rollback`.
//!
//! The package format itself lives in `nohrs_plugin_package`, shared with the
//! Settings page. Trusted keys live in `<config dir>/trusted-keys.toml`; the
//! default config directory is the active LumaFiles profile, so a key trusted
//! here is trusted by the app's package installer too. `--config-dir` points
//! a command at another profile (used by the tests, which never touch the
//! real profile).
//!
//! Installed-package metadata lives in `<install root>/installed.toml`
//! (default `<config dir>/plugins/wasm/installed.toml`), beside the managed
//! plugin folders; `--install-dir` moves both together. `list` reads it to
//! show versions, sources and signature status, `uninstall` removes only
//! plugins it records, `update` stages a newer package in a hidden folder
//! before swapping it in and keeping the replaced version as `<id>.prev`, and
//! `rollback` swaps that backup back. See `nohrs_plugin_package::installed`.

use std::cmp::Ordering;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nohrs_plugin_package::{
    InstalledPlugin, InstalledRegistry, InstalledSignature, PreviousInstall, PublicKey,
    TrustStatus, TrustStore, backup_dir, describe_recorded_signature, installed_registry_path,
    now_unix_seconds, parse_manifest, sha256_file, trusted_keys_path, unpack_package,
    verify_package,
};
use nohrs_plugins::config as plugins_file;

use super::{
    KeygenArgs, KeysArgs, ListArgs, RollbackArgs, TrustArgs, UninstallArgs, UntrustArgs,
    UpdateArgs, VerifyArgs, full, refused,
};

/// The profile config directory a command acts on: `--config-dir` when given
/// (made absolute), otherwise the active LumaFiles profile.
pub(super) fn config_dir(override_dir: Option<&Path>) -> PathBuf {
    match override_dir {
        Some(directory) => full(directory),
        None => nohrs_core::config::paths::active_config_dir(),
    }
}

/// Loads `<config dir>/trusted-keys.toml`; a missing file is an empty store,
/// a broken one is an error (never silently "no keys").
pub(super) fn load_trust(config: &Path) -> Result<TrustStore, String> {
    TrustStore::load(&trusted_keys_path(config)).map_err(|error| error.to_string())
}

/// Adds the keys named by `--trusted-key <PUBLIC_KEY>` to `store`, in memory
/// only: they are trusted for this command and nothing is written to disk.
/// The trustable name is the public key file's stem (`bobo.pub` → `bobo`).
pub(super) fn add_trusted_keys(store: &mut TrustStore, paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        let path = full(path);
        let key = PublicKey::from_file(&path).map_err(|error| error.to_string())?;
        let name = default_publisher_name(&path);
        store.trust(&name, &key);
    }
    Ok(())
}

/// The publisher name used when `--name` is not given: the public key file's
/// stem, or `Publisher` when there is none.
fn default_publisher_name(public_key_path: &Path) -> String {
    public_key_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Publisher")
        .to_owned()
}

/// What the `checksums` line of `verify`/`install` says.
pub(super) fn describe_checksums(summary: &nohrs_plugin_package::PackageSummary) -> String {
    if summary.checksums.is_empty() {
        String::from("none (legacy package without META-INF)")
    } else {
        format!(
            "{} files ok (META-INF/checksums.sha256)",
            summary.checksums.len()
        )
    }
}

/// What the `signature` line of `verify`/`install` says: always names
/// `trusted`, `untrusted` or `none` so scripts and people can tell at a
/// glance what was proven.
pub(super) fn describe_signature(status: &TrustStatus) -> String {
    match status {
        TrustStatus::Unsigned => String::from("none (unsigned package: publisher not verified)"),
        TrustStatus::ChecksumsOnly => String::from("none (checksums only: publisher not verified)"),
        TrustStatus::SignedTrusted { name, fingerprint } => {
            format!("valid: trusted \"{name}\" ({fingerprint})")
        }
        TrustStatus::SignedUntrusted { fingerprint } => {
            format!("valid: untrusted ({fingerprint})")
        }
    }
}

/// Prints a warning line when the package is not signed by a trusted key.
pub(super) fn warn_untrusted(output: &mut dyn Write, status: &TrustStatus) -> io::Result<()> {
    match status {
        TrustStatus::Unsigned => writeln!(
            output,
            "warning   the package is unsigned and has no checksums; the publisher cannot be verified"
        ),
        TrustStatus::ChecksumsOnly => writeln!(
            output,
            "warning   the package is not signed; checksums only detect corruption, the publisher cannot be verified"
        ),
        TrustStatus::SignedUntrusted { fingerprint } => writeln!(
            output,
            "warning   the publisher key {fingerprint} is not trusted; pass --trusted-key <PUBLIC_KEY> or run `noh plugin trust <PUBLIC_KEY>`"
        ),
        TrustStatus::SignedTrusted { .. } => Ok(()),
    }
}

/// The refusal for `--require-signature` when the package is not signed by a
/// trusted key.
pub(super) fn refuse_not_trusted(output: &mut dyn Write, status: &TrustStatus) -> io::Result<u8> {
    let why = match status {
        TrustStatus::SignedUntrusted { fingerprint } => format!(
            "the publisher key {fingerprint} is not trusted (--require-signature); pass --trusted-key <PUBLIC_KEY> or run `noh plugin trust <PUBLIC_KEY>`"
        ),
        _ => String::from(
            "the package is not signed (--require-signature); sign it with `noh plugin pack --sign <PRIVATE_KEY>`",
        ),
    };
    refused(output, &why)
}

/// [`super::Command::Keygen`]: generate an Ed25519 key pair, write the
/// private seed and the public key beside it, and print the fingerprint and
/// the commands that use it.
pub(super) fn keygen(args: &KeygenArgs, output: &mut dyn Write) -> io::Result<u8> {
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(nohrs_plugin_package::DEFAULT_PRIVATE_KEY_FILE));
    let private_key = full(&out);
    let key = match nohrs_plugin_package::SigningKey::generate() {
        Ok(key) => key,
        Err(error) => return refused(output, &error.to_string()),
    };
    let files = match nohrs_plugin_package::write_key_pair(&private_key, &key, args.force) {
        Ok(files) => files,
        Err(error) => return refused(output, &error.to_string()),
    };
    writeln!(
        output,
        "private   {} (32-byte Ed25519 seed as 64 hex characters; keep it secret)",
        files.private_key.display()
    )?;
    writeln!(output, "public    {}", files.public_key.display())?;
    writeln!(output, "public key {}", files.public.to_hex())?;
    writeln!(
        output,
        "fingerprint {} (the app shows {})",
        files.public.fingerprint(),
        files.public.short_fingerprint()
    )?;
    writeln!(
        output,
        "trust     noh plugin trust {} --name \"Your Name\"",
        files.public_key.display()
    )?;
    writeln!(
        output,
        "sign      noh plugin pack --sign {}",
        files.private_key.display()
    )?;
    Ok(0)
}

/// [`super::Command::Verify`]: verify checksums and signature without
/// installing; exits 1 for a tampered/invalid package, and — with
/// `--require-signature` — for an unsigned or untrusted one.
pub(super) fn verify(args: &VerifyArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let mut trust = match load_trust(&config) {
        Ok(trust) => trust,
        Err(error) => return refused(output, &error),
    };
    if let Err(error) = add_trusted_keys(&mut trust, &args.trusted_key) {
        return refused(output, &error);
    }
    let package = full(&args.file);
    let summary = match verify_package(&package, &trust) {
        Ok(summary) => summary,
        Err(error) => return refused(output, &error.to_string()),
    };
    writeln!(output, "package   {}", package.display())?;
    writeln!(
        output,
        "plugin    {} {} (api {}; kinds: {})",
        summary.manifest.id,
        summary.manifest.version,
        summary.manifest.api,
        summary.manifest.kinds.join(", ")
    )?;
    writeln!(output, "checksums {}", describe_checksums(&summary))?;
    writeln!(output, "signature {}", describe_signature(&summary.status))?;
    warn_untrusted(output, &summary.status)?;
    if args.require_signature && !summary.status.is_trusted() {
        return refuse_not_trusted(output, &summary.status);
    }
    Ok(0)
}

/// [`super::Command::Trust`]: add (or rename) a publisher key in
/// `<config dir>/trusted-keys.toml`.
pub(super) fn trust(args: &TrustArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let store_path = trusted_keys_path(&config);
    let public_key_path = full(&args.public_key);
    let key = match PublicKey::from_file(&public_key_path) {
        Ok(key) => key,
        Err(error) => return refused(output, &error.to_string()),
    };
    let name = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| default_publisher_name(&public_key_path));
    let mut store = match TrustStore::load(&store_path) {
        Ok(store) => store,
        Err(error) => return refused(output, &error.to_string()),
    };
    store.trust(&name, &key);
    if let Err(error) = store.save(&store_path) {
        return refused(output, &error.to_string());
    }
    writeln!(output, "trusted   {name} ({})", key.fingerprint())?;
    writeln!(output, "public key {}", key.to_hex())?;
    writeln!(output, "store     {}", store_path.display())?;
    Ok(0)
}

/// [`super::Command::Untrust`]: remove a key by full fingerprint, unique
/// fingerprint prefix or exact name.
pub(super) fn untrust(args: &UntrustArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let store_path = trusted_keys_path(&config);
    let mut store = match TrustStore::load(&store_path) {
        Ok(store) => store,
        Err(error) => return refused(output, &error.to_string()),
    };
    let removed = match store.untrust(&args.fingerprint) {
        Ok(removed) => removed,
        Err(error) => return refused(output, &error.to_string()),
    };
    if let Err(error) = store.save(&store_path) {
        return refused(output, &error.to_string());
    }
    writeln!(
        output,
        "untrusted {} ({})",
        removed.name, removed.fingerprint
    )?;
    writeln!(output, "store     {}", store_path.display())?;
    Ok(0)
}

/// [`super::Command::Keys`]: list the trusted publisher keys, if any.
pub(super) fn keys(args: &KeysArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let store_path = trusted_keys_path(&config);
    let store = match TrustStore::load(&store_path) {
        Ok(store) => store,
        Err(error) => return refused(output, &error.to_string()),
    };
    writeln!(output, "store     {}", store_path.display())?;
    writeln!(output, "count     {}", store.len())?;
    for key in store.entries() {
        writeln!(output, "key       {}  {}", key.fingerprint, key.name)?;
    }
    if store.is_empty() {
        writeln!(output, "keys      (none)")?;
    }
    Ok(0)
}

/// The install root a package command acts on: `--install-dir` when given
/// (made absolute), otherwise `<config dir>/plugins/wasm`.
fn install_root_for(config: &Path, override_dir: Option<&Path>) -> PathBuf {
    match override_dir {
        Some(dir) => full(dir),
        None => config.join("plugins").join("wasm"),
    }
}

/// The `plugins.toml` a package command acts on: `--plugins-file` when given
/// (made absolute), otherwise `<config dir>/plugins.toml`.
fn plugins_path_for(config: &Path, override_file: Option<&Path>) -> PathBuf {
    match override_file {
        Some(file) => full(file),
        None => config.join("plugins.toml"),
    }
}

/// A short unique suffix for temporary folder and trash names: process id
/// plus the current time in nanoseconds.
fn unique_suffix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// Reads a UTF-8 text file with `File::open` + `read_to_string` (the
/// app-wide ban is on `std::fs::read_to_string`).
fn read_text(path: &Path) -> Result<String, String> {
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?
        .read_to_string(&mut text)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(text)
}

/// Whether two paths name the same place: canonical paths when both exist,
/// otherwise absolute paths, compared case-insensitively on Windows.
fn same_location(left: &Path, right: &Path) -> bool {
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
fn check_inside_install_root(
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
fn ensure_recorded_dir(metadata: &InstalledPlugin, expected_dir: &Path) -> Result<(), String> {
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

/// Refuses to unregister/update/roll back a `[[wasm]]` entry for `id` when it
/// points somewhere other than the managed folder (for example a dev build
/// that reused the id): the managed folder is never the entry's path then.
fn ensure_plugins_entry_matches(
    plugins: &plugins_file::PluginsFile,
    plugins_path: &Path,
    id: &str,
    expected_dir: &Path,
) -> Result<(), String> {
    for entry in plugins.wasm.iter().filter(|plugin| plugin.id == id) {
        let entry_path = if entry.path.is_absolute() {
            entry.path.clone()
        } else {
            match plugins_path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.join(&entry.path),
                _ => entry.path.clone(),
            }
        };
        if !same_location(&entry_path, expected_dir) {
            return Err(format!(
                "the plugins.toml entry for {id} points to {}, not the managed install directory {}; refusing to change it (fix the entry or pass the matching --plugins-file)",
                entry.path.display(),
                expected_dir.display()
            ));
        }
    }
    Ok(())
}

/// Writes the metadata lines of one managed plugin: source, package SHA-256,
/// signature status and, when a rollback point exists, the previous version.
fn write_metadata_lines(output: &mut dyn Write, record: &InstalledPlugin) -> io::Result<()> {
    writeln!(output, "source    {}", record.source)?;
    writeln!(output, "sha256    {}", record.sha256)?;
    writeln!(output, "signature {}", describe_recorded_signature(record))?;
    if let Some(previous) = &record.previous {
        writeln!(
            output,
            "previous  {} (backup {})",
            previous.version, previous.backup_dir
        )?;
    }
    Ok(())
}

/// The package to install for `noh plugin update <ID>`: `--from` when given,
/// otherwise the recorded source when it is a local `.lfp` file (a
/// `settings:` prefix is stripped). URLs and other sources are refused with
/// a clear message; downloading is not implemented yet.
fn resolve_update_package(from: Option<&Path>, recorded_source: &str) -> Result<PathBuf, String> {
    if let Some(from) = from {
        if from.to_string_lossy().contains("://") {
            return Err(String::from(
                "downloading updates from URL is not implemented yet; --from takes a local .lfp file",
            ));
        }
        return Ok(full(from));
    }
    let source = recorded_source
        .strip_prefix("settings:")
        .unwrap_or(recorded_source);
    if source.contains("://") {
        return Err(format!(
            "downloading updates from URL is not implemented yet (recorded source: {recorded_source}); pass --from <FILE>"
        ));
    }
    let path = Path::new(source);
    if source.is_empty() || !path.is_file() {
        return Err(format!(
            "cannot update from the recorded source {recorded_source:?}: it is not a local .lfp file that exists; pass --from <FILE>"
        ));
    }
    Ok(full(path))
}

/// Compares two dot-separated numeric versions (`0.2.0` > `0.1.0`, `1.0` ==
/// `1.0.0`). Anything else (pre-release suffixes, letters, empty parts) is a
/// clear error rather than a guess.
fn compare_versions(candidate: &str, installed: &str) -> Result<Ordering, String> {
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

/// [`super::Command::List`]: list every `[[wasm]]` entry in `plugins.toml`
/// in order, with its installed-package metadata when the plugin is managed
/// (recorded in `<install root>/installed.toml`). Registry entries whose id
/// is no longer in `plugins.toml` follow as `unregistered managed` rows, so
/// leftovers can still be uninstalled.
///
/// Missing files are empty lists. A corrupt registry or unreadable
/// `plugins.toml` is refused with exit 1; an empty list prints
/// `plugins   (none)` and still exits 0.
pub(super) fn list(args: &ListArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let install_root = install_root_for(&config, args.install_dir.as_deref());
    let plugins_path = plugins_path_for(&config, args.plugins_file.as_deref());
    let registry_path = installed_registry_path(&install_root);
    let registry = match InstalledRegistry::load(&install_root) {
        Ok(registry) => registry,
        Err(error) => return refused(output, &error.to_string()),
    };
    let plugins = match plugins_file::load(&plugins_path) {
        Ok(plugins) => plugins,
        Err(error) => {
            return refused(
                output,
                &format!("cannot read {}: {error}", plugins_path.display()),
            );
        }
    };

    let mut rows: Vec<(
        &str,
        Option<&plugins_file::WasmPlugin>,
        Option<&InstalledPlugin>,
    )> = Vec::new();
    for entry in &plugins.wasm {
        rows.push((entry.id.as_str(), Some(entry), registry.get(&entry.id)));
    }
    for record in registry.plugins() {
        if !plugins.wasm.iter().any(|entry| entry.id == record.id) {
            rows.push((record.id.as_str(), None, Some(record)));
        }
    }

    writeln!(output, "root      {}", install_root.display())?;
    writeln!(output, "registry  {}", registry_path.display())?;
    writeln!(output, "file      {}", plugins_path.display())?;
    writeln!(output, "count     {}", rows.len())?;
    if rows.is_empty() {
        writeln!(output, "plugins   (none)")?;
        return Ok(0);
    }
    for (id, entry, record) in rows {
        match (entry, record) {
            (Some(entry), Some(record)) => {
                let state = if entry.enabled { "enabled" } else { "disabled" };
                writeln!(
                    output,
                    "plugin    {id} {}  {state}  managed",
                    record.version
                )?;
                writeln!(output, "path      {}", entry.path.display())?;
                write_metadata_lines(output, record)?;
            }
            (Some(entry), None) => {
                let state = if entry.enabled { "enabled" } else { "disabled" };
                writeln!(
                    output,
                    "plugin    {id}  -  {state}  managed: no (dev/unmanaged)"
                )?;
                writeln!(output, "path      {}", entry.path.display())?;
                writeln!(output, "source    -")?;
                writeln!(output, "sha256    -")?;
                writeln!(output, "signature none (not recorded)")?;
            }
            (None, Some(record)) => {
                let dir = record
                    .install_dir
                    .clone()
                    .unwrap_or_else(|| install_root.join(id));
                writeln!(
                    output,
                    "plugin    {id} {}  unregistered  managed",
                    record.version
                )?;
                writeln!(output, "path      {}", dir.display())?;
                write_metadata_lines(output, record)?;
            }
            (None, None) => {}
        }
    }
    Ok(0)
}

/// [`super::Command::Uninstall`]: remove a plugin installed from an `.lfp`.
///
/// Only plugins recorded in `<install root>/installed.toml` can be
/// uninstalled, and only when the recorded install directory is the managed
/// `<install root>/<id>` folder (canonicalised inside the install root) and
/// any `[[wasm]]` entry for the id points at that folder. Dev/unmanaged
/// entries are refused and left untouched. The install folder and its
/// `<id>.prev` rollback backup are removed, the `[[wasm]]` entry is taken out
/// of `plugins.toml` (other entries are preserved) and the metadata entry is
/// removed. `data/<id>` and `cache/<id>` are kept unless `--purge` is given.
///
/// The folder moves to a hidden trash name inside the install root before
/// `plugins.toml` and the registry are written, and is moved back if either
/// write fails, so a failed uninstall leaves the plugin installed.
pub(super) fn uninstall(args: &UninstallArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let install_root = install_root_for(&config, args.install_dir.as_deref());
    let plugins_path = plugins_path_for(&config, args.plugins_file.as_deref());
    let registry_path = installed_registry_path(&install_root);
    let id = args.id.as_str();

    let mut registry = match InstalledRegistry::load(&install_root) {
        Ok(registry) => registry,
        Err(error) => return refused(output, &error.to_string()),
    };
    let Some(metadata) = registry.get(id).cloned() else {
        return refused(
            output,
            &format!(
                "{id} is not a managed plugin installed from a .lfp; refusing to uninstall it (dev/unmanaged entries and their files are left alone)"
            ),
        );
    };
    let expected_dir = install_root.join(id);
    if let Err(why) = ensure_recorded_dir(&metadata, &expected_dir) {
        return refused(output, &why);
    }
    let mut plugins = match plugins_file::load(&plugins_path) {
        Ok(plugins) => plugins,
        Err(error) => {
            return refused(
                output,
                &format!("cannot read {}: {error}", plugins_path.display()),
            );
        }
    };
    if let Err(why) = ensure_plugins_entry_matches(&plugins, &plugins_path, id, &expected_dir) {
        return refused(output, &why);
    }

    let backup = match backup_dir(&install_root, id) {
        Some(backup) => backup,
        None => return refused(output, &format!("{id:?} is not a valid plugin id")),
    };
    // Inspect what is about to be moved: only real directories directly
    // inside the install root are touched (junctions/symlinks resolving
    // elsewhere are refused before any rename).
    let dir_meta = match std::fs::symlink_metadata(&expected_dir) {
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", expected_dir.display()),
            );
        }
    };
    let dir_exists = match &dir_meta {
        Some(meta) => {
            if !meta.is_dir() {
                return refused(
                    output,
                    &format!(
                        "{} is not a directory; refusing to uninstall {id}",
                        expected_dir.display()
                    ),
                );
            }
            if let Err(why) = check_inside_install_root(&install_root, &expected_dir, id) {
                return refused(output, &why);
            }
            true
        }
        None => false,
    };
    let prev_meta = match std::fs::symlink_metadata(&backup) {
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", backup.display()),
            );
        }
    };
    let prev_exists = match &prev_meta {
        Some(meta) => {
            if !meta.is_dir() {
                return refused(
                    output,
                    &format!(
                        "the rollback backup path {} is not a directory; refusing to uninstall {id}",
                        backup.display()
                    ),
                );
            }
            if let Err(why) =
                check_inside_install_root(&install_root, &backup, &format!("{id}.prev"))
            {
                return refused(output, &why);
            }
            true
        }
        None => false,
    };

    let data_dir = install_root.join("data").join(id);
    let cache_dir = install_root.join("cache").join(id);
    if args.purge {
        for (parent_name, dir) in [("data", &data_dir), ("cache", &cache_dir)] {
            if std::fs::symlink_metadata(dir).is_ok() {
                let parent = install_root.join(parent_name);
                if let Err(why) = check_inside_install_root(&parent, dir, id) {
                    return refused(output, &why);
                }
            }
        }
    }

    let suffix = unique_suffix();
    let trash_plugin = install_root.join(format!(".uninstall-{id}-{suffix}-plugin"));
    let trash_prev = install_root.join(format!(".uninstall-{id}-{suffix}-prev"));
    let mut moved_plugin = false;
    let mut moved_prev = false;
    if dir_exists {
        if let Err(error) = std::fs::rename(&expected_dir, &trash_plugin) {
            return refused(
                output,
                &format!(
                    "cannot remove {}: {error} (close LumaFiles or anything using its files and retry; nothing was changed)",
                    expected_dir.display()
                ),
            );
        }
        moved_plugin = true;
    }
    if prev_exists {
        if let Err(error) = std::fs::rename(&backup, &trash_prev) {
            if moved_plugin {
                let _ = std::fs::rename(&trash_plugin, &expected_dir);
            }
            return refused(
                output,
                &format!(
                    "cannot remove the rollback backup {}: {error}; nothing was changed",
                    backup.display()
                ),
            );
        }
        moved_prev = true;
    }
    let restore_dirs = || {
        if moved_prev {
            let _ = std::fs::rename(&trash_prev, &backup);
        }
        if moved_plugin {
            let _ = std::fs::rename(&trash_plugin, &expected_dir);
        }
    };

    let before = plugins.clone();
    let had_entry = {
        let count = plugins.wasm.len();
        plugins.wasm.retain(|plugin| plugin.id != id);
        count != plugins.wasm.len()
    };
    if had_entry && let Err(error) = plugins_file::save(&plugins_path, &plugins) {
        restore_dirs();
        return refused(
            output,
            &format!(
                "cannot write {}: {error}; the plugin was left installed",
                plugins_path.display()
            ),
        );
    }
    registry.remove(id);
    if let Err(error) = registry.save(&install_root) {
        if had_entry {
            let _ = plugins_file::save(&plugins_path, &before);
        }
        restore_dirs();
        return refused(
            output,
            &format!(
                "cannot write {}: {error}; the plugin was left installed",
                registry_path.display()
            ),
        );
    }

    if moved_plugin {
        writeln!(
            output,
            "removed   {} ({id} {})",
            expected_dir.display(),
            metadata.version
        )?;
    } else {
        writeln!(
            output,
            "removed   {} (already absent)",
            expected_dir.display()
        )?;
    }
    if moved_prev {
        writeln!(output, "removed   {} (rollback backup)", backup.display())?;
    }
    if had_entry {
        writeln!(output, "unregistered {id} from {}", plugins_path.display())?;
    } else {
        writeln!(
            output,
            "unregistered {id} (no entry in {})",
            plugins_path.display()
        )?;
    }

    let mut incomplete = false;
    for (moved, trash, label) in [
        (moved_plugin, &trash_plugin, "plugin files"),
        (moved_prev, &trash_prev, "rollback backup"),
    ] {
        if !moved {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(trash) {
            incomplete = true;
            writeln!(
                output,
                "warning   could not delete {label} at {}: {error}; remove it by hand",
                trash.display()
            )?;
        }
    }
    if args.purge {
        for (label, dir) in [("data", &data_dir), ("cache", &cache_dir)] {
            match std::fs::symlink_metadata(dir) {
                Ok(_) => match std::fs::remove_dir_all(dir) {
                    Ok(()) => writeln!(output, "purged {label} {}", dir.display())?,
                    Err(error) => {
                        incomplete = true;
                        writeln!(
                            output,
                            "warning   could not purge {label} {}: {error}; remove it by hand",
                            dir.display()
                        )?;
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    writeln!(output, "purged {label} {} (not present)", dir.display())?;
                }
                Err(error) => {
                    incomplete = true;
                    writeln!(
                        output,
                        "warning   could not inspect {label} {}: {error}",
                        dir.display()
                    )?;
                }
            }
        }
    } else {
        writeln!(output, "kept data {}", data_dir.display())?;
        writeln!(output, "kept cache {}", cache_dir.display())?;
    }
    writeln!(
        output,
        "note      restart LumaFiles or save the Settings page so it drops the cached plugin root/host for {id}"
    )?;
    Ok(if incomplete { 1 } else { 0 })
}

/// [`super::Command::Update`]: replace a managed plugin with a newer package,
/// keeping exactly one rollback backup.
///
/// The package is verified (same rules as `install`: integrity, signature and
/// trust; `--require-signature` / `--trusted-key` apply) and must carry the
/// same id and a strictly higher dot-separated numeric version. Equal
/// versions print `up to date <id> <version> (nothing changed)` and exit 0;
/// older versions and unparseable versions are refused. Nothing is written
/// until all checks pass.
///
/// The new package is unpacked into a hidden staging folder inside the
/// install root. Only then are the folders swapped: the current `<id>` becomes
/// `<id>.prev` (replacing the older backup, if any), the staged version moves
/// to `<id>`, and the registry is saved with `previous` recording the
/// replaced version. Any failure moves the folders back. `plugins.toml` is
/// not rewritten: the entry keeps pointing at `<id>`.
pub(super) fn update(args: &UpdateArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let install_root = install_root_for(&config, args.install_dir.as_deref());
    let plugins_path = plugins_path_for(&config, args.plugins_file.as_deref());
    let registry_path = installed_registry_path(&install_root);
    let id = args.id.as_str();

    let mut registry = match InstalledRegistry::load(&install_root) {
        Ok(registry) => registry,
        Err(error) => return refused(output, &error.to_string()),
    };
    let Some(metadata) = registry.get(id).cloned() else {
        return refused(
            output,
            &format!(
                "{id} is not a managed plugin installed from a .lfp; only managed plugins can be updated (install the package with `noh plugin install` first)"
            ),
        );
    };
    let expected_dir = install_root.join(id);
    if let Err(why) = ensure_recorded_dir(&metadata, &expected_dir) {
        return refused(output, &why);
    }

    let package = match resolve_update_package(args.from.as_deref(), &metadata.source) {
        Ok(package) => package,
        Err(why) => return refused(output, &why),
    };
    let mut trust = match load_trust(&config) {
        Ok(trust) => trust,
        Err(error) => return refused(output, &error),
    };
    if let Err(error) = add_trusted_keys(&mut trust, &args.trusted_key) {
        return refused(output, &error);
    }
    let summary = match verify_package(&package, &trust) {
        Ok(summary) => summary,
        Err(error) => return refused(output, &error.to_string()),
    };
    writeln!(output, "package   {}", package.display())?;
    writeln!(
        output,
        "plugin    {} {} (api {}; kinds: {})",
        summary.manifest.id,
        summary.manifest.version,
        summary.manifest.api,
        summary.manifest.kinds.join(", ")
    )?;
    writeln!(output, "checksums {}", describe_checksums(&summary))?;
    writeln!(output, "signature {}", describe_signature(&summary.status))?;
    warn_untrusted(output, &summary.status)?;
    if args.require_signature && !summary.status.is_trusted() {
        return refuse_not_trusted(output, &summary.status);
    }
    if summary.manifest.id != id {
        return refused(
            output,
            &format!(
                "the package is for plugin {:?}, not the installed plugin {id:?}; nothing was changed",
                summary.manifest.id
            ),
        );
    }
    match compare_versions(&summary.manifest.version, &metadata.version) {
        Err(why) => {
            return refused(
                output,
                &format!(
                    "cannot tell whether {} is newer than {id} {}: {why}; nothing was changed",
                    summary.manifest.version, metadata.version
                ),
            );
        }
        Ok(Ordering::Equal) => {
            writeln!(
                output,
                "up to date {id} {} (nothing changed)",
                metadata.version
            )?;
            return Ok(0);
        }
        Ok(Ordering::Less) => {
            return refused(
                output,
                &format!(
                    "{} {} is not newer than the installed {id} {}; use `noh plugin rollback {id}` for the previous version or pass a newer package (nothing was changed)",
                    summary.manifest.id, summary.manifest.version, metadata.version
                ),
            );
        }
        Ok(Ordering::Greater) => {}
    }

    let package_sha256 = match sha256_file(&package) {
        Ok(sha256) => sha256,
        Err(error) => return refused(output, &error.to_string()),
    };
    let plugins = match plugins_file::load(&plugins_path) {
        Ok(plugins) => plugins,
        Err(error) => {
            return refused(
                output,
                &format!("cannot read {}: {error}", plugins_path.display()),
            );
        }
    };
    if let Err(why) = ensure_plugins_entry_matches(&plugins, &plugins_path, id, &expected_dir) {
        return refused(output, &why);
    }
    match std::fs::symlink_metadata(&expected_dir) {
        Ok(meta) if meta.is_dir() => {
            if let Err(why) = check_inside_install_root(&install_root, &expected_dir, id) {
                return refused(output, &why);
            }
        }
        Ok(_) => {
            return refused(
                output,
                &format!(
                    "{} is not a directory; refusing to update {id}",
                    expected_dir.display()
                ),
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return refused(
                output,
                &format!(
                    "the installed directory {} is missing; run `noh plugin uninstall {id}` and install the package again",
                    expected_dir.display()
                ),
            );
        }
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", expected_dir.display()),
            );
        }
    }
    let backup = match backup_dir(&install_root, id) {
        Some(backup) => backup,
        None => return refused(output, &format!("{id:?} is not a valid plugin id")),
    };
    let old_backup_exists = match std::fs::symlink_metadata(&backup) {
        Ok(meta) => {
            if !meta.is_dir() {
                return refused(
                    output,
                    &format!(
                        "the rollback backup path {} is not a directory; refusing to update {id}",
                        backup.display()
                    ),
                );
            }
            if let Err(why) =
                check_inside_install_root(&install_root, &backup, &format!("{id}.prev"))
            {
                return refused(output, &why);
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", backup.display()),
            );
        }
    };

    // Stage the verified package in a hidden folder inside the install root;
    // nothing the app loads has changed yet if unpacking fails.
    let suffix = unique_suffix();
    let temp_root = install_root.join(format!(".update-{id}-{suffix}"));
    let staged = match unpack_package(&package, &temp_root, &trust) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp_root);
            return refused(output, &error.to_string());
        }
    };
    if staged.id() != id
        || staged.summary.manifest.version != summary.manifest.version
        || staged.status() != &summary.status
    {
        let changed_id = staged.id().to_owned();
        let changed_version = staged.summary.manifest.version.clone();
        let _ = std::fs::remove_dir_all(&temp_root);
        return refused(
            output,
            &format!(
                "the package changed while it was being verified (expected {id} {}, got {changed_id} {changed_version}); nothing was changed",
                summary.manifest.version
            ),
        );
    }
    let new_version = staged.summary.manifest.version.clone();
    let new_status = staged.status().clone();
    let staged_dir = staged.final_dir.clone();

    // Swap: old backup aside, current -> `<id>.prev`, staged -> `<id>`.
    let old_backup_aside = install_root.join(format!(".update-{id}-{suffix}-old-prev"));
    let mut previous_aside = false;
    if old_backup_exists {
        if let Err(error) = std::fs::rename(&backup, &old_backup_aside) {
            let _ = std::fs::remove_dir_all(&temp_root);
            return refused(
                output,
                &format!("cannot set the old rollback backup aside: {error}; nothing was changed"),
            );
        }
        previous_aside = true;
    }
    if let Err(error) = std::fs::rename(&expected_dir, &backup) {
        if previous_aside {
            let _ = std::fs::rename(&old_backup_aside, &backup);
        }
        let _ = std::fs::remove_dir_all(&temp_root);
        return refused(
            output,
            &format!("cannot move the current install aside: {error}; nothing was changed"),
        );
    }
    if let Err(error) = std::fs::rename(&staged_dir, &expected_dir) {
        let restored = std::fs::rename(&backup, &expected_dir).is_ok();
        if previous_aside {
            let _ = std::fs::rename(&old_backup_aside, &backup);
        }
        let _ = std::fs::remove_dir_all(&temp_root);
        let detail = if restored {
            "the previous install was restored"
        } else {
            "the previous install is still at the backup path"
        };
        return refused(
            output,
            &format!(
                "cannot place the new version at {}: {error}; {detail}",
                expected_dir.display()
            ),
        );
    }

    let mut record = InstalledPlugin::from_verified(
        id,
        &new_version,
        &new_status,
        &expected_dir,
        package.display().to_string(),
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
    registry.upsert(record);
    if let Err(error) = registry.save(&install_root) {
        // Undo the swap: new version back into the staging folder, old
        // current back from the backup, old backup back from its aside name.
        let new_aside = temp_root.join(id);
        let moved_new = std::fs::rename(&expected_dir, &new_aside).is_ok();
        let restored_old = moved_new && std::fs::rename(&backup, &expected_dir).is_ok();
        let previous_restored = if restored_old && previous_aside {
            std::fs::rename(&old_backup_aside, &backup).is_ok()
        } else {
            true
        };
        let _ = std::fs::remove_dir_all(&temp_root);
        if !(moved_new && restored_old && previous_restored) {
            return refused(
                output,
                &format!(
                    "cannot write {}: {error}; undoing the update also failed (new files may remain at {}, old install at {}, old backup at {}); repair the directories by hand",
                    registry_path.display(),
                    new_aside.display(),
                    backup.display(),
                    old_backup_aside.display()
                ),
            );
        }
        return refused(
            output,
            &format!(
                "cannot write {}: {error}; the update was undone and the previous install is still in place",
                registry_path.display()
            ),
        );
    }

    let _ = std::fs::remove_dir_all(&temp_root);
    if previous_aside && let Err(error) = std::fs::remove_dir_all(&old_backup_aside) {
        writeln!(
            output,
            "warning   could not remove the superseded backup at {}: {error}; remove it by hand",
            old_backup_aside.display()
        )?;
    }
    writeln!(
        output,
        "updated   {id} {} -> {new_version}",
        metadata.version
    )?;
    writeln!(
        output,
        "backup    {} (rollback with `noh plugin rollback {id}`)",
        backup.display()
    )?;
    writeln!(
        output,
        "note      content columns and F3 viewers pick up the updated plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart"
    )?;
    Ok(0)
}

/// [`super::Command::Rollback`]: swap the `<id>.prev` backup kept by the last
/// successful `update` back into place.
///
/// Requires recorded `previous` metadata and an existing `<id>.prev` folder
/// inside the install root whose own `plugin.toml` names the recorded id and
/// version (and which holds `dist/<id>.wasm`). The current install is moved to
/// a hidden folder, the backup becomes `<id>`, the metadata returns to the
/// previous version with `previous` cleared, and the rolled-back-from folder
/// is deleted. A registry write failure restores both folders. Rollback is
/// one-way: rolling forward means running `update` with the newer package
/// again.
pub(super) fn rollback(args: &RollbackArgs, output: &mut dyn Write) -> io::Result<u8> {
    let config = config_dir(args.config_dir.as_deref());
    let install_root = install_root_for(&config, args.install_dir.as_deref());
    let plugins_path = plugins_path_for(&config, args.plugins_file.as_deref());
    let registry_path = installed_registry_path(&install_root);
    let id = args.id.as_str();

    let mut registry = match InstalledRegistry::load(&install_root) {
        Ok(registry) => registry,
        Err(error) => return refused(output, &error.to_string()),
    };
    let Some(metadata) = registry.get(id).cloned() else {
        return refused(
            output,
            &format!(
                "{id} is not a managed plugin installed from a .lfp; only managed plugins can be rolled back"
            ),
        );
    };
    let expected_dir = install_root.join(id);
    if let Err(why) = ensure_recorded_dir(&metadata, &expected_dir) {
        return refused(output, &why);
    }
    let Some(previous) = metadata.previous.clone() else {
        return refused(
            output,
            &format!(
                "{id} has no previous version to roll back to; only a completed `noh plugin update` keeps one backup"
            ),
        );
    };
    let backup = match backup_dir(&install_root, id) {
        Some(backup) => backup,
        None => return refused(output, &format!("{id:?} is not a valid plugin id")),
    };
    let backup_meta = match std::fs::symlink_metadata(&backup) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return refused(
                output,
                &format!(
                    "the backup directory {} is missing; cannot roll back {id}",
                    backup.display()
                ),
            );
        }
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", backup.display()),
            );
        }
    };
    if !backup_meta.is_dir() {
        return refused(
            output,
            &format!(
                "the backup path {} is not a directory; cannot roll back {id}",
                backup.display()
            ),
        );
    }
    if let Err(why) = check_inside_install_root(&install_root, &backup, &format!("{id}.prev")) {
        return refused(output, &why);
    }
    // The backup must be the recorded version, not an arbitrary folder that
    // happens to sit at `<id>.prev`.
    let manifest_text = match read_text(&backup.join("plugin.toml")) {
        Ok(text) => text,
        Err(error) => {
            return refused(
                output,
                &format!(
                    "the backup directory {} is not a usable {id} install: {error}",
                    backup.display()
                ),
            );
        }
    };
    let manifest = match parse_manifest(&manifest_text) {
        Ok(manifest) => manifest,
        Err(error) => {
            return refused(
                output,
                &format!(
                    "the backup directory {} is not a usable {id} install: {error}",
                    backup.display()
                ),
            );
        }
    };
    if manifest.id != id || manifest.version != previous.version {
        return refused(
            output,
            &format!(
                "the backup directory {} holds {} {}, not the recorded {id} {}; refusing to roll back",
                backup.display(),
                manifest.id,
                manifest.version,
                previous.version
            ),
        );
    }
    if !backup.join("dist").join(format!("{id}.wasm")).is_file() {
        return refused(
            output,
            &format!(
                "the backup directory {} has no dist/{id}.wasm component; refusing to roll back",
                backup.display()
            ),
        );
    }
    let plugins = match plugins_file::load(&plugins_path) {
        Ok(plugins) => plugins,
        Err(error) => {
            return refused(
                output,
                &format!("cannot read {}: {error}", plugins_path.display()),
            );
        }
    };
    if let Err(why) = ensure_plugins_entry_matches(&plugins, &plugins_path, id, &expected_dir) {
        return refused(output, &why);
    }
    let current_exists = match std::fs::symlink_metadata(&expected_dir) {
        Ok(meta) => {
            if !meta.is_dir() {
                return refused(
                    output,
                    &format!(
                        "{} is not a directory; refusing to roll back {id}",
                        expected_dir.display()
                    ),
                );
            }
            if let Err(why) = check_inside_install_root(&install_root, &expected_dir, id) {
                return refused(output, &why);
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return refused(
                output,
                &format!("cannot inspect {}: {error}", expected_dir.display()),
            );
        }
    };

    let suffix = unique_suffix();
    let old_current = install_root.join(format!(".rollback-{id}-{suffix}-current"));
    let mut current_moved = false;
    if current_exists {
        if let Err(error) = std::fs::rename(&expected_dir, &old_current) {
            return refused(
                output,
                &format!("cannot move the current install aside: {error}; nothing was changed"),
            );
        }
        current_moved = true;
    }
    if let Err(error) = std::fs::rename(&backup, &expected_dir) {
        if current_moved {
            let _ = std::fs::rename(&old_current, &expected_dir);
        }
        return refused(
            output,
            &format!(
                "cannot restore the backup to {}: {error}; nothing was changed",
                expected_dir.display()
            ),
        );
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
    let signature_text = describe_recorded_signature(&restored);
    registry.upsert(restored);
    if let Err(error) = registry.save(&install_root) {
        // Undo the swap: restored old version back to the backup folder, the
        // rolled-back-from install back to `<id>`.
        let restored_backup = std::fs::rename(&expected_dir, &backup).is_ok();
        let restored_current = if current_moved {
            restored_backup && std::fs::rename(&old_current, &expected_dir).is_ok()
        } else {
            true
        };
        if !(restored_backup && restored_current) {
            return refused(
                output,
                &format!(
                    "cannot write {}: {error}; undoing the rollback also failed (backup at {}, old install at {}); move the directories back by hand",
                    registry_path.display(),
                    backup.display(),
                    old_current.display()
                ),
            );
        }
        return refused(
            output,
            &format!(
                "cannot write {}: {error}; the rollback was undone and the newer version is still installed",
                registry_path.display()
            ),
        );
    }

    let mut incomplete = false;
    if current_moved && let Err(error) = std::fs::remove_dir_all(&old_current) {
        incomplete = true;
        writeln!(
            output,
            "warning   could not delete the rolled-back-from install at {}: {error}; remove it by hand",
            old_current.display()
        )?;
    }
    writeln!(
        output,
        "rolled back {id} {} -> {}",
        metadata.version, previous.version
    )?;
    writeln!(output, "signature {signature_text}")?;
    writeln!(
        output,
        "backup    none (rolled-back version removed; use `noh plugin update {id} --from <FILE>` to roll forward)"
    )?;
    writeln!(
        output,
        "note      content columns and F3 viewers pick up the restored plugin on next use; WASM fs roots (and an already-open settings page) need a settings save or app restart"
    )?;
    Ok(if incomplete { 1 } else { 0 })
}
