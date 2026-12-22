//! `<config dir>/trusted-keys.toml`: the publisher keys the user has chosen
//! to trust, and the trust status a verified package earns against it.
//!
//! The file is plain TOML so it can be inspected and backed up:
//!
//! ```toml
//! # LumaFiles trusted plugin publishers.
//! [[key]]
//! name = "BoBO"
//! public_key = "<64 lowercase hex>"
//! fingerprint = "<64 lowercase hex SHA-256 of the 32 public-key bytes>"
//! ```
//!
//! `fingerprint` is redundant with `public_key` on purpose: it makes the
//! file easy to grep and a mismatch is rejected on load, so an entry cannot
//! silently claim a different fingerprint than the key it trusts.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{FINGERPRINT_SHORT_CHARS, PackageError, PublicKey, TRUSTED_KEYS_FILE};

/// Path of the trust store inside a LumaFiles config directory.
///
/// Both install paths use the active config directory, so the CLI
/// (`noh plugin trust`) and the Settings page read the same file.
pub fn trusted_keys_path(config_dir: &Path) -> PathBuf {
    config_dir.join(TRUSTED_KEYS_FILE)
}

/// The first [`FINGERPRINT_SHORT_CHARS`] characters of a fingerprint, the
/// form user interfaces show. A shorter string is returned unchanged.
pub fn short_fingerprint(fingerprint: &str) -> &str {
    let end = fingerprint.len().min(FINGERPRINT_SHORT_CHARS);
    fingerprint.get(..end).unwrap_or(fingerprint)
}

/// One trusted publisher key as stored in `trusted-keys.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    /// Human-readable publisher name shown when a package signed by this key installs.
    pub name: String,
    /// The Ed25519 public key as 64 lowercase hex characters.
    pub public_key: String,
    /// SHA-256 of the 32 public-key bytes as 64 lowercase hex characters.
    pub fingerprint: String,
}

/// The on-disk shape of the trust store.
#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default, rename = "key", skip_serializing_if = "Vec::is_empty")]
    keys: Vec<TrustedKey>,
}

/// The user's trusted publisher keys.
///
/// A missing `trusted-keys.toml` is an empty store, not an error: unsigned
/// packages keep installing and signed ones report [`TrustStatus::SignedUntrusted`].
/// A file that exists but cannot be parsed or validated is an error, so a
/// broken trust configuration is never silently treated as "no keys".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustStore {
    keys: Vec<TrustedKey>,
}

impl TrustStore {
    /// An empty trust store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads `path`; a missing file is an empty store, any other read error
    /// or an invalid entry is an error.
    pub fn load(path: &Path) -> Result<Self, PackageError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(PackageError::Trust(format!(
                    "cannot read {}: {error}",
                    path.display()
                )));
            }
        };
        Self::from_toml_str(&text)
            .map_err(|error| PackageError::Trust(format!("{}: {error}", path.display())))
    }

    /// Parses trust-store TOML, validating every key and fingerprint.
    pub fn from_toml_str(text: &str) -> Result<Self, PackageError> {
        let file: TrustFile = toml::from_str(text)
            .map_err(|error| PackageError::Trust(format!("cannot parse trusted keys: {error}")))?;
        let mut keys: Vec<TrustedKey> = Vec::with_capacity(file.keys.len());
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (index, raw) in file.keys.iter().enumerate() {
            let entry = index + 1;
            let name = raw.name.trim();
            if name.is_empty() {
                return Err(PackageError::Trust(format!(
                    "key {entry}: name must not be empty"
                )));
            }
            let public = PublicKey::from_hex(&raw.public_key)
                .map_err(|error| PackageError::Trust(format!("key {entry} ({name}): {error}")))?;
            let fingerprint = raw.fingerprint.trim().to_ascii_lowercase();
            if fingerprint != public.fingerprint() {
                return Err(PackageError::Trust(format!(
                    "key {entry} ({name}): fingerprint {fingerprint} does not match its public key ({})",
                    public.fingerprint()
                )));
            }
            if !seen.insert(public.fingerprint().to_owned()) {
                return Err(PackageError::Trust(format!(
                    "duplicate trusted key for fingerprint {}",
                    public.fingerprint()
                )));
            }
            keys.push(TrustedKey {
                name: name.to_owned(),
                public_key: public.to_hex(),
                fingerprint: public.fingerprint().to_owned(),
            });
        }
        Ok(Self { keys })
    }

    /// Renders the store as the TOML written to `trusted-keys.toml` (with a
    /// short header comment). An empty store serializes to just the header.
    pub fn to_toml_string(&self) -> Result<String, PackageError> {
        let body = toml::to_string_pretty(&TrustFile {
            keys: self.keys.clone(),
        })
        .map_err(|error| PackageError::Trust(format!("cannot serialize trusted keys: {error}")))?;
        let mut text = String::from(
            "# LumaFiles trusted plugin publishers.\n\
             # Managed with `noh plugin trust` and `noh plugin untrust`.\n\
             # public_key is an Ed25519 key (64 hex characters); fingerprint is the\n\
             # SHA-256 of its 32 bytes and must match it.\n",
        );
        if !body.trim().is_empty() {
            text.push('\n');
            text.push_str(&body);
        }
        Ok(text)
    }

    /// Writes the store to `path` atomically (temporary file beside it, then
    /// rename), creating parent directories.
    pub fn save(&self, path: &Path) -> Result<(), PackageError> {
        let text = self.to_toml_string()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                PackageError::Trust(format!("cannot create {}: {error}", parent.display()))
            })?;
        }
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".tmp-{}", std::process::id()));
        let temporary = PathBuf::from(temporary);
        std::fs::write(&temporary, text).map_err(|error| {
            PackageError::Trust(format!("cannot write {}: {error}", temporary.display()))
        })?;
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(PackageError::Trust(format!(
                "cannot write {}: {error}",
                path.display()
            )));
        }
        Ok(())
    }

    /// The trusted entries, in the order they were added.
    pub fn entries(&self) -> &[TrustedKey] {
        &self.keys
    }

    /// Whether no key is trusted.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// How many keys are trusted.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether `key` is trusted (matched by fingerprint).
    pub fn is_trusted(&self, key: &PublicKey) -> bool {
        self.name_for(key).is_some()
    }

    /// The publisher name recorded for `key`, when it is trusted.
    pub fn name_for(&self, key: &PublicKey) -> Option<&str> {
        self.keys
            .iter()
            .find(|entry| entry.fingerprint == key.fingerprint())
            .map(|entry| entry.name.as_str())
    }

    /// Trusts `key` under `name`, replacing an existing entry for the same
    /// fingerprint (so re-trusting only renames it). An empty name becomes
    /// `Publisher <short fingerprint>`.
    pub fn trust(&mut self, name: &str, key: &PublicKey) {
        let name = name.trim();
        let name = if name.is_empty() {
            format!("Publisher {}", key.short_fingerprint())
        } else {
            name.to_owned()
        };
        let entry = TrustedKey {
            name,
            public_key: key.to_hex(),
            fingerprint: key.fingerprint().to_owned(),
        };
        if let Some(existing) = self
            .keys
            .iter_mut()
            .find(|existing| existing.fingerprint == entry.fingerprint)
        {
            *existing = entry;
        } else {
            self.keys.push(entry);
        }
    }

    /// Removes the key named by `selector`: a full fingerprint, an
    /// unambiguous fingerprint prefix of at least 8 hex characters, or an
    /// exact publisher name. Returns the removed entry.
    ///
    /// # Errors
    ///
    /// [`PackageError::Trust`] when nothing matches, a prefix is ambiguous,
    /// or several keys share the name.
    pub fn untrust(&mut self, selector: &str) -> Result<TrustedKey, PackageError> {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err(PackageError::Trust(String::from(
                "no key fingerprint or name was given",
            )));
        }
        let lower = selector.to_ascii_lowercase();
        let is_hex = lower.bytes().all(|byte| byte.is_ascii_hexdigit());
        let exact = self.keys.iter().position(|key| key.fingerprint == lower);
        let prefix: Vec<usize> = if exact.is_none() && is_hex && lower.len() >= 8 {
            self.keys
                .iter()
                .enumerate()
                .filter(|(_, key)| key.fingerprint.starts_with(&lower))
                .map(|(index, _)| index)
                .collect()
        } else {
            Vec::new()
        };
        let index = if let Some(index) = exact {
            index
        } else if prefix.len() == 1 {
            prefix[0]
        } else if prefix.len() > 1 {
            return Err(PackageError::Trust(format!(
                "fingerprint prefix {selector:?} matches {} trusted keys; give more characters",
                prefix.len()
            )));
        } else {
            let named: Vec<usize> = self
                .keys
                .iter()
                .enumerate()
                .filter(|(_, key)| key.name == selector)
                .map(|(index, _)| index)
                .collect();
            match named.len() {
                1 => named[0],
                0 => {
                    return Err(PackageError::Trust(format!(
                        "no trusted key matches {selector:?}"
                    )));
                }
                count => {
                    return Err(PackageError::Trust(format!(
                        "{count} trusted keys are named {selector:?}; untrust them by fingerprint"
                    )));
                }
            }
        };
        Ok(self.keys.remove(index))
    }
}

/// What verifying a package's integrity and signature established about its
/// publisher.
///
/// Only `SignedTrusted` means the package is signed by a key the user has
/// chosen to trust. Everything else should be shown to the user as a
/// warning: `Unsigned` and `ChecksumsOnly` do not prove who published the
/// package, and `SignedUntrusted` proves possession of a key the user has
/// not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStatus {
    /// A legacy package with no `META-INF/` integrity files at all.
    Unsigned,
    /// The package carries valid checksums but no publisher signature.
    ChecksumsOnly,
    /// A valid signature from a key in the trust store.
    SignedTrusted {
        /// The publisher name recorded in the trust store.
        name: String,
        /// Full fingerprint of the signing key.
        fingerprint: String,
    },
    /// A valid signature from a key that is not in the trust store.
    SignedUntrusted {
        /// Full fingerprint of the signing key.
        fingerprint: String,
    },
}

impl TrustStatus {
    /// Whether the package carries a publisher signature (trusted or not).
    pub fn is_signed(&self) -> bool {
        matches!(
            self,
            Self::SignedTrusted { .. } | Self::SignedUntrusted { .. }
        )
    }

    /// Whether the signature is valid and its key is trusted.
    pub fn is_trusted(&self) -> bool {
        matches!(self, Self::SignedTrusted { .. })
    }

    /// Full fingerprint of the signing key, when the package is signed.
    pub fn fingerprint(&self) -> Option<&str> {
        match self {
            Self::SignedTrusted { fingerprint, .. } | Self::SignedUntrusted { fingerprint } => {
                Some(fingerprint)
            }
            Self::Unsigned | Self::ChecksumsOnly => None,
        }
    }

    /// Short fingerprint of the signing key, when the package is signed.
    pub fn short_fingerprint(&self) -> Option<&str> {
        self.fingerprint().map(short_fingerprint)
    }

    /// The trusted publisher's name, when the package is signed and trusted.
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::SignedTrusted { name, .. } => Some(name),
            _ => None,
        }
    }

    /// Classifies a valid signature made by `signer` against `trust`.
    pub fn signed(signer: &PublicKey, trust: &TrustStore) -> Self {
        match trust.name_for(signer) {
            Some(name) => Self::SignedTrusted {
                name: name.to_owned(),
                fingerprint: signer.fingerprint().to_owned(),
            },
            None => Self::SignedUntrusted {
                fingerprint: signer.fingerprint().to_owned(),
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::SigningKey;

    fn key() -> (SigningKey, PublicKey) {
        let signing = SigningKey::generate().unwrap();
        let public = signing.public_key();
        (signing, public)
    }

    #[test]
    fn a_missing_store_is_empty_and_a_saved_store_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let path = trusted_keys_path(tmp.path());
        let mut store = TrustStore::load(&path).unwrap();
        assert!(store.is_empty());

        let (_signing, public) = key();
        assert!(!store.is_trusted(&public));
        assert_eq!(store.name_for(&public), None);
        store.trust("BoBO", &public);
        assert!(store.is_trusted(&public));
        assert_eq!(store.name_for(&public), Some("BoBO"));
        store.save(&path).unwrap();

        let loaded = TrustStore::load(&path).unwrap();
        assert_eq!(loaded, store);
        assert_eq!(loaded.entries().len(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[key]]"), "{text}");
        assert!(text.contains("name = \"BoBO\""), "{text}");
        assert!(text.contains(&public.to_hex()), "{text}");
        assert!(text.contains(public.fingerprint()), "{text}");
        // No temporary file is left beside it.
        let leftovers: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn re_trusting_updates_the_name_instead_of_duplicating() {
        let (_signing, public) = key();
        let mut store = TrustStore::default();
        store.trust("Old name", &public);
        store.trust("  New name  ", &public);
        assert_eq!(store.len(), 1);
        assert_eq!(store.name_for(&public), Some("New name"));
        let mut unnamed = TrustStore::default();
        unnamed.trust("   ", &public);
        assert_eq!(
            unnamed.name_for(&public),
            Some(format!("Publisher {}", public.short_fingerprint()).as_str())
        );
    }

    #[test]
    fn untrust_matches_full_fingerprint_prefix_and_name() {
        let (_, first) = key();
        let (_, second) = key();
        let mut store = TrustStore::default();
        store.trust("First", &first);
        store.trust("Second", &second);

        let removed = store.untrust(first.fingerprint()).unwrap();
        assert_eq!(removed.fingerprint, first.fingerprint());
        assert!(!store.is_trusted(&first));
        assert!(store.is_trusted(&second));

        store.trust("First", &first);
        let removed = store.untrust(&second.fingerprint()[..8]).unwrap();
        assert_eq!(removed.fingerprint, second.fingerprint());
        assert!(!store.is_trusted(&second));

        store.trust("Second", &second);
        let removed = store.untrust("First").unwrap();
        assert_eq!(removed.fingerprint, first.fingerprint());
        assert_eq!(store.len(), 1);

        // Unknown, empty and ambiguous selectors are errors and change nothing.
        for selector in ["deadbeefdeadbeef", "", &"0".repeat(64)] {
            let error = store.untrust(selector).unwrap_err();
            assert!(matches!(error, PackageError::Trust(_)), "{error:?}");
        }
        let (_, third) = key();
        store.trust("Same", &second);
        store.trust("Same", &third);
        let error = store.untrust("Same").unwrap_err();
        assert!(error.to_string().contains("named \"Same\""), "{error}");
        // Re-trusting `second` under "Same" renamed its existing entry, so
        // there are two keys (second and third), not three.
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn a_broken_or_tampered_store_is_an_error_not_an_empty_store() {
        let tmp = tempfile::tempdir().unwrap();
        let path = trusted_keys_path(tmp.path());
        std::fs::write(&path, "this is not toml = = =").unwrap();
        let error = TrustStore::load(&path).unwrap_err();
        assert!(
            error.to_string().contains("cannot parse trusted keys"),
            "{error}"
        );

        let (_, public) = key();
        let other = key().1;
        // Fingerprint that does not belong to the key.
        let mismatched = format!(
            "[[key]]\nname = \"BoBO\"\npublic_key = \"{}\"\nfingerprint = \"{}\"\n",
            public.to_hex(),
            other.fingerprint()
        );
        let error = TrustStore::from_toml_str(&mismatched).unwrap_err();
        assert!(
            error.to_string().contains("does not match its public key"),
            "{error}"
        );
        // Not a public key at all.
        let invalid = "[[key]]\nname = \"BoBO\"\npublic_key = \"00\"\nfingerprint = \"00\"\n";
        assert!(TrustStore::from_toml_str(invalid).is_err());
        // Empty name.
        let unnamed = format!(
            "[[key]]\nname = \"  \"\npublic_key = \"{}\"\nfingerprint = \"{}\"\n",
            public.to_hex(),
            public.fingerprint()
        );
        assert!(TrustStore::from_toml_str(&unnamed).is_err());
        // The same key listed twice.
        let duplicate = format!(
            "[[key]]\nname = \"A\"\npublic_key = \"{hex}\"\nfingerprint = \"{fp}\"\n\
             [[key]]\nname = \"B\"\npublic_key = \"{hex}\"\nfingerprint = \"{fp}\"\n",
            hex = public.to_hex(),
            fp = public.fingerprint()
        );
        let error = TrustStore::from_toml_str(&duplicate).unwrap_err();
        assert!(
            error.to_string().contains("duplicate trusted key"),
            "{error}"
        );
    }

    #[test]
    fn status_classifies_signed_keys_against_the_store() {
        let (_signing, public) = key();
        let mut store = TrustStore::default();
        assert_eq!(
            TrustStatus::signed(&public, &store),
            TrustStatus::SignedUntrusted {
                fingerprint: public.fingerprint().to_owned()
            }
        );
        store.trust("BoBO", &public);
        let status = TrustStatus::signed(&public, &store);
        assert_eq!(
            status,
            TrustStatus::SignedTrusted {
                name: "BoBO".into(),
                fingerprint: public.fingerprint().to_owned()
            }
        );
        assert!(status.is_signed());
        assert!(status.is_trusted());
        assert_eq!(status.name(), Some("BoBO"));
        assert_eq!(status.fingerprint(), Some(public.fingerprint()));
        assert_eq!(status.short_fingerprint(), Some(public.short_fingerprint()));
        assert_eq!(public.short_fingerprint().len(), FINGERPRINT_SHORT_CHARS);

        let unsigned = TrustStatus::Unsigned;
        let checksums_only = TrustStatus::ChecksumsOnly;
        for status in [&unsigned, &checksums_only] {
            assert!(!status.is_signed());
            assert!(!status.is_trusted());
            assert_eq!(status.fingerprint(), None);
            assert_eq!(status.name(), None);
        }
        let untrusted = TrustStatus::SignedUntrusted {
            fingerprint: public.fingerprint().to_owned(),
        };
        assert!(untrusted.is_signed());
        assert!(!untrusted.is_trusted());
    }
}
