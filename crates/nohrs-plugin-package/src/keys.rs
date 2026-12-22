//! Ed25519 publisher keys: generation, hex key files, fingerprints and
//! signing/verification of the checksum file.
//!
//! Key files are plain text so they are easy to back up and inspect:
//!
//! * a private key file holds the 32-byte Ed25519 seed as 64 hex characters
//!   (plus a trailing newline), and is a secret;
//! * a public key file holds the 32-byte public key as 64 hex characters
//!   (plus a trailing newline), and is what `noh plugin trust` reads.
//!
//! The fingerprint of a key is the lowercase hex SHA-256 of its 32 public-key
//! bytes; it is what the trust store records and what the UI shows (shortened
//! to [`crate::FINGERPRINT_SHORT_CHARS`] characters).

use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey as DalekSigningKey, Verifier, VerifyingKey};

use crate::{
    ED25519_PUBLIC_KEY_BYTES, ED25519_SIGNATURE_BYTES, PackageError, SIGNATURE_DOMAIN, sha256_hex,
    short_fingerprint,
};

/// A publisher's Ed25519 public key together with its SHA-256 fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    bytes: [u8; ED25519_PUBLIC_KEY_BYTES],
    fingerprint: String,
}

impl PublicKey {
    /// Wraps 32 raw public-key bytes after checking that they are a valid
    /// point on the Ed25519 curve.
    pub fn from_bytes(bytes: [u8; ED25519_PUBLIC_KEY_BYTES]) -> Result<Self, PackageError> {
        VerifyingKey::from_bytes(&bytes)
            .map_err(|_| PackageError::Key(String::from("not a valid Ed25519 public key")))?;
        Ok(Self {
            bytes,
            fingerprint: sha256_hex(&bytes),
        })
    }

    /// Parses key text: 64 hex characters, surrounded by optional whitespace
    /// and an optional `ed25519:` prefix.
    pub fn from_hex(text: &str) -> Result<Self, PackageError> {
        Self::from_bytes(decode_hex_32(text, "public key")?)
    }

    /// Reads a public key from a hex text file.
    pub fn from_file(path: &Path) -> Result<Self, PackageError> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            PackageError::Key(format!(
                "cannot read public key {}: {error}",
                path.display()
            ))
        })?;
        Self::from_hex(&text)
            .map_err(|error| PackageError::Key(format!("{}: {error}", path.display())))
    }

    /// The 32 raw public-key bytes.
    pub fn as_bytes(&self) -> &[u8; ED25519_PUBLIC_KEY_BYTES] {
        &self.bytes
    }

    /// The public key as 64 lowercase hex characters.
    pub fn to_hex(&self) -> String {
        encode_hex(&self.bytes)
    }

    /// Full fingerprint: lowercase hex SHA-256 of the public-key bytes.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The first [`crate::FINGERPRINT_SHORT_CHARS`] characters of the fingerprint.
    pub fn short_fingerprint(&self) -> &str {
        short_fingerprint(&self.fingerprint)
    }
}

/// A publisher's Ed25519 signing key (the 32-byte seed).
///
/// The `Debug` implementation is redacted so a key cannot leak into a log
/// line through a `{:?}`.
#[derive(Clone)]
pub struct SigningKey {
    inner: DalekSigningKey,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SigningKey(<redacted>)")
    }
}

impl SigningKey {
    /// Generates a fresh key pair from the operating system's random source.
    pub fn generate() -> Result<Self, PackageError> {
        let mut seed = [0u8; ED25519_PUBLIC_KEY_BYTES];
        getrandom::getrandom(&mut seed).map_err(|error| {
            PackageError::Key(format!("the system random source failed: {error}"))
        })?;
        Ok(Self::from_seed_bytes(seed))
    }

    /// Builds a signing key from its 32-byte seed.
    pub fn from_seed_bytes(seed: [u8; ED25519_PUBLIC_KEY_BYTES]) -> Self {
        Self {
            inner: DalekSigningKey::from_bytes(&seed),
        }
    }

    /// Parses private-key text: 64 hex characters, surrounded by optional
    /// whitespace and an optional `ed25519:` prefix.
    pub fn from_hex(text: &str) -> Result<Self, PackageError> {
        Ok(Self::from_seed_bytes(decode_hex_32(text, "private key")?))
    }

    /// Reads a private key from a hex text file.
    pub fn from_file(path: &Path) -> Result<Self, PackageError> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            PackageError::Key(format!(
                "cannot read private key {}: {error}",
                path.display()
            ))
        })?;
        Self::from_hex(&text)
            .map_err(|error| PackageError::Key(format!("{}: {error}", path.display())))
    }

    /// The 32-byte seed as 64 lowercase hex characters (without a newline).
    pub fn to_seed_hex(&self) -> String {
        encode_hex(&self.inner.to_bytes())
    }

    /// The public half of this key pair.
    pub fn public_key(&self) -> PublicKey {
        let bytes = self.inner.verifying_key().to_bytes();
        PublicKey {
            fingerprint: sha256_hex(&bytes),
            bytes,
        }
    }

    /// Signs `message` without the `.lfp` domain prefix.
    pub fn sign_bytes(&self, message: &[u8]) -> [u8; ED25519_SIGNATURE_BYTES] {
        self.inner.sign(message).to_bytes()
    }

    /// Signs the exact bytes of `META-INF/checksums.sha256` with the `.lfp`
    /// domain separation applied (see [`signing_message`]).
    pub fn sign_checksums(&self, checksums_bytes: &[u8]) -> [u8; ED25519_SIGNATURE_BYTES] {
        self.inner
            .sign(&signing_message(checksums_bytes))
            .to_bytes()
    }
}

/// The message an `.lfp` publisher signature covers:
/// [`SIGNATURE_DOMAIN`] followed by the exact bytes of
/// `META-INF/checksums.sha256`.
pub fn signing_message(checksums_bytes: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(SIGNATURE_DOMAIN.len() + checksums_bytes.len());
    message.extend_from_slice(SIGNATURE_DOMAIN);
    message.extend_from_slice(checksums_bytes);
    message
}

/// Verifies a raw 64-byte Ed25519 signature over
/// [`signing_message`]`(checksums_bytes)`.
///
/// Returns [`PackageError::SignatureMalformed`] when `signature_bytes` is not
/// 64 bytes, and [`PackageError::BadSignature`] carrying the key's full
/// fingerprint when the signature does not verify.
pub fn verify_signature(
    public_key: &PublicKey,
    checksums_bytes: &[u8],
    signature_bytes: &[u8],
) -> Result<(), PackageError> {
    if signature_bytes.len() != ED25519_SIGNATURE_BYTES {
        return Err(PackageError::SignatureMalformed(format!(
            "expected {ED25519_SIGNATURE_BYTES} bytes, found {}",
            signature_bytes.len()
        )));
    }
    let signature = Signature::from_slice(signature_bytes).map_err(|error| {
        PackageError::SignatureMalformed(format!("it is not an Ed25519 signature: {error}"))
    })?;
    let verifying_key = VerifyingKey::from_bytes(&public_key.bytes)
        .map_err(|_| PackageError::InvalidSigner(String::from("not a valid Ed25519 public key")))?;
    verifying_key
        .verify(&signing_message(checksums_bytes), &signature)
        .map_err(|_| PackageError::BadSignature {
            fingerprint: public_key.fingerprint.clone(),
        })
}

/// The path of the public key file written beside `private_key_path`:
/// `plugin-signing.key` → `plugin-signing.pub`; a path already ending in
/// `.pub` gets `.pub` appended so the two files never collide.
pub fn public_key_path(private_key_path: &Path) -> PathBuf {
    if private_key_path
        .extension()
        .is_some_and(|extension| extension == "pub")
    {
        let mut name = private_key_path.as_os_str().to_owned();
        name.push(".pub");
        PathBuf::from(name)
    } else {
        private_key_path.with_extension("pub")
    }
}

/// The files [`write_key_pair`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFiles {
    /// The private seed file (64 hex characters + newline). Keep it secret.
    pub private_key: PathBuf,
    /// The public key file (64 hex characters + newline) to hand out or trust.
    pub public_key: PathBuf,
    /// The public key itself, with its fingerprint.
    pub public: PublicKey,
}

/// Writes `key` as a private seed file and its public key beside it.
///
/// Refuses to overwrite either existing file unless `force` is true, so a
/// mistyped `--out` cannot destroy the only copy of a signing key. Parent
/// directories are created. On Unix the private file is created with mode
/// 0600; Windows relies on the profile directory's ACL.
pub fn write_key_pair(
    private_key_path: &Path,
    key: &SigningKey,
    force: bool,
) -> Result<KeyFiles, PackageError> {
    let private_key = private_key_path.to_path_buf();
    let public_key = public_key_path(&private_key);
    if !force {
        for existing in [&private_key, &public_key] {
            if existing.exists() {
                return Err(PackageError::Key(format!(
                    "{} already exists; pass --force to overwrite it",
                    existing.display()
                )));
            }
        }
    }
    for path in [&private_key, &public_key] {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                PackageError::Key(format!("cannot create {}: {error}", parent.display()))
            })?;
        }
    }
    let public = key.public_key();
    write_private_key(&private_key, &format!("{}\n", key.to_seed_hex()))?;
    std::fs::write(&public_key, format!("{}\n", public.to_hex())).map_err(|error| {
        PackageError::Key(format!("cannot write {}: {error}", public_key.display()))
    })?;
    Ok(KeyFiles {
        private_key,
        public_key,
        public,
    })
}

/// Writes the secret seed; on Unix the file never exists with looser mode.
fn write_private_key(path: &Path, text: &str) -> Result<(), PackageError> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| {
                PackageError::Key(format!("cannot create {}: {error}", path.display()))
            })?;
        file.write_all(text.as_bytes()).map_err(|error| {
            PackageError::Key(format!("cannot write {}: {error}", path.display()))
        })?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, text)
            .map_err(|error| PackageError::Key(format!("cannot write {}: {error}", path.display())))
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes exactly 32 bytes of hex text (whitespace and `ed25519:` tolerated).
fn decode_hex_32(text: &str, what: &str) -> Result<[u8; ED25519_PUBLIC_KEY_BYTES], PackageError> {
    let text = text.trim();
    let text = text.strip_prefix("ed25519:").map_or(text, str::trim);
    if text.len() != 64 {
        return Err(PackageError::Key(format!(
            "{what} must be 32 bytes of hex (64 hex characters), found {} characters",
            text.len()
        )));
    }
    let mut out = [0u8; ED25519_PUBLIC_KEY_BYTES];
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let (Some(high), Some(low)) = (hex_digit(pair[0]), hex_digit(pair[1])) else {
            return Err(PackageError::Key(format!(
                "{what} contains a character that is not hex"
            )));
        };
        out[index] = (high << 4) | low;
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_round_trips_through_hex_and_signs() {
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        assert_eq!(public.fingerprint().len(), 64);
        assert_eq!(public.short_fingerprint(), &public.fingerprint()[..16]);
        let seed_hex = key.to_seed_hex();
        assert_eq!(seed_hex.len(), 64);
        let restored = SigningKey::from_hex(&seed_hex).unwrap();
        assert_eq!(restored.to_seed_hex(), seed_hex);
        assert_eq!(restored.public_key(), public);

        let checksums = b"abc  plugin.toml\n";
        let signature = key.sign_checksums(checksums);
        assert_eq!(signature.len(), 64);
        verify_signature(&public, checksums, &signature).unwrap();

        // Any changed byte in the message, the signature or the key fails.
        let mut changed_message = checksums.to_vec();
        changed_message[0] = b'b';
        assert!(matches!(
            verify_signature(&public, &changed_message, &signature).unwrap_err(),
            PackageError::BadSignature { fingerprint } if fingerprint == public.fingerprint()
        ));
        let mut changed_signature = signature;
        changed_signature[0] ^= 0x01;
        assert!(matches!(
            verify_signature(&public, checksums, &changed_signature).unwrap_err(),
            PackageError::BadSignature { .. }
        ));
        let other = SigningKey::generate().unwrap().public_key();
        assert_ne!(other.fingerprint(), public.fingerprint());
        assert!(matches!(
            verify_signature(&other, checksums, &signature).unwrap_err(),
            PackageError::BadSignature { .. }
        ));
        assert!(matches!(
            verify_signature(&public, checksums, &signature[..63]).unwrap_err(),
            PackageError::SignatureMalformed(_)
        ));
    }

    #[test]
    fn signatures_are_domain_separated() {
        let key = SigningKey::generate().unwrap();
        let checksums = b"abc  plugin.toml\n";
        // A signature over the bare checksum bytes is not a package signature.
        let bare = key.sign_bytes(checksums);
        assert!(verify_signature(&key.public_key(), checksums, &bare).is_err());
        assert_eq!(
            &signing_message(checksums)[..SIGNATURE_DOMAIN.len()],
            SIGNATURE_DOMAIN
        );
        assert_eq!(
            &signing_message(checksums)[SIGNATURE_DOMAIN.len()..],
            checksums
        );
    }

    #[test]
    fn key_text_parsing_reports_bad_keys_without_panicking() {
        let public = SigningKey::generate().unwrap().public_key();
        let hex = public.to_hex();
        assert_eq!(PublicKey::from_hex(&format!("{}\n", hex)).unwrap(), public);
        assert_eq!(
            PublicKey::from_hex(&format!("  ed25519:{hex}  ")).unwrap(),
            public
        );
        for bad in ["", "abcd", &"z".repeat(64), &format!("{hex}00")] {
            let error = PublicKey::from_hex(bad).unwrap_err();
            assert!(matches!(error, PackageError::Key(_)), "{error:?}");
        }
        assert!(matches!(
            SigningKey::from_hex("not hex").unwrap_err(),
            PackageError::Key(_)
        ));
        // Debug never prints key material.
        let key = SigningKey::generate().unwrap();
        let shown = format!("{key:?}");
        assert!(!shown.contains(&key.to_seed_hex()));
        assert!(shown.contains("redacted"));
    }

    #[test]
    fn key_files_are_written_beside_each_other_and_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let private = tmp.path().join("keys").join("publisher.key");
        let key = SigningKey::generate().unwrap();
        let files = write_key_pair(&private, &key, false).unwrap();
        assert_eq!(files.private_key, private);
        assert_eq!(
            files.public_key,
            tmp.path().join("keys").join("publisher.pub")
        );
        assert_eq!(files.public, key.public_key());
        let private_text = std::fs::read_to_string(&private).unwrap();
        let public_text = std::fs::read_to_string(&files.public_key).unwrap();
        assert_eq!(private_text.trim(), key.to_seed_hex());
        assert_eq!(public_text.trim(), key.public_key().to_hex());
        assert!(public_text.ends_with('\n'));
        assert_eq!(
            SigningKey::from_file(&private).unwrap().to_seed_hex(),
            key.to_seed_hex()
        );
        assert_eq!(
            PublicKey::from_file(&files.public_key).unwrap(),
            key.public_key()
        );

        // A second write without force leaves both files untouched.
        let other = SigningKey::generate().unwrap();
        let error = write_key_pair(&private, &other, false).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(std::fs::read_to_string(&private).unwrap(), private_text);
        assert_eq!(
            std::fs::read_to_string(&files.public_key).unwrap(),
            public_text
        );
        // With force both are replaced.
        let replaced = write_key_pair(&private, &other, true).unwrap();
        assert_eq!(replaced.public, other.public_key());
        assert_eq!(
            SigningKey::from_file(&private).unwrap().to_seed_hex(),
            other.to_seed_hex()
        );

        // A `.pub` private path gets a distinct public path.
        assert_eq!(
            public_key_path(Path::new("bobo.pub")),
            PathBuf::from("bobo.pub.pub")
        );
        assert_eq!(
            public_key_path(Path::new("bobo.key")),
            PathBuf::from("bobo.pub")
        );
        assert_eq!(
            public_key_path(Path::new("bobo")),
            PathBuf::from("bobo.pub")
        );
    }
}
