//! Integrity and publisher authenticity for LumaFiles `.lfp` plugin packages.
//!
//! An `.lfp` file is a zip archive holding a plugin's `plugin.toml`,
//! `component.wasm` and optional payload files (`README.md`, `LICENSE`,
//! `icon.png`, `i18n/*.toml`). This crate is the single implementation of the
//! package format, shared by `noh plugin pack` / `install` / `verify` and the
//! Settings page's package installer.
//!
//! # Format (version 1)
//!
//! ```text
//! plugin.toml                      required payload, validated manifest
//! component.wasm                   required payload, the built component
//! README.md, LICENSE, icon.png     optional payload
//! i18n/*.toml                      optional payload
//! META-INF/checksums.sha256        always written; SHA-256 of every payload file
//! META-INF/signature.ed25519       optional; 64 raw bytes, Ed25519 signature
//! META-INF/signer.pub              optional; 64 hex chars + newline, the signer's public key
//! ```
//!
//! `META-INF/checksums.sha256` lists every payload file (and nothing under
//! `META-INF/`) as sorted lines of `<64 lowercase hex>  <archive name>\n`,
//! sorted by archive name. A signed package's signature covers
//! [`SIGNATURE_DOMAIN`] followed by the exact bytes of the checksum file;
//! `META-INF/signer.pub` is only a convenience copy of the public key: trust
//! comes from [`TrustStore`], never from the package itself.
//!
//! Packages written before version 1 have no `META-INF/` directory. They are
//! still accepted as [`TrustStatus::Unsigned`] (no integrity information at
//! all) so old packages keep installing; callers decide whether that is
//! allowed and warn the user. A package with checksums but no signature is
//! [`TrustStatus::ChecksumsOnly`]: corruption is detected, the publisher is
//! not authenticated. A signed package is [`TrustStatus::SignedTrusted`] when
//! its key is in the trust store and [`TrustStatus::SignedUntrusted`]
//! otherwise; tampered or malformed packages are errors and never unpacked.
//!
//! # Trust store
//!
//! Trusted publisher keys live in `<config dir>/trusted-keys.toml` (see
//! [`trusted_keys_path`]), where the CLI (`noh plugin trust`) writes them and
//! both install paths read them. The fingerprint shown to the user is the
//! SHA-256 of the 32-byte public key, lowercase hex; user interfaces show its
//! first [`FINGERPRINT_SHORT_CHARS`] characters.
//!
//! # Limits
//!
//! There is no revocation list, expiry, rotation or key server: a key stays
//! trusted until `noh plugin untrust` removes it. Key files are plain text;
//! on Unix the private key is created with mode 0600, on Windows it relies on
//! the profile directory's ACL (there is no password-protected key format).
//! Signatures authenticate the package contents, not the running binary, and
//! nothing here is Windows Authenticode.

// This is a synchronous, CLI-oriented file library: `noh plugin ...` calls it
// directly and the Settings page calls it from `cx.background_spawn`, never
// from the UI thread. Blocking filesystem I/O is its whole job, so the
// app-level `std::fs::{read, write, read_to_string}` ban does not apply.
#![allow(clippy::disallowed_methods)]

mod checksum;
mod error;
pub mod fetch;
mod installed;
mod keys;
pub mod managed;
mod package;
pub mod repository;
mod trust;

pub use checksum::{
    ChecksumEntry, parse_checksum_file, render_checksum_file, sha256_hex, verify_checksums,
};
pub use error::PackageError;
pub use fetch::{
    CURL_OVERRIDE_ENV, CurlRunner, DEFAULT_DOWNLOAD_TIMEOUT_SECONDS, DEFAULT_MAX_DOWNLOAD_BYTES,
    FetchError, FetchLimits, FetchedFile, MAX_URL_LENGTH, SystemCurl, TempDownload, fetch_https,
    fetch_https_with, validate_https_url,
};
pub use installed::{
    INSTALLED_REGISTRY_FILE, INSTALLED_REGISTRY_VERSION, InstalledPlugin, InstalledRegistry,
    InstalledSignature, PreviousInstall, backup_dir, describe_recorded_signature,
    installed_registry_path, is_valid_plugin_id, now_unix_seconds, sha256_file,
};
pub use keys::{
    KeyFiles, PublicKey, SigningKey, public_key_path, signing_message, verify_signature,
    write_key_pair,
};
pub use managed::{
    RemovedManagedDirs, RollbackOutcome, UpdateOutcome, check_inside_install_root,
    compare_versions, ensure_recorded_dir, remove_managed_dirs, rollback_installed, same_location,
    update_installed, verify_rollback_backup,
};
pub use package::{
    InstalledPackage, ManifestInfo, PackageEntry, PackageSummary, PackedPackage, parse_manifest,
    safe_archive_name, unpack_package, verify_package, write_package,
};
pub use repository::{
    LoadedRepository, MAX_REPOSITORY_NAME_CHARS, REPOSITORIES_FILE, REPOSITORY_INDEX_FILE,
    REPOSITORY_INDEX_VERSION, RepositoriesFile, Repository, RepositoryEntry, RepositoryError,
    RepositoryIndex, ResolvedLocation, is_valid_repository_name, normalize_repository_source,
    repositories_path,
};
pub use trust::{TrustStatus, TrustStore, TrustedKey, short_fingerprint, trusted_keys_path};

/// Version of the `.lfp` integrity format this crate reads and writes.
pub const PACKAGE_FORMAT_VERSION: u32 = 1;

/// Archive directory reserved for package metadata; payload files must not
/// live under it.
pub const META_INF_DIR: &str = "META-INF/";

/// Archive name of the checksum file every current package carries.
pub const CHECKSUMS_PATH: &str = "META-INF/checksums.sha256";

/// Archive name of the optional Ed25519 signature (64 raw bytes).
pub const SIGNATURE_PATH: &str = "META-INF/signature.ed25519";

/// Archive name of the optional signer public key (64 hex characters).
pub const SIGNER_PATH: &str = "META-INF/signer.pub";

/// Domain-separation prefix of the message an `.lfp` signature covers:
/// `SIGNATURE_DOMAIN || <exact bytes of META-INF/checksums.sha256>`.
pub const SIGNATURE_DOMAIN: &[u8] = b"lumafiles-lfp-v1\0";

/// File name of the trust store inside the active config directory.
pub const TRUSTED_KEYS_FILE: &str = "trusted-keys.toml";

/// File name `noh plugin keygen` writes when `--out` is not given.
pub const DEFAULT_PRIVATE_KEY_FILE: &str = "plugin-signing.key";

/// Size of an Ed25519 public key in bytes.
pub const ED25519_PUBLIC_KEY_BYTES: usize = 32;

/// Size of an Ed25519 signature in bytes.
pub const ED25519_SIGNATURE_BYTES: usize = 64;

/// How many leading hex characters of a fingerprint user interfaces show.
pub const FINGERPRINT_SHORT_CHARS: usize = 16;
