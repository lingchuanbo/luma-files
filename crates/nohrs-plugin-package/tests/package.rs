//! End-to-end checks of the `.lfp` package format through its public API:
//! writing, verifying (checksums and signatures), tamper rejection, the trust
//! store and atomic unpacking.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::panic
)]

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use nohrs_plugin_package::{
    CHECKSUMS_PATH, PackageEntry, PackageError, SIGNATURE_PATH, SIGNER_PATH, SigningKey,
    TrustStatus, TrustStore, unpack_package, verify_package, write_package,
};

const MANIFEST: &str = "[plugin]\nid = \"demo\"\nname = \"Demo\"\nversion = \"1.2.3\"\napi = \"0.2\"\nkinds = [\"content\"]\n";

fn payload() -> Vec<PackageEntry> {
    vec![
        PackageEntry::new("plugin.toml", MANIFEST.as_bytes()),
        PackageEntry::new("component.wasm", b"component bytes".as_slice()),
        PackageEntry::new("README.md", b"read me".as_slice()),
        PackageEntry::new("LICENSE", b"MIT".as_slice()),
        PackageEntry::new("icon.png", b"png".as_slice()),
        PackageEntry::new("i18n/pt.toml", b"name = \"Demo\"\n".as_slice()),
    ]
}

fn read_zip(path: &Path) -> Vec<(String, Vec<u8>)> {
    let file = std::fs::File::open(path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        entries.push((entry.name().to_owned(), bytes));
    }
    entries
}

fn write_zip(path: &Path, entries: &[(String, Vec<u8>)]) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        zip.start_file(name.clone(), options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

/// Reads the package, lets `edit` change its entries and writes it back.
fn rewrite(path: &Path, edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) {
    let mut entries = read_zip(path);
    edit(&mut entries);
    write_zip(path, &entries);
}

/// Copies `source` to a fresh path, applies `edit` to the copy's entries and
/// returns the copy, so every tamper case gets its own file.
fn variant(
    source: &Path,
    destination: &Path,
    edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>),
) -> PathBuf {
    std::fs::copy(source, destination).unwrap();
    rewrite(destination, edit);
    destination.to_path_buf()
}

fn legacy_zip(path: &Path) {
    write_zip(
        path,
        &[
            ("plugin.toml".into(), MANIFEST.as_bytes().to_vec()),
            ("component.wasm".into(), b"legacy component".to_vec()),
            ("README.md".into(), b"read me".to_vec()),
        ],
    );
}

fn entry_mut<'a>(entries: &'a mut [(String, Vec<u8>)], name: &str) -> &'a mut Vec<u8> {
    &mut entries
        .iter_mut()
        .find(|(candidate, _)| candidate == name)
        .unwrap_or_else(|| panic!("{name} is in the package"))
        .1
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

fn scratch(name: &str) -> PathBuf {
    tempfile::Builder::new()
        .prefix(&format!("nohrs-lfp-{name}-"))
        .tempdir()
        .unwrap()
        .keep()
}

#[test]
fn a_legacy_package_without_meta_inf_is_unsigned_and_still_installs() {
    let dir = scratch("legacy");
    let package = dir.join("legacy.lfp");
    legacy_zip(&package);
    let trust = TrustStore::default();

    let summary = verify_package(&package, &trust).unwrap();
    assert_eq!(summary.manifest.id, "demo");
    assert_eq!(summary.manifest.version, "1.2.3");
    assert_eq!(summary.status, TrustStatus::Unsigned);
    assert!(summary.checksums.is_empty());
    assert_eq!(summary.signer, None);
    assert_eq!(
        summary.entries,
        ["plugin.toml", "component.wasm", "README.md"]
    );

    let root = dir.join("wasm");
    let installed = unpack_package(&package, &root, &trust).unwrap();
    assert_eq!(installed.id(), "demo");
    assert_eq!(installed.status(), &TrustStatus::Unsigned);
    assert_eq!(
        installed.final_dir,
        std::path::absolute(&root).unwrap().join("demo")
    );
    assert_eq!(
        std::fs::read(installed.final_dir.join("dist/demo.wasm")).unwrap(),
        b"legacy component"
    );
    assert!(!installed.final_dir.join("component.wasm").exists());
    assert_eq!(
        std::fs::read(installed.final_dir.join("README.md")).unwrap(),
        b"read me"
    );
    assert!(!installed.final_dir.join("META-INF").exists());
    assert_eq!(dotted_entries(&root), Vec::<String>::new());
}

#[test]
fn a_checksummed_unsigned_package_is_checksums_only() {
    let dir = scratch("checksums-only");
    let package = dir.join("demo-1.2.3.lfp");
    let packed = write_package(&package, &payload(), None).unwrap();
    assert_eq!(packed.signer, None);
    assert_eq!(
        packed.entries,
        [
            "plugin.toml",
            "component.wasm",
            "README.md",
            "LICENSE",
            "icon.png",
            "i18n/pt.toml",
            CHECKSUMS_PATH,
        ]
    );
    let checksum_names: Vec<&str> = packed
        .checksums
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        checksum_names,
        [
            "LICENSE",
            "README.md",
            "component.wasm",
            "i18n/pt.toml",
            "icon.png",
            "plugin.toml"
        ]
    );
    assert!(packed.size > 0);

    // The archive carries exactly one metadata file: the checksum listing.
    let names: Vec<String> = read_zip(&package)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(names.contains(&CHECKSUMS_PATH.to_owned()));
    assert!(!names.contains(&SIGNATURE_PATH.to_owned()));
    assert!(!names.contains(&SIGNER_PATH.to_owned()));
    let checksum_text = String::from_utf8(entry_bytes(&package, CHECKSUMS_PATH)).unwrap();
    assert!(checksum_text.contains("  plugin.toml\n"), "{checksum_text}");
    assert!(
        checksum_text.contains("  i18n/pt.toml\n"),
        "{checksum_text}"
    );
    assert!(!checksum_text.contains("META-INF"), "{checksum_text}");

    let summary = verify_package(&package, &TrustStore::default()).unwrap();
    assert_eq!(summary.status, TrustStatus::ChecksumsOnly);
    assert!(!summary.status.is_signed());
    assert!(!summary.status.is_trusted());
    assert_eq!(summary.signer, None);
    assert_eq!(summary.checksums, packed.checksums);
}

fn entry_bytes(path: &Path, name: &str) -> Vec<u8> {
    read_zip(path)
        .into_iter()
        .find(|(candidate, _)| candidate == name)
        .unwrap_or_else(|| panic!("{name} is in the package"))
        .1
}

#[test]
fn a_signed_package_is_trusted_only_when_its_key_is_in_the_store() {
    let dir = scratch("signed");
    let package = dir.join("demo-1.2.3.lfp");
    let key = SigningKey::generate().unwrap();
    let public = key.public_key();
    let packed = write_package(&package, &payload(), Some(&key)).unwrap();
    assert_eq!(packed.signer, Some(public.clone()));
    assert_eq!(
        packed.entries[packed.entries.len() - 3..],
        [CHECKSUMS_PATH, SIGNATURE_PATH, SIGNER_PATH]
    );

    // The signer public key travels in the package as hex text.
    let signer_text = String::from_utf8(entry_bytes(&package, SIGNER_PATH)).unwrap();
    assert_eq!(signer_text.trim(), public.to_hex());
    assert!(signer_text.ends_with('\n'));
    // The signature is 64 raw bytes.
    assert_eq!(entry_bytes(&package, SIGNATURE_PATH).len(), 64);

    // Without the key in the trust store the signature verifies, but the
    // publisher is untrusted and the fingerprint identifies the key.
    let empty = TrustStore::default();
    let summary = verify_package(&package, &empty).unwrap();
    assert_eq!(
        summary.status,
        TrustStatus::SignedUntrusted {
            fingerprint: public.fingerprint().to_owned()
        }
    );
    assert_eq!(summary.signer.as_ref(), Some(&public));
    assert!(summary.status.is_signed());
    assert!(!summary.status.is_trusted());

    // A store trusting a different key does not make this one trusted.
    let other = SigningKey::generate().unwrap().public_key();
    let mut unrelated = TrustStore::default();
    unrelated.trust("Someone else", &other);
    assert_eq!(
        verify_package(&package, &unrelated).unwrap().status,
        TrustStatus::SignedUntrusted {
            fingerprint: public.fingerprint().to_owned()
        }
    );

    // Trusting the signer's key makes the status trusted and names it.
    let mut store = TrustStore::default();
    store.trust("BoBO", &public);
    let summary = verify_package(&package, &store).unwrap();
    assert_eq!(
        summary.status,
        TrustStatus::SignedTrusted {
            name: "BoBO".into(),
            fingerprint: public.fingerprint().to_owned()
        }
    );
    assert!(summary.status.is_trusted());
    assert_eq!(summary.status.name(), Some("BoBO"));
    assert_eq!(summary.signer.as_ref(), Some(&public));

    // The package still installs when untrusted, with that status reported.
    let root = dir.join("wasm");
    let installed = unpack_package(&package, &root, &empty).unwrap();
    assert_eq!(
        installed.status(),
        &TrustStatus::SignedUntrusted {
            fingerprint: public.fingerprint().to_owned()
        }
    );
    assert_eq!(
        std::fs::read(installed.final_dir.join("dist/demo.wasm")).unwrap(),
        b"component bytes"
    );
    assert_eq!(
        std::fs::read(installed.final_dir.join("i18n/pt.toml")).unwrap(),
        b"name = \"Demo\"\n"
    );
    assert!(!installed.final_dir.join("META-INF").exists());
}

#[test]
fn tampering_with_a_payload_file_is_a_checksum_mismatch() {
    let dir = scratch("tamper-payload");
    let signed = dir.join("signed.lfp");
    let key = SigningKey::generate().unwrap();
    write_package(&signed, &payload(), Some(&key)).unwrap();
    let trust = TrustStore::default();

    // One flipped byte in the component.
    let tampered = variant(&signed, &dir.join("tampered-component.lfp"), |entries| {
        let component = entry_mut(entries, "component.wasm");
        let last = component.len() - 1;
        component[last] ^= 0x01;
    });
    let error = verify_package(&tampered, &trust).unwrap_err();
    match &error {
        PackageError::ChecksumMismatch {
            name,
            expected,
            actual,
        } => {
            assert_eq!(name, "component.wasm");
            assert_ne!(expected, actual);
        }
        other => panic!("expected a checksum mismatch, got {other:?}"),
    }
    assert!(
        error
            .to_string()
            .contains("checksum mismatch for component.wasm"),
        "{error}"
    );

    // A flipped byte in an optional file is caught too.
    let tampered_optional = variant(&signed, &dir.join("tampered-readme.lfp"), |entries| {
        let readme = entry_mut(entries, "README.md");
        readme[0] = b'R';
    });
    let error = verify_package(&tampered_optional, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::ChecksumMismatch { name, .. } if name == "README.md"),
        "{error:?}"
    );

    // The same holds for an unsigned checksums-only package.
    let unsigned = dir.join("unsigned.lfp");
    write_package(&unsigned, &payload(), None).unwrap();
    let tampered_unsigned = variant(&unsigned, &dir.join("tampered-manifest.lfp"), |entries| {
        entry_mut(entries, "plugin.toml").extend_from_slice(b"\n# changed\n");
    });
    let error = verify_package(&tampered_unsigned, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::ChecksumMismatch { name, .. } if name == "plugin.toml"),
        "{error:?}"
    );
}

#[test]
fn removing_or_adding_payload_files_is_rejected() {
    let dir = scratch("tamper-entries");
    let package = dir.join("demo.lfp");
    let key = SigningKey::generate().unwrap();
    write_package(&package, &payload(), Some(&key)).unwrap();
    let trust = TrustStore::default();

    // A listed file removed from the archive.
    let missing = variant(&package, &dir.join("missing-readme.lfp"), |entries| {
        entries.retain(|(name, _)| name != "README.md");
    });
    let error = verify_package(&missing, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::MissingListedEntry(name) if name == "README.md"),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("which is not in the package"),
        "{error}"
    );

    // An extra file that is not in the checksum listing.
    let extra = variant(&package, &dir.join("extra-entry.lfp"), |entries| {
        entries.push(("evil.wasm".into(), b"extra".to_vec()));
    });
    let error = verify_package(&extra, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::UnlistedEntry(name) if name == "evil.wasm"),
        "{error:?}"
    );
    assert!(error.to_string().contains("not listed"), "{error}");

    // Replacing a listed file with a directory entry of the same name does
    // not satisfy the listing either.
    let directory = variant(&package, &dir.join("directory-entry.lfp"), |entries| {
        entries.retain(|(name, _)| name != "icon.png");
        entries.push(("icon.png/".into(), Vec::new()));
    });
    let error = verify_package(&directory, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::MissingListedEntry(name) if name == "icon.png"),
        "{error:?}"
    );
}

#[test]
fn tampering_with_the_checksums_or_signature_is_rejected() {
    let dir = scratch("tamper-meta");
    let signed = dir.join("signed.lfp");
    let key = SigningKey::generate().unwrap();
    write_package(&signed, &payload(), Some(&key)).unwrap();
    let trust = TrustStore::default();

    // Change one checksum hash without touching the payload: the signature
    // over the checksum file stops verifying.
    let bad_checksums = variant(&signed, &dir.join("bad-checksums.lfp"), |entries| {
        let bytes = entry_mut(entries, CHECKSUMS_PATH);
        let first = bytes[0];
        bytes[0] = if first == b'0' { b'1' } else { b'0' };
    });
    let error = verify_package(&bad_checksums, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::BadSignature { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("signature is invalid"),
        "{error}"
    );

    // Change a payload byte and rewrite the checksum so it matches again: the
    // signature over the checksum file is what catches the forgery.
    let forged = variant(&signed, &dir.join("forged.lfp"), |entries| {
        let mut changed_component = b"component bytes".to_vec();
        changed_component[0] = b'C';
        *entry_mut(entries, "component.wasm") = changed_component.clone();
        let checksums = String::from_utf8(entry_mut(entries, CHECKSUMS_PATH).clone()).unwrap();
        let new_hash = nohrs_plugin_package::sha256_hex(&changed_component);
        let old_line = checksums
            .lines()
            .find(|line| line.ends_with("  component.wasm"))
            .unwrap();
        let old_hash = &old_line[..64];
        let updated = checksums.replace(old_hash, &new_hash);
        *entry_mut(entries, CHECKSUMS_PATH) = updated.into_bytes();
    });
    let error = verify_package(&forged, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::BadSignature { .. }),
        "{error:?}"
    );

    // A flipped signature byte.
    let bad_signature = variant(&signed, &dir.join("bad-signature.lfp"), |entries| {
        let signature = entry_mut(entries, SIGNATURE_PATH);
        signature[0] ^= 0x80;
    });
    let error = verify_package(&bad_signature, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::BadSignature { fingerprint } if fingerprint == key.public_key().fingerprint()),
        "{error:?}"
    );

    // A signature truncated to fewer than 64 bytes.
    let short_signature = variant(&signed, &dir.join("short-signature.lfp"), |entries| {
        entry_mut(entries, SIGNATURE_PATH).truncate(10);
    });
    let error = verify_package(&short_signature, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::SignatureMalformed(_)),
        "{error:?}"
    );

    // Replacing the embedded signer key with someone else's: the signature
    // no longer verifies under the key the package names.
    let other = SigningKey::generate().unwrap();
    let swapped_signer = variant(&signed, &dir.join("swapped-signer.lfp"), |entries| {
        *entry_mut(entries, SIGNER_PATH) =
            format!("{}\n", other.public_key().to_hex()).into_bytes();
    });
    let error = verify_package(&swapped_signer, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::BadSignature { .. }),
        "{error:?}"
    );

    // Signer key files that are not keys at all.
    let junk_signer = variant(&signed, &dir.join("junk-signer.lfp"), |entries| {
        *entry_mut(entries, SIGNER_PATH) = b"not a key\n".to_vec();
    });
    let error = verify_package(&junk_signer, &trust).unwrap_err();
    assert!(matches!(error, PackageError::InvalidSigner(_)), "{error:?}");

    // An unsigned checksums-only package with a modified checksum line fails
    // the checksum comparison instead.
    let unsigned = dir.join("unsigned.lfp");
    write_package(&unsigned, &payload(), None).unwrap();
    let bad_unsigned = variant(
        &unsigned,
        &dir.join("bad-unsigned-checksums.lfp"),
        |entries| {
            let bytes = entry_mut(entries, CHECKSUMS_PATH);
            bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
        },
    );
    let error = verify_package(&bad_unsigned, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::ChecksumMismatch { .. }),
        "{error:?}"
    );

    // Reordering/blank lines in an unsigned listing is not canonical.
    let reordered = dir.join("reordered.lfp");
    write_package(&reordered, &payload(), None).unwrap();
    let blank_line = variant(&reordered, &dir.join("blank-line.lfp"), |entries| {
        entry_mut(entries, CHECKSUMS_PATH).extend_from_slice(b"\n");
    });
    let error = verify_package(&blank_line, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::ChecksumsMalformed(_)),
        "{error:?}"
    );
}

#[test]
fn incomplete_or_unexpected_metadata_is_rejected() {
    let dir = scratch("metadata-shape");
    let signed = dir.join("signed.lfp");
    let key = SigningKey::generate().unwrap();
    write_package(&signed, &payload(), Some(&key)).unwrap();
    let trust = TrustStore::default();

    // Signature without its public key.
    let no_signer = variant(&signed, &dir.join("no-signer.lfp"), |entries| {
        entries.retain(|(name, _)| name != SIGNER_PATH);
    });
    let error = verify_package(&no_signer, &trust).unwrap_err();
    assert!(
        matches!(
            error,
            PackageError::MissingCompanion {
                present: SIGNATURE_PATH,
                missing: SIGNER_PATH
            }
        ),
        "{error:?}"
    );

    // Public key without a signature (a dangling key is not a signed package).
    let no_signature = variant(&signed, &dir.join("no-signature.lfp"), |entries| {
        entries.retain(|(name, _)| name != SIGNATURE_PATH);
    });
    let error = verify_package(&no_signature, &trust).unwrap_err();
    assert!(
        matches!(
            error,
            PackageError::MissingCompanion {
                present: SIGNER_PATH,
                missing: SIGNATURE_PATH
            }
        ),
        "{error:?}"
    );

    // Signature metadata but no checksum listing.
    let no_checksums = variant(&signed, &dir.join("no-checksums.lfp"), |entries| {
        entries.retain(|(name, _)| name != CHECKSUMS_PATH);
    });
    let error = verify_package(&no_checksums, &trust).unwrap_err();
    assert!(
        matches!(
            error,
            PackageError::MissingCompanion {
                present: SIGNATURE_PATH,
                missing: CHECKSUMS_PATH
            }
        ),
        "{error:?}"
    );

    // An unknown file under META-INF/.
    let unknown_meta = variant(&signed, &dir.join("unknown-meta.lfp"), |entries| {
        entries.push(("META-INF/evil.sh".into(), b"x".to_vec()));
    });
    let error = verify_package(&unknown_meta, &trust).unwrap_err();
    assert!(
        matches!(&error, PackageError::UnexpectedEntry(name) if name == "META-INF/evil.sh"),
        "{error:?}"
    );

    // An empty checksum listing is malformed.
    let empty_checksums = dir.join("empty-checksums.lfp");
    write_package(&empty_checksums, &payload(), None).unwrap();
    let empty_checksums = variant(
        &empty_checksums,
        &dir.join("empty-checksums-copy.lfp"),
        |entries| {
            *entry_mut(entries, CHECKSUMS_PATH) = Vec::new();
        },
    );
    let error = verify_package(&empty_checksums, &trust).unwrap_err();
    assert!(
        matches!(error, PackageError::ChecksumsMalformed(_)),
        "{error:?}"
    );
}

#[test]
fn unsafe_and_duplicate_archive_entries_are_refused_before_metadata() {
    let dir = scratch("unsafe");
    let trust = TrustStore::default();
    let unsafe_names = [
        "../evil.txt",
        "/absolute.txt",
        "\\absolute.txt",
        "C:evil.txt",
        "a/../evil.txt",
        "a/./evil.txt",
        "a//evil.txt",
        "./evil.txt",
        "..",
        ".",
    ];
    for (index, bad) in unsafe_names.iter().enumerate() {
        // A legacy-style zip with only the required files and the bad entry:
        // the unsafe path is still reported first.
        let package = dir.join(format!("unsafe-{index}.lfp"));
        write_zip(
            &package,
            &[
                ("plugin.toml".into(), MANIFEST.as_bytes().to_vec()),
                ("component.wasm".into(), b"wasm".to_vec()),
                ((*bad).into(), b"evil".to_vec()),
            ],
        );
        let error = verify_package(&package, &trust).expect_err("unsafe names are refused");
        assert!(
            error.to_string().contains("unsafe path"),
            "{bad:?}: {error}"
        );

        // And a checksummed package with the same bad entry, even if the
        // listing names it.
        let package = dir.join(format!("unsafe-checksummed-{index}.lfp"));
        let mut entries = payload();
        entries.push(PackageEntry::new(*bad, b"evil".as_slice()));
        let error = write_package(&package, &entries, None).expect_err("pack refuses unsafe names");
        assert!(
            matches!(error, PackageError::UnsafePath(_)),
            "{bad:?}: {error:?}"
        );
    }
    // A directory entry with a traversal is refused too.
    let package = dir.join("unsafe-dir.lfp");
    write_zip(
        &package,
        &[
            ("plugin.toml".into(), MANIFEST.as_bytes().to_vec()),
            ("component.wasm".into(), b"wasm".to_vec()),
            ("../evil/".into(), Vec::new()),
        ],
    );
    let error = verify_package(&package, &trust).unwrap_err();
    assert!(error.to_string().contains("unsafe path"), "{error}");

    // Two files with the same name would let one replace the other. The zip
    // writer used here refuses to author such an archive and the zip reader
    // rejects it on open; `read_archive` maps that "Duplicate filename"
    // rejection to `PackageError::DuplicateEntry`, and `write_package` refuses
    // duplicate payload names itself (covered by the unit test).
}

#[test]
fn required_files_and_manifest_are_checked_before_integrity() {
    let dir = scratch("broken");
    let trust = TrustStore::default();
    type RawArchiveCase<'a> = (&'a str, Vec<(&'a str, Vec<u8>)>, &'a str);
    let cases: Vec<RawArchiveCase> = vec![
        (
            "missing-component",
            vec![("plugin.toml", MANIFEST.as_bytes().to_vec())],
            "component.wasm",
        ),
        (
            "missing-manifest",
            vec![("component.wasm", b"wasm".to_vec())],
            "plugin.toml",
        ),
        (
            "invalid-manifest",
            vec![
                ("plugin.toml", b"this is not toml = = =".to_vec()),
                ("component.wasm", b"wasm".to_vec()),
            ],
            "plugin.toml",
        ),
        (
            "unsupported-kind",
            vec![
                (
                    "plugin.toml",
                    b"[plugin]\nid = \"demo\"\nname = \"Demo\"\nversion = \"1\"\napi = \"0.2\"\nkinds = [\"widget\"]\n".to_vec(),
                ),
                ("component.wasm", b"wasm".to_vec()),
            ],
            "plugin.toml",
        ),
    ];
    for (name, files, expected) in cases {
        let package = dir.join(format!("{name}.lfp"));
        let entries: Vec<(String, Vec<u8>)> = files
            .into_iter()
            .map(|(name, bytes)| (name.to_owned(), bytes))
            .collect();
        write_zip(&package, &entries);
        let error = verify_package(&package, &trust).expect_err("broken package is refused");
        assert!(error.to_string().contains(expected), "{name}: {error}");
    }
    // Not a zip at all, and a missing file.
    let not_zip = dir.join("not-a-zip.lfp");
    std::fs::write(&not_zip, b"plain text").unwrap();
    let error = verify_package(&not_zip, &trust).unwrap_err();
    assert!(
        error.to_string().contains("not an .lfp (zip) package"),
        "{error}"
    );
    let error = verify_package(&dir.join("absent.lfp"), &trust).unwrap_err();
    assert!(error.to_string().contains("cannot open"), "{error}");
}

#[test]
fn unpacking_is_atomic_and_a_refused_package_keeps_the_installed_plugin() {
    let dir = scratch("unpack");
    let root = dir.join("wasm");
    let trust = TrustStore::default();

    // Install v1 from a legacy package.
    let first = dir.join("first.lfp");
    legacy_zip(&first);
    let installed = unpack_package(&first, &root, &trust).unwrap();
    let previous_dir = installed.final_dir.clone();
    std::fs::write(previous_dir.join("old-only.txt"), b"old").unwrap();

    // A checksummed package under the same id, with a new component and an
    // optional file that v1 did not have, signed by a key we trust.
    let key = SigningKey::generate().unwrap();
    let mut store = TrustStore::default();
    store.trust("BoBO", &key.public_key());
    let second = dir.join("second.lfp");
    let packed = write_package(
        &second,
        &[
            PackageEntry::new("plugin.toml", MANIFEST.as_bytes()),
            PackageEntry::new("component.wasm", b"new component".as_slice()),
            PackageEntry::new("i18n/pt.toml", b"name = \"Demo\"\n".as_slice()),
        ],
        Some(&key),
    )
    .unwrap();
    assert_eq!(packed.signer.as_ref(), Some(&key.public_key()));

    // Tamper the second package: it must be refused before anything moves,
    // leaving the previously installed plugin and directory untouched.
    let tampered = dir.join("second-tampered.lfp");
    std::fs::copy(&second, &tampered).unwrap();
    rewrite(&tampered, |entries| {
        let component = entry_mut(entries, "component.wasm");
        component[0] ^= 0x20;
    });
    let error = unpack_package(&tampered, &root, &store).unwrap_err();
    assert!(
        matches!(error, PackageError::ChecksumMismatch { .. }),
        "{error:?}"
    );
    assert_eq!(
        std::fs::read(previous_dir.join("dist/demo.wasm")).unwrap(),
        b"legacy component"
    );
    assert_eq!(
        std::fs::read(previous_dir.join("old-only.txt")).unwrap(),
        b"old"
    );
    assert_eq!(
        dotted_entries(&root),
        Vec::<String>::new(),
        "no staging or backup left behind"
    );

    // An untrusted signature still installs (the caller decides whether to
    // warn or require trust); it reports SignedUntrusted.
    let empty = TrustStore::default();
    let untrusted = unpack_package(&second, &root, &empty).unwrap();
    assert!(matches!(
        untrusted.status(),
        TrustStatus::SignedUntrusted { .. }
    ));
    assert_eq!(
        std::fs::read(previous_dir.join("dist/demo.wasm")).unwrap(),
        b"new component"
    );
    assert!(
        !previous_dir.join("old-only.txt").exists(),
        "files of the previous install are gone"
    );
    assert_eq!(
        std::fs::read(previous_dir.join("i18n/pt.toml")).unwrap(),
        b"name = \"Demo\"\n"
    );
    assert!(!previous_dir.join("component.wasm").exists());
    assert!(!previous_dir.join("META-INF").exists());
    assert_eq!(dotted_entries(&root), Vec::<String>::new());

    // Installing the trusted package over it reports the trusted status.
    let trusted = unpack_package(&second, &root, &store).unwrap();
    assert_eq!(
        trusted.status(),
        &TrustStatus::SignedTrusted {
            name: "BoBO".into(),
            fingerprint: key.public_key().fingerprint().to_owned()
        }
    );
    assert_eq!(trusted.final_dir, previous_dir);
    assert_eq!(dotted_entries(&root), Vec::<String>::new());

    // A package with an unsafe entry is refused before creating staging.
    let unsafe_package = dir.join("unsafe.lfp");
    write_zip(
        &unsafe_package,
        &[
            ("plugin.toml".into(), MANIFEST.as_bytes().to_vec()),
            ("component.wasm".into(), b"evil".to_vec()),
            ("../evil.txt".into(), b"evil".to_vec()),
        ],
    );
    let error = unpack_package(&unsafe_package, &root, &store).unwrap_err();
    assert!(matches!(error, PackageError::UnsafePath(_)), "{error:?}");
    assert!(!dir.join("evil.txt").exists());
    assert_eq!(
        std::fs::read(previous_dir.join("dist/demo.wasm")).unwrap(),
        b"new component"
    );
    assert_eq!(dotted_entries(&root), Vec::<String>::new());
}

#[test]
fn keys_generate_sign_and_verification_rejects_a_foreign_signature() {
    let dir = scratch("keys");
    let private = dir.join("keys").join("publisher.key");
    let key = SigningKey::generate().unwrap();
    let files = nohrs_plugin_package::write_key_pair(&private, &key, false).unwrap();
    assert!(files.private_key.is_file());
    assert!(files.public_key.is_file());
    let reloaded = SigningKey::from_file(&files.private_key).unwrap();
    assert_eq!(reloaded.public_key(), files.public);
    let public = nohrs_plugin_package::PublicKey::from_file(&files.public_key).unwrap();
    assert_eq!(public, files.public);

    // Sign with the reloaded key and verify through the public key file.
    let package = dir.join("signed.lfp");
    write_package(&package, &payload(), Some(&reloaded)).unwrap();
    let mut store = TrustStore::default();
    store.trust("Publisher", &public);
    let store_path = dir.join("config").join("trusted-keys.toml");
    store.save(&store_path).unwrap();
    let loaded = TrustStore::load(&store_path).unwrap();
    let summary = verify_package(&package, &loaded).unwrap();
    assert_eq!(
        summary.status,
        TrustStatus::SignedTrusted {
            name: "Publisher".into(),
            fingerprint: public.fingerprint().to_owned()
        }
    );

    // A package signed by a different key is untrusted under this store.
    let foreign = SigningKey::generate().unwrap();
    let foreign_package = dir.join("foreign.lfp");
    write_package(&foreign_package, &payload(), Some(&foreign)).unwrap();
    let summary = verify_package(&foreign_package, &loaded).unwrap();
    assert_eq!(
        summary.status,
        TrustStatus::SignedUntrusted {
            fingerprint: foreign.public_key().fingerprint().to_owned()
        }
    );
}
