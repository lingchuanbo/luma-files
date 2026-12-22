//! The single error type of the package, key and trust-store layer.

use std::path::PathBuf;

use thiserror::Error;

/// Everything that can go wrong while building, verifying, unpacking or
/// trusting an `.lfp` package.
///
/// Every integrity failure is a distinct variant so callers and tests can
/// tell tampering with a payload file ([`Self::ChecksumMismatch`]), a missing
/// or extra file ([`Self::MissingListedEntry`], [`Self::UnlistedEntry`]) and
/// a bad publisher signature ([`Self::BadSignature`]) apart. The `Display`
/// text is written for the CLI's `refused   ...` line and the Settings toast.
#[derive(Debug, Error)]
pub enum PackageError {
    /// The package file could not be opened at all.
    #[error("cannot open {path}: {source}")]
    Open {
        /// The path that was opened.
        path: PathBuf,
        /// The system's reason.
        source: std::io::Error,
    },
    /// The file exists but is not a zip archive.
    #[error("{} is not an .lfp (zip) package: {source}", path.display())]
    NotZip {
        /// The path that was read.
        path: PathBuf,
        /// The zip reader's reason.
        source: zip::result::ZipError,
    },
    /// An archive entry name could escape the install directory (absolute
    /// path, drive letter, backslash, empty/`.`/`..` segment).
    #[error("unsafe path in package: {0}")]
    UnsafePath(String),
    /// Two archive entries share a name; one would silently replace the other.
    #[error("the package has conflicting {0} entries")]
    DuplicateEntry(String),
    /// A required file is absent.
    #[error("the package is missing {0}")]
    MissingFile(String),
    /// A payload entry tried to use the reserved `META-INF/` directory.
    #[error("{0} is reserved for package metadata and cannot be a payload entry")]
    ReservedEntry(String),
    /// A zip entry could not be opened by index.
    #[error("cannot read package entry {name}: {source}")]
    ReadEntry {
        /// The entry (or its index when the name is unknown).
        name: String,
        /// The zip reader's reason.
        source: zip::result::ZipError,
    },
    /// A zip entry's bytes could not be decompressed or read.
    #[error("cannot read package entry {name}: {source}")]
    ReadEntryIo {
        /// The entry's archive name.
        name: String,
        /// The system's reason.
        source: std::io::Error,
    },
    /// `plugin.toml` is not TOML or not a valid LumaFiles plugin manifest.
    #[error("plugin.toml is not a valid manifest: {0}")]
    InvalidManifest(String),
    /// The manifest lists no supported plugin kind.
    #[error("plugin.toml declares no supported kind (content, viewer or fs): {0}")]
    UnsupportedKind(String),
    /// A payload file in the archive is not covered by the checksum listing.
    #[error("the package entry {0} is not listed in META-INF/checksums.sha256")]
    UnlistedEntry(String),
    /// The checksum listing names a file the archive does not hold.
    #[error("META-INF/checksums.sha256 lists {0}, which is not in the package")]
    MissingListedEntry(String),
    /// A payload file does not hash to the value recorded for it.
    #[error("checksum mismatch for {name}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        /// The payload entry that differs.
        name: String,
        /// The SHA-256 the checksum file records.
        expected: String,
        /// The SHA-256 actually computed from the archive.
        actual: String,
    },
    /// The checksum file does not follow the line format.
    #[error("META-INF/checksums.sha256 is malformed: {0}")]
    ChecksumsMalformed(String),
    /// The checksum file is well-formed but not sorted the way it is written.
    #[error("META-INF/checksums.sha256 is not in canonical sorted form")]
    ChecksumsNotCanonical,
    /// An entry under `META-INF/` is not one of the known metadata files.
    #[error("the package has an unexpected entry: {0}")]
    UnexpectedEntry(String),
    /// One integrity metadata file exists without the companion it needs.
    #[error("the package has {present} but no {missing}")]
    MissingCompanion {
        /// The metadata file that is present.
        present: &'static str,
        /// The metadata file that is required beside it.
        missing: &'static str,
    },
    /// `META-INF/signer.pub` does not hold a valid Ed25519 public key.
    #[error("META-INF/signer.pub is not a valid Ed25519 public key: {0}")]
    InvalidSigner(String),
    /// The signature file is not 64 bytes or cannot be decoded.
    #[error("the publisher signature is malformed: {0}")]
    SignatureMalformed(String),
    /// The signature does not verify under the key the package names.
    #[error("the publisher signature is invalid (key {fingerprint})")]
    BadSignature {
        /// Full fingerprint of the key that failed to verify the signature.
        fingerprint: String,
    },
    /// A key file, key string or key-generation step failed.
    #[error("{0}")]
    Key(String),
    /// The trust store could not be read, parsed, validated or written.
    #[error("{0}")]
    Trust(String),
    /// A filesystem operation while packing or unpacking failed.
    #[error("{0}")]
    Io(String),
    /// Staging the verified plugin into its final directory failed.
    #[error("{0}")]
    Install(String),
    /// The installed-plugin registry (`installed.toml`) could not be read,
    /// parsed, validated or written.
    #[error("{0}")]
    Registry(String),
}
