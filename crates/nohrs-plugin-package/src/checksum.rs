//! `META-INF/checksums.sha256`: the SHA-256 of every payload file.
//!
//! The file is canonical text: one sorted line per payload entry, each
//! `<64 lowercase hex>  <archive name>\n` (two spaces between the hash and
//! the name, one trailing newline per line). Verifying a package recomputes
//! the listing from the archive and compares the bytes, so a reordered or
//! reformatted file is refused as well as one with a wrong hash.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use crate::{META_INF_DIR, PackageError, safe_archive_name};

/// One payload entry's SHA-256 as recorded in `META-INF/checksums.sha256`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecksumEntry {
    /// Archive name of the payload file, forward-slash separated.
    pub name: String,
    /// Lowercase hexadecimal SHA-256 of the file's bytes.
    pub sha256: String,
}

impl ChecksumEntry {
    /// Computes the checksum entry for `bytes` stored under `name`.
    pub fn for_bytes(name: impl Into<String>, bytes: &[u8]) -> Self {
        Self {
            name: name.into(),
            sha256: sha256_hex(bytes),
        }
    }
}

/// The lowercase hexadecimal SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// Renders the canonical checksum file: entries sorted by archive name, one
/// `<hex>  <name>\n` line each.
///
/// The input order is irrelevant; the output is always sorted. Callers are
/// expected to have rejected duplicate names already (the archive reader
/// does); duplicates would simply produce two lines and then fail parsing.
pub fn render_checksum_file(entries: &[ChecksumEntry]) -> Vec<u8> {
    let mut sorted: Vec<&ChecksumEntry> = entries.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    let mut text = String::new();
    for entry in sorted {
        text.push_str(&entry.sha256);
        text.push_str("  ");
        text.push_str(&entry.name);
        text.push('\n');
    }
    text.into_bytes()
}

/// Parses `META-INF/checksums.sha256`, enforcing its exact line format.
///
/// Sorting is checked later by [`verify_checksums`] against the canonical
/// rendering, so this reports only format problems: non-UTF-8, a line without
/// its newline, a hash that is not 64 lowercase hex characters, a separator
/// other than exactly two spaces, an empty name, or a duplicate name.
pub fn parse_checksum_file(bytes: &[u8]) -> Result<Vec<ChecksumEntry>, PackageError> {
    let malformed = |detail: String| PackageError::ChecksumsMalformed(detail);
    let text =
        std::str::from_utf8(bytes).map_err(|_| malformed(String::from("it is not UTF-8")))?;
    let mut entries: Vec<ChecksumEntry> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (index, raw) in text.split_inclusive('\n').enumerate() {
        let line_number = index + 1;
        let Some(line) = raw.strip_suffix('\n') else {
            return Err(malformed(format!(
                "line {line_number} is not newline-terminated"
            )));
        };
        if line.is_empty() {
            return Err(malformed(format!("line {line_number} is empty")));
        }
        let Some(hash) = line.get(..64).filter(|hash| {
            hash.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }) else {
            return Err(malformed(format!(
                "line {line_number} must start with 64 lowercase hex characters (a SHA-256)"
            )));
        };
        let rest = &line[64..];
        let Some(name) = rest.strip_prefix("  ") else {
            return Err(malformed(format!(
                "line {line_number} must separate the hash and the file name with two spaces"
            )));
        };
        if name.is_empty() {
            return Err(malformed(format!("line {line_number} has no file name")));
        }
        if name.contains(['\r', '\0']) {
            return Err(malformed(format!(
                "line {line_number} has a control character in its file name"
            )));
        }
        if !seen.insert(name.to_owned()) {
            return Err(malformed(format!("duplicate entry for {name}")));
        }
        entries.push(ChecksumEntry {
            name: name.to_owned(),
            sha256: hash.to_owned(),
        });
    }
    if entries.is_empty() {
        return Err(malformed(String::from("it lists no files")));
    }
    Ok(entries)
}

/// Verifies `stored` (the bytes of `META-INF/checksums.sha256`) against the
/// payload files read from the same archive.
///
/// * every payload entry must be listed ([`PackageError::UnlistedEntry`]);
/// * every listed entry must exist in the payload
///   ([`PackageError::MissingListedEntry`]);
/// * every listed SHA-256 must match the payload bytes
///   ([`PackageError::ChecksumMismatch`]);
/// * the file must be exactly the canonical sorted rendering
///   ([`PackageError::ChecksumsNotCanonical`]).
///
/// Returns the parsed entries in file order (which the last check proves is
/// sorted) so callers can report what was covered.
pub fn verify_checksums(
    stored: &[u8],
    payload: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<ChecksumEntry>, PackageError> {
    let entries = parse_checksum_file(stored)?;
    for entry in &entries {
        if !safe_archive_name(&entry.name) {
            return Err(PackageError::UnsafePath(entry.name.clone()));
        }
        if entry.name.starts_with(META_INF_DIR) {
            return Err(PackageError::ChecksumsMalformed(format!(
                "{} is package metadata, not a payload file",
                entry.name
            )));
        }
    }
    let listed: BTreeSet<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    for name in payload.keys() {
        if !listed.contains(name.as_str()) {
            return Err(PackageError::UnlistedEntry(name.clone()));
        }
    }
    for entry in &entries {
        let Some(bytes) = payload.get(&entry.name) else {
            return Err(PackageError::MissingListedEntry(entry.name.clone()));
        };
        let actual = sha256_hex(bytes);
        if actual != entry.sha256 {
            return Err(PackageError::ChecksumMismatch {
                name: entry.name.clone(),
                expected: entry.sha256.clone(),
                actual,
            });
        }
    }
    if render_checksum_file(&entries) != stored {
        return Err(PackageError::ChecksumsNotCanonical);
    }
    Ok(entries)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn payload(files: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
        files
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
            .collect()
    }

    fn checksums(files: &[(&str, &[u8])]) -> Vec<u8> {
        let entries: Vec<ChecksumEntry> = files
            .iter()
            .map(|(name, bytes)| ChecksumEntry::for_bytes(*name, bytes))
            .collect();
        render_checksum_file(&entries)
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn checksum_file_round_trips_in_sorted_order() {
        let files: [(&str, &[u8]); 2] = [("plugin.toml", b"manifest"), ("component.wasm", b"wasm")];
        let entries = vec![
            ChecksumEntry::for_bytes("plugin.toml", b"manifest"),
            ChecksumEntry::for_bytes("component.wasm", b"wasm"),
        ];
        // Rendering sorts by archive name, whatever order it is handed.
        let rendered = render_checksum_file(&entries);
        let text = String::from_utf8(rendered.clone()).unwrap();
        let names: Vec<&str> = text
            .lines()
            .map(|line| line.split_once("  ").unwrap().1)
            .collect();
        assert_eq!(names, ["component.wasm", "plugin.toml"]);
        assert!(text.ends_with('\n'));
        assert_eq!(parse_checksum_file(&rendered).unwrap(), {
            let mut sorted = entries.clone();
            sorted.sort_by(|left, right| left.name.cmp(&right.name));
            sorted
        });
        let verified = verify_checksums(&rendered, &payload(&files)).unwrap();
        assert_eq!(verified.len(), 2);
    }

    #[test]
    fn a_tampered_payload_byte_is_a_checksum_mismatch() {
        let stored = checksums(&[("plugin.toml", b"manifest"), ("component.wasm", b"wasm")]);
        let tampered = payload(&[("plugin.toml", b"manifest"), ("component.wasm", b"wasN")]);
        let error = verify_checksums(&stored, &tampered).unwrap_err();
        match &error {
            PackageError::ChecksumMismatch {
                name,
                expected,
                actual,
            } => {
                assert_eq!(name, "component.wasm");
                assert_ne!(expected, actual);
                assert_eq!(actual, &sha256_hex(b"wasN"));
            }
            other => panic!("expected a checksum mismatch, got {other:?}"),
        }
        assert!(
            error
                .to_string()
                .contains("checksum mismatch for component.wasm")
        );
    }

    #[test]
    fn removing_or_adding_a_payload_entry_is_rejected() {
        let stored = checksums(&[("plugin.toml", b"manifest"), ("component.wasm", b"wasm")]);
        // `component.wasm` is listed but gone from the archive.
        let missing = payload(&[("plugin.toml", b"manifest")]);
        let error = verify_checksums(&stored, &missing).unwrap_err();
        assert!(
            matches!(&error, PackageError::MissingListedEntry(name) if name == "component.wasm"),
            "{error:?}"
        );
        // An extra payload file is not covered by the checksum listing.
        let extra = payload(&[
            ("plugin.toml", b"manifest"),
            ("component.wasm", b"wasm"),
            ("evil.wasm", b"extra"),
        ]);
        let error = verify_checksums(&stored, &extra).unwrap_err();
        assert!(
            matches!(&error, PackageError::UnlistedEntry(name) if name == "evil.wasm"),
            "{error:?}"
        );
    }

    #[test]
    fn malformed_checksum_lines_are_rejected() {
        let good_hash = "0".repeat(64);
        let cases = [
            (format!("{good_hash} plugin.toml\n"), "two spaces"),
            (format!("{good_hash}  plugin.toml"), "newline-terminated"),
            (
                format!("{}  plugin.toml\r\n", good_hash),
                "control character",
            ),
            (
                format!("{}  plugin.toml\n", "A".repeat(64)),
                "lowercase hex",
            ),
            (
                format!("{}  plugin.toml\n", "g".repeat(64)),
                "lowercase hex",
            ),
            (format!("{good_hash}  \n"), "no file name"),
            (
                format!("{good_hash}  plugin.toml\n{good_hash}  plugin.toml\n"),
                "duplicate entry",
            ),
            (format!("\n{good_hash}  plugin.toml\n"), "empty"),
            (String::new(), "lists no files"),
        ];
        for (text, expected) in cases {
            let error = parse_checksum_file(text.as_bytes()).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "{text:?}: {error} (expected {expected:?})"
            );
        }
        assert!(parse_checksum_file(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn an_unsorted_or_reformatted_checksum_file_is_not_canonical() {
        let files: [(&str, &[u8]); 2] = [("plugin.toml", b"manifest"), ("component.wasm", b"wasm")];
        let stored = checksums(&files);
        let text = String::from_utf8(stored).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.reverse();
        let reversed = format!("{}\n", lines.join("\n"));
        let error = verify_checksums(reversed.as_bytes(), &payload(&files)).unwrap_err();
        assert!(
            matches!(error, PackageError::ChecksumsNotCanonical),
            "{error:?}"
        );
    }

    #[test]
    fn a_listing_cannot_name_metadata_or_unsafe_paths() {
        let files: [(&str, &[u8]); 2] = [("plugin.toml", b"manifest"), ("component.wasm", b"wasm")];
        let payload = payload(&files);
        let stored = checksums(&files);
        // A metadata file cannot be smuggled into the checksum listing.
        let metadata = format!(
            "{}  META-INF/checksums.sha256\n{}",
            "0".repeat(64),
            String::from_utf8(stored.clone()).unwrap()
        );
        let error = verify_checksums(metadata.as_bytes(), &payload).unwrap_err();
        assert!(error.to_string().contains("not a payload file"), "{error}");
        // An unsafe name in the listing is refused as an unsafe path.
        let unsafe_name = format!(
            "{}  ../evil.txt\n{}",
            "0".repeat(64),
            String::from_utf8(stored.clone()).unwrap()
        );
        let error = verify_checksums(unsafe_name.as_bytes(), &payload).unwrap_err();
        assert!(matches!(error, PackageError::UnsafePath(_)), "{error:?}");
        // Sanity: the untouched payload still verifies.
        assert!(verify_checksums(&stored, &payload).is_ok());
    }
}
