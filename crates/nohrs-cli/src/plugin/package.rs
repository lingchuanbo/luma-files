//! Publisher keys and package verification for the terminal: `noh plugin
//! keygen`, `verify`, `trust`, `untrust` and `keys`.
//!
//! The package format itself lives in `nohrs_plugin_package`, shared with the
//! Settings page. Trusted keys live in `<config dir>/trusted-keys.toml`; the
//! default config directory is the active LumaFiles profile, so a key trusted
//! here is trusted by the app's package installer too. `--config-dir` points
//! a command at another profile (used by the tests, which never touch the
//! real profile).

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nohrs_plugin_package::{PublicKey, TrustStatus, TrustStore, trusted_keys_path, verify_package};

use super::{KeygenArgs, KeysArgs, TrustArgs, UntrustArgs, VerifyArgs, full, refused};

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
