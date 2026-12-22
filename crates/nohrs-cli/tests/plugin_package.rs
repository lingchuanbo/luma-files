//! End-to-end checks of `.lfp` package integrity and publisher signatures
//! through the real `noh` binary: key generation, checksummed packing,
//! signing, trusting keys, verifying and installing, and refusing tampered
//! packages or untrusted ones under `--require-signature`.
//!
//! Every test works in a scratch directory under `target/verify/` and passes
//! `--config-dir` (or explicit install paths), so the real LumaFiles profile
//! and its `trusted-keys.toml` are never read or written.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nohrs_plugin_package::{
    CHECKSUMS_PATH, PublicKey, SIGNATURE_PATH, TrustStatus, TrustStore, verify_package,
};

const VERSION: &str = "1.2.3";

fn noh() -> Command {
    Command::new(env!("CARGO_BIN_EXE_noh"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn report(output: &Output) -> String {
    format!("stdout:\n{}\nstderr:\n{}", stdout(output), stderr(output))
}

fn run(args: &[&str]) -> Output {
    noh().args(args).output().expect("noh could not be started")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("the repository root exists")
}

/// A fresh scratch directory under `target/verify/` for one test.
fn scratch(name: &str) -> PathBuf {
    let directory = repo_root()
        .join("target")
        .join("verify")
        .join(format!("p4-lfp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn manifest(id: &str, version: &str) -> String {
    format!(
        "[plugin]\nid = \"{id}\"\nname = \"Demo Plugin\"\nversion = \"{version}\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
    )
}

/// A fake plugin source directory with every optional payload file, so
/// checksums are exercised across `plugin.toml`, `component.wasm`, README,
/// LICENSE, icon and `i18n/*.toml`. `--no-build` packs the `dist/` file as-is.
fn fake_plugin(dir: &Path, id: &str, version: &str, component: &[u8]) {
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::create_dir_all(dir.join("i18n")).unwrap();
    std::fs::write(dir.join("plugin.toml"), manifest(id, version)).unwrap();
    std::fs::write(dir.join("dist").join(format!("{id}.wasm")), component).unwrap();
    std::fs::write(dir.join("README.md"), b"# Demo\n").unwrap();
    std::fs::write(dir.join("LICENSE"), b"MIT\n").unwrap();
    std::fs::write(dir.join("icon.png"), b"not really a png\n").unwrap();
    std::fs::write(dir.join("i18n/en.toml"), b"name = \"Demo\"\n").unwrap();
    std::fs::write(dir.join("i18n/pt.toml"), b"name = \"Demo\"\n").unwrap();
}

fn keygen(private: &Path) -> Output {
    noh()
        .args(["plugin", "keygen", "--out"])
        .arg(private)
        .output()
        .unwrap()
}

fn pack(dir: &Path, out_dir: &Path, sign: Option<&Path>) -> Output {
    let mut command = noh();
    command
        .args(["plugin", "pack"])
        .arg(dir)
        .arg("--out")
        .arg(out_dir)
        .arg("--no-build");
    if let Some(private) = sign {
        command.arg("--sign").arg(private);
    }
    command.output().unwrap()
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

/// Writes a copy of `source` at `destination` after `edit` changes its zip
/// entries, giving every tamper case its own file.
fn tamper(source: &Path, destination: &Path, edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) {
    let mut entries = read_zip(source);
    edit(&mut entries);
    write_zip(destination, &entries);
}

fn entry_mut<'a>(entries: &'a mut [(String, Vec<u8>)], name: &str) -> &'a mut Vec<u8> {
    &mut entries
        .iter_mut()
        .find(|(candidate, _)| candidate == name)
        .unwrap_or_else(|| panic!("{name} is in the package"))
        .1
}

/// A raw legacy `.lfp` without `META-INF/`, like packages written before
/// integrity support.
fn legacy_zip(path: &Path, id: &str) {
    write_zip(
        path,
        &[
            ("plugin.toml".into(), manifest(id, VERSION).into_bytes()),
            ("component.wasm".into(), b"legacy component".to_vec()),
            ("README.md".into(), b"legacy readme".to_vec()),
        ],
    );
}

#[test]
fn keygen_writes_a_private_seed_and_public_key_and_refuses_to_overwrite() {
    let dir = scratch("keygen");
    let private = dir.join("keys").join("publisher.key");
    let public = dir.join("keys").join("publisher.pub");
    let output = keygen(&private);
    assert!(output.status.success(), "{}", report(&output));
    let text = stdout(&output);
    assert!(text.contains("private   "), "{text}");
    assert!(text.contains(&private.display().to_string()), "{text}");
    assert!(text.contains(&public.display().to_string()), "{text}");
    assert!(text.contains("public key "), "{text}");
    assert!(text.contains("fingerprint "), "{text}");
    assert!(text.contains("trust     noh plugin trust"), "{text}");
    assert!(text.contains("sign      noh plugin pack --sign"), "{text}");

    // Private: 32-byte seed as 64 hex characters plus a newline, kept secret.
    let seed_text = std::fs::read_to_string(&private).unwrap();
    assert_eq!(seed_text.trim().len(), 64, "{seed_text:?}");
    assert!(
        seed_text
            .trim()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert!(seed_text.ends_with('\n'));
    // Public: 64 hex characters plus a newline; the fingerprint is its SHA-256.
    let public_text = std::fs::read_to_string(&public).unwrap();
    assert_eq!(public_text.trim().len(), 64, "{public_text:?}");
    assert!(public_text.ends_with('\n'));
    let key = PublicKey::from_file(&public).unwrap();
    assert_eq!(key.to_hex(), public_text.trim());
    assert_ne!(seed_text.trim(), public_text.trim());
    assert!(text.contains(key.fingerprint()), "{text}");
    assert!(text.contains(key.short_fingerprint()), "{text}");
    assert!(text.contains(&key.to_hex()), "{text}");

    // A second run must not overwrite the only copy of a signing key.
    let again = keygen(&private);
    assert!(!again.status.success(), "{}", report(&again));
    let again_text = stdout(&again);
    assert!(again_text.contains("already exists"), "{again_text}");
    assert!(again_text.contains("--force"), "{again_text}");
    assert_eq!(std::fs::read_to_string(&private).unwrap(), seed_text);
    assert_eq!(std::fs::read_to_string(&public).unwrap(), public_text);

    // With --force a new key pair replaces both files.
    let forced = noh()
        .args(["plugin", "keygen", "--out"])
        .arg(&private)
        .arg("--force")
        .output()
        .unwrap();
    assert!(forced.status.success(), "{}", report(&forced));
    let new_key = PublicKey::from_file(&public).unwrap();
    assert_ne!(new_key.fingerprint(), key.fingerprint());
    assert_ne!(std::fs::read_to_string(&private).unwrap(), seed_text);

    // Without --out the pair goes to the current directory as plugin-signing.*.
    let cwd = dir.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let default = noh()
        .args(["plugin", "keygen"])
        .current_dir(&cwd)
        .output()
        .unwrap();
    assert!(default.status.success(), "{}", report(&default));
    assert!(cwd.join("plugin-signing.key").is_file());
    assert!(cwd.join("plugin-signing.pub").is_file());
    assert!(
        stdout(&default).contains("plugin-signing.key"),
        "{}",
        stdout(&default)
    );
}

#[test]
fn packing_always_writes_checksums_and_unsigned_packages_install_with_a_warning() {
    let dir = scratch("unsigned");
    let plugin = dir.join("plugin");
    fake_plugin(&plugin, "demo", VERSION, b"component bytes");
    let out_dir = dir.join("out");
    let packed = pack(&plugin, &out_dir, None);
    assert!(packed.status.success(), "{}", report(&packed));
    let text = stdout(&packed);
    let package = out_dir.join(format!("demo-{VERSION}.lfp"));
    assert!(package.is_file(), "{} missing", package.display());
    assert!(text.contains("packed    "), "{text}");
    assert!(
        text.contains(&format!(
            "entries   plugin.toml, component.wasm, README.md, LICENSE, icon.png, i18n/en.toml, i18n/pt.toml, {CHECKSUMS_PATH}"
        )),
        "{text}"
    );
    assert!(
        text.contains("checksums 7 files -> META-INF/checksums.sha256"),
        "{text}"
    );
    assert!(text.contains("unsigned  no publisher signature"), "{text}");
    assert!(!text.contains("signed    "), "{text}");

    // The archive carries the checksum listing and no signature files.
    let names: Vec<String> = read_zip(&package)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(names.contains(&CHECKSUMS_PATH.to_owned()), "{names:?}");
    assert!(!names.contains(&SIGNATURE_PATH.to_owned()), "{names:?}");
    let checksum_text = String::from_utf8(
        read_zip(&package)
            .into_iter()
            .find(|(name, _)| name == CHECKSUMS_PATH)
            .unwrap()
            .1,
    )
    .unwrap();
    for name in [
        "LICENSE",
        "README.md",
        "component.wasm",
        "i18n/en.toml",
        "i18n/pt.toml",
        "icon.png",
        "plugin.toml",
    ] {
        assert!(
            checksum_text.contains(&format!("  {name}\n")),
            "{name}: {checksum_text}"
        );
    }
    // Sorted by archive name, as the format requires.
    let listed: Vec<&str> = checksum_text.lines().map(|line| &line[66..]).collect();
    let mut sorted = listed.clone();
    sorted.sort_unstable();
    assert_eq!(listed, sorted, "{checksum_text}");
    assert!(!checksum_text.contains("META-INF"), "{checksum_text}");

    // The shared verifier sees valid checksums and no publisher signature.
    let summary = verify_package(&package, &TrustStore::default()).unwrap();
    assert_eq!(summary.status, TrustStatus::ChecksumsOnly);
    assert_eq!(summary.checksums.len(), 7);

    // `verify` reports the checksums and that the publisher is not verified.
    let verified = run(&[
        "plugin",
        "verify",
        package.to_str().unwrap(),
        "--config-dir",
        dir.join("config").to_str().unwrap(),
    ]);
    assert!(verified.status.success(), "{}", report(&verified));
    let text = stdout(&verified);
    assert!(
        text.contains("checksums 7 files ok (META-INF/checksums.sha256)"),
        "{text}"
    );
    assert!(
        text.contains("signature none (checksums only: publisher not verified)"),
        "{text}"
    );
    assert!(
        text.contains("warning   the package is not signed"),
        "{text}"
    );
    // `--require-signature` rejects a checksums-only package.
    let required = run(&[
        "plugin",
        "verify",
        package.to_str().unwrap(),
        "--config-dir",
        dir.join("config").to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(!required.status.success(), "{}", report(&required));
    assert!(
        stdout(&required).contains("refused   the package is not signed"),
        "{}",
        stdout(&required)
    );

    // Installing without --require-signature works and warns.
    let config = dir.join("config");
    let installed = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(installed.status.success(), "{}", report(&installed));
    let text = stdout(&installed);
    assert!(text.contains("package   "), "{text}");
    assert!(text.contains("plugin    demo 1.2.3"), "{text}");
    assert!(
        text.contains("signature none (checksums only: publisher not verified)"),
        "{text}"
    );
    assert!(
        text.contains("warning   the package is not signed"),
        "{text}"
    );
    assert!(text.contains("installed demo 1.2.3"), "{text}");
    assert!(text.contains("registered demo in"), "{text}");
    let installed_dir = config.join("plugins").join("wasm").join("demo");
    assert_eq!(
        std::fs::read(installed_dir.join("dist").join("demo.wasm")).unwrap(),
        b"component bytes"
    );
    assert_eq!(
        std::fs::read(installed_dir.join("i18n").join("pt.toml")).unwrap(),
        b"name = \"Demo\"\n"
    );
    assert!(!installed_dir.join("component.wasm").exists());
    assert!(!installed_dir.join("META-INF").exists());
    let registered = std::fs::read_to_string(config.join("plugins.toml")).unwrap();
    assert!(registered.contains("[[wasm]]"), "{registered}");
    assert!(registered.contains("id = \"demo\""), "{registered}");

    // `--require-signature` refuses before anything is installed.
    let strict_config = dir.join("strict-config");
    let rejected = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--config-dir",
        strict_config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(!rejected.status.success(), "{}", report(&rejected));
    let text = stdout(&rejected);
    assert!(
        text.contains("refused   the package is not signed (--require-signature)"),
        "{text}"
    );
    assert!(
        !strict_config
            .join("plugins")
            .join("wasm")
            .join("demo")
            .exists()
    );
    assert!(!strict_config.join("plugins.toml").exists());
}

#[test]
fn legacy_packages_without_meta_inf_verify_as_unsigned_and_install_with_a_warning() {
    let dir = scratch("legacy");
    let package = dir.join("legacy.lfp");
    legacy_zip(&package, "demo");
    let config = dir.join("config");
    let verified = run(&[
        "plugin",
        "verify",
        package.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(verified.status.success(), "{}", report(&verified));
    let text = stdout(&verified);
    assert!(
        text.contains("checksums none (legacy package without META-INF)"),
        "{text}"
    );
    assert!(
        text.contains("signature none (unsigned package: publisher not verified)"),
        "{text}"
    );
    assert!(
        text.contains("warning   the package is unsigned and has no checksums"),
        "{text}"
    );

    // Legacy unsigned packages still install by default, flagged unsigned.
    let installed = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(installed.status.success(), "{}", report(&installed));
    let text = stdout(&installed);
    assert!(
        text.contains("checksums none (legacy package without META-INF)"),
        "{text}"
    );
    assert!(
        text.contains("signature none (unsigned package: publisher not verified)"),
        "{text}"
    );
    assert!(text.contains("warning   the package is unsigned"), "{text}");
    assert!(text.contains("installed demo 1.2.3"), "{text}");
    let installed_dir = config.join("plugins").join("wasm").join("demo");
    assert_eq!(
        std::fs::read(installed_dir.join("dist").join("demo.wasm")).unwrap(),
        b"legacy component"
    );
    assert_eq!(
        std::fs::read(installed_dir.join("README.md")).unwrap(),
        b"legacy readme"
    );

    // `--require-signature` still refuses a legacy package.
    let strict_config = dir.join("strict-config");
    let rejected = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--config-dir",
        strict_config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(!rejected.status.success(), "{}", report(&rejected));
    assert!(
        stdout(&rejected).contains("refused   the package is not signed"),
        "{}",
        stdout(&rejected)
    );
    assert!(
        !strict_config
            .join("plugins")
            .join("wasm")
            .join("demo")
            .exists()
    );
}

#[test]
fn signed_packages_report_trusted_or_untrusted_and_trust_can_be_granted_and_removed() {
    let dir = scratch("signed");
    let plugin = dir.join("plugin");
    fake_plugin(&plugin, "demo", VERSION, b"component bytes");
    let private_a = dir.join("keys").join("a.key");
    let public_a = dir.join("keys").join("a.pub");
    assert!(keygen(&private_a).status.success());
    let key_a = PublicKey::from_file(&public_a).unwrap();
    let private_b = dir.join("keys").join("b.key");
    let public_b = dir.join("keys").join("b.pub");
    assert!(keygen(&private_b).status.success());
    let key_b = PublicKey::from_file(&public_b).unwrap();
    assert_ne!(key_a.fingerprint(), key_b.fingerprint());

    let out_a = dir.join("out-a");
    let packed_a = pack(&plugin, &out_a, Some(&private_a));
    assert!(packed_a.status.success(), "{}", report(&packed_a));
    let text = stdout(&packed_a);
    assert!(
        text.contains(&format!("signed    {} (Ed25519; v1)", key_a.fingerprint())),
        "{text}"
    );
    assert!(
        text.contains("checksums 7 files -> META-INF/checksums.sha256"),
        "{text}"
    );
    assert!(!text.contains("unsigned"), "{text}");
    let package_a = out_a.join(format!("demo-{VERSION}.lfp"));
    let entries = read_zip(&package_a);
    assert_eq!(
        entries.len(),
        10,
        "7 payload + checksums + signature + signer"
    );
    assert_eq!(entry_bytes(&entries, SIGNATURE_PATH).len(), 64);
    assert_eq!(
        String::from_utf8(entry_bytes(&entries, "META-INF/signer.pub"))
            .unwrap()
            .trim(),
        key_a.to_hex()
    );

    // Signed by a second key, for the untrusted cases.
    let out_b = dir.join("out-b");
    let packed_b = pack(&plugin, &out_b, Some(&private_b));
    assert!(packed_b.status.success(), "{}", report(&packed_b));
    let package_b = out_b.join(format!("demo-{VERSION}.lfp"));

    // Without trust: valid signature, untrusted publisher, full fingerprint shown.
    let config = dir.join("config");
    let verified = run(&[
        "plugin",
        "verify",
        package_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(verified.status.success(), "{}", report(&verified));
    let text = stdout(&verified);
    assert!(
        text.contains(&format!(
            "signature valid: untrusted ({})",
            key_a.fingerprint()
        )),
        "{text}"
    );
    assert!(text.contains("warning   the publisher key"), "{text}");
    assert!(text.contains("is not trusted"), "{text}");
    // --require-signature refuses the untrusted signature.
    let required_untrusted = run(&[
        "plugin",
        "verify",
        package_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(
        !required_untrusted.status.success(),
        "{}",
        report(&required_untrusted)
    );
    let text = stdout(&required_untrusted);
    assert!(text.contains("refused   the publisher key"), "{text}");
    assert!(
        text.contains("is not trusted (--require-signature)"),
        "{text}"
    );

    // An ephemeral --trusted-key makes this one command trust the key by its
    // file stem ("a"), requires no store file and writes none.
    let ephemeral = run(&[
        "plugin",
        "verify",
        package_a.to_str().unwrap(),
        "--trusted-key",
        public_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(ephemeral.status.success(), "{}", report(&ephemeral));
    let text = stdout(&ephemeral);
    assert!(
        text.contains(&format!(
            "signature valid: trusted \"a\" ({})",
            key_a.fingerprint()
        )),
        "{text}"
    );
    assert!(!text.contains("warning"), "{text}");
    assert!(
        !config.join("trusted-keys.toml").exists(),
        "ephemeral trust is not persisted"
    );

    // A package signed by key B is untrusted under key A's ephemeral trust.
    let other = run(&[
        "plugin",
        "verify",
        package_b.to_str().unwrap(),
        "--trusted-key",
        public_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(!other.status.success(), "{}", report(&other));
    assert!(
        stdout(&other).contains("signature valid: untrusted"),
        "{}",
        stdout(&other)
    );

    // Persist trust for key A under a name.
    let trusted = run(&[
        "plugin",
        "trust",
        public_a.to_str().unwrap(),
        "--name",
        "BoBO",
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(trusted.status.success(), "{}", report(&trusted));
    let text = stdout(&trusted);
    assert!(
        text.contains(&format!("trusted   BoBO ({})", key_a.fingerprint())),
        "{text}"
    );
    assert!(text.contains(&key_a.to_hex()), "{text}");
    assert!(text.contains("store     "), "{text}");
    let store_file = config.join("trusted-keys.toml");
    assert!(store_file.is_file());
    let store_text = std::fs::read_to_string(&store_file).unwrap();
    assert!(store_text.contains("[[key]]"), "{store_text}");
    assert!(store_text.contains("name = \"BoBO\""), "{store_text}");
    assert!(store_text.contains(key_a.fingerprint()), "{store_text}");
    let store = TrustStore::load(&store_file).unwrap();
    assert!(store.is_trusted(&key_a));
    assert!(!store.is_trusted(&key_b));

    let verified = run(&[
        "plugin",
        "verify",
        package_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(verified.status.success(), "{}", report(&verified));
    let text = stdout(&verified);
    assert!(
        text.contains(&format!(
            "signature valid: trusted \"BoBO\" ({})",
            key_a.fingerprint()
        )),
        "{text}"
    );
    assert!(!text.contains("warning"), "{text}");

    // Installing with the persisted trust and --require-signature succeeds,
    // into the default plugins folder of --config-dir, without warnings.
    let installed = run(&[
        "plugin",
        "install",
        package_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(installed.status.success(), "{}", report(&installed));
    let text = stdout(&installed);
    assert!(text.contains("signature valid: trusted \"BoBO\""), "{text}");
    assert!(!text.contains("warning"), "{text}");
    assert!(text.contains("installed demo 1.2.3"), "{text}");
    assert_eq!(
        std::fs::read(
            config
                .join("plugins")
                .join("wasm")
                .join("demo")
                .join("dist")
                .join("demo.wasm")
        )
        .unwrap(),
        b"component bytes"
    );

    // The package signed by key B is still untrusted under the store.
    let untrusted_b = run(&[
        "plugin",
        "verify",
        package_b.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(untrusted_b.status.success(), "{}", report(&untrusted_b));
    let text = stdout(&untrusted_b);
    assert!(
        text.contains(&format!(
            "signature valid: untrusted ({})",
            key_b.fingerprint()
        )),
        "{text}"
    );
    let rejected_b = run(&[
        "plugin",
        "install",
        package_b.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(!rejected_b.status.success(), "{}", report(&rejected_b));
    assert!(
        stdout(&rejected_b).contains("is not trusted (--require-signature)"),
        "{}",
        stdout(&rejected_b)
    );

    // An install can trust an extra key for itself with --trusted-key.
    let ephemeral_install = run(&[
        "plugin",
        "install",
        package_b.to_str().unwrap(),
        "--trusted-key",
        public_b.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
        "--require-signature",
    ]);
    assert!(
        ephemeral_install.status.success(),
        "{}",
        report(&ephemeral_install)
    );
    let text = stdout(&ephemeral_install);
    assert!(
        text.contains(&format!(
            "signature valid: trusted \"b\" ({})",
            key_b.fingerprint()
        )),
        "{text}"
    );
    // The store itself was not changed by --trusted-key.
    assert_eq!(TrustStore::load(&store_file).unwrap().len(), 1);

    // `keys` lists what is trusted.
    let listed = run(&["plugin", "keys", "--config-dir", config.to_str().unwrap()]);
    assert!(listed.status.success(), "{}", report(&listed));
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains(&format!("key       {}  BoBO", key_a.fingerprint())),
        "{text}"
    );
    assert!(!text.contains(key_b.fingerprint()), "{text}");

    // Add key B as well, then untrust by unique fingerprint prefix.
    let trusted_b = run(&[
        "plugin",
        "trust",
        public_b.to_str().unwrap(),
        "--name",
        "Second",
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(trusted_b.status.success(), "{}", report(&trusted_b));
    let listed = run(&["plugin", "keys", "--config-dir", config.to_str().unwrap()]);
    assert!(
        stdout(&listed).contains("count     2"),
        "{}",
        stdout(&listed)
    );
    let prefix = &key_b.fingerprint()[..8];
    let untrusted = run(&[
        "plugin",
        "untrust",
        prefix,
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(untrusted.status.success(), "{}", report(&untrusted));
    let text = stdout(&untrusted);
    assert!(
        text.contains(&format!("untrusted Second ({})", key_b.fingerprint())),
        "{text}"
    );
    let store = TrustStore::load(&store_file).unwrap();
    assert_eq!(store.len(), 1);
    assert!(store.is_trusted(&key_a));
    assert!(!store.is_trusted(&key_b));

    // Unknown selectors are refused and leave the store alone.
    let missing = run(&[
        "plugin",
        "untrust",
        "deadbeefdeadbeef",
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(!missing.status.success(), "{}", report(&missing));
    assert!(
        stdout(&missing).contains("no trusted key matches"),
        "{}",
        stdout(&missing)
    );
    assert_eq!(TrustStore::load(&store_file).unwrap().len(), 1);

    // Untrust by name, then the store is empty and `keys` says so.
    let untrusted = run(&[
        "plugin",
        "untrust",
        "BoBO",
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(untrusted.status.success(), "{}", report(&untrusted));
    let listed = run(&["plugin", "keys", "--config-dir", config.to_str().unwrap()]);
    let text = stdout(&listed);
    assert!(text.contains("count     0"), "{text}");
    assert!(text.contains("keys      (none)"), "{text}");
    assert!(!text.contains(key_a.fingerprint()), "{text}");

    // Trusting garbage is refused, and a broken store is an error rather
    // than "no keys".
    let garbage = dir.join("garbage.pub");
    std::fs::write(&garbage, b"not a public key\n").unwrap();
    let refused = run(&[
        "plugin",
        "trust",
        garbage.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(!refused.status.success(), "{}", report(&refused));
    assert!(stdout(&refused).contains("refused"), "{}", stdout(&refused));
    std::fs::write(&store_file, "this is not toml = = =").unwrap();
    let broken = run(&["plugin", "keys", "--config-dir", config.to_str().unwrap()]);
    assert!(!broken.status.success(), "{}", report(&broken));
    assert!(
        stdout(&broken).contains("cannot parse trusted keys"),
        "{}",
        stdout(&broken)
    );
    let broken_install = run(&[
        "plugin",
        "install",
        package_a.to_str().unwrap(),
        "--config-dir",
        config.to_str().unwrap(),
    ]);
    assert!(
        !broken_install.status.success(),
        "{}",
        report(&broken_install)
    );
    assert!(
        stdout(&broken_install).contains("cannot parse trusted keys"),
        "{}",
        stdout(&broken_install)
    );
}

fn entry_bytes(entries: &[(String, Vec<u8>)], name: &str) -> Vec<u8> {
    entries
        .iter()
        .find(|(candidate, _)| candidate == name)
        .unwrap_or_else(|| panic!("{name} is in the package"))
        .1
        .clone()
}

#[test]
fn tampered_packages_are_refused_and_never_touch_the_installed_plugin() {
    let dir = scratch("tamper");
    let plugin = dir.join("plugin");
    fake_plugin(&plugin, "demo", VERSION, b"component bytes v1");
    let private = dir.join("keys").join("publisher.key");
    let public = dir.join("keys").join("publisher.pub");
    assert!(keygen(&private).status.success());
    let out = dir.join("out");
    let packed = pack(&plugin, &out, Some(&private));
    assert!(packed.status.success(), "{}", report(&packed));
    let package = out.join(format!("demo-{VERSION}.lfp"));

    let config = dir.join("config");
    let config_arg = config.to_str().unwrap().to_owned();
    let public_arg = public.to_str().unwrap().to_owned();
    let installed = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--trusted-key",
        &public_arg,
        "--config-dir",
        &config_arg,
        "--require-signature",
    ]);
    assert!(installed.status.success(), "{}", report(&installed));
    let final_dir = config.join("plugins").join("wasm").join("demo");
    let wasm_path = final_dir.join("dist").join("demo.wasm");
    let plugins_path = config.join("plugins.toml");
    let wasm_before = std::fs::read(&wasm_path).unwrap();
    let plugins_before = std::fs::read_to_string(&plugins_path).unwrap();

    // Every tamper case gets its own file; the untouched package stays valid.
    let cases: Vec<(&str, PathBuf, &str)> = vec![
        (
            "payload byte flipped in component.wasm",
            {
                let path = dir.join("tamper-payload.lfp");
                tamper(&package, &path, |entries| {
                    let bytes = entry_mut(entries, "component.wasm");
                    bytes[0] ^= 0x01;
                });
                path
            },
            "checksum mismatch for component.wasm",
        ),
        (
            "checksum hash changed",
            {
                let path = dir.join("tamper-checksums.lfp");
                tamper(&package, &path, |entries| {
                    let bytes = entry_mut(entries, CHECKSUMS_PATH);
                    bytes[0] = if bytes[0] == b'0' { b'1' } else { b'0' };
                });
                path
            },
            "signature is invalid",
        ),
        (
            "signature byte flipped",
            {
                let path = dir.join("tamper-signature.lfp");
                tamper(&package, &path, |entries| {
                    let bytes = entry_mut(entries, SIGNATURE_PATH);
                    bytes[0] ^= 0x80;
                });
                path
            },
            "signature is invalid",
        ),
        (
            "extra payload entry",
            {
                let path = dir.join("tamper-extra.lfp");
                tamper(&package, &path, |entries| {
                    entries.push(("evil.txt".into(), b"extra".to_vec()));
                });
                path
            },
            "not listed",
        ),
        (
            "listed payload entry removed",
            {
                let path = dir.join("tamper-removed.lfp");
                tamper(&package, &path, |entries| {
                    entries.retain(|(name, _)| name != "README.md");
                });
                path
            },
            "which is not in the package",
        ),
    ];
    for (what, path, expected) in &cases {
        let verified = run(&[
            "plugin",
            "verify",
            path.to_str().unwrap(),
            "--trusted-key",
            &public_arg,
            "--config-dir",
            &config_arg,
            "--require-signature",
        ]);
        assert!(
            !verified.status.success(),
            "{what}: verification must fail\n{}",
            report(&verified)
        );
        let text = stdout(&verified);
        assert!(text.contains("refused"), "{what}: {text}");
        assert!(
            text.contains(expected),
            "{what}: expected {expected:?} in:\n{text}"
        );

        let refused = run(&[
            "plugin",
            "install",
            path.to_str().unwrap(),
            "--trusted-key",
            &public_arg,
            "--config-dir",
            &config_arg,
        ]);
        assert!(
            !refused.status.success(),
            "{what}: install must fail\n{}",
            report(&refused)
        );
        let text = stdout(&refused);
        assert!(text.contains("refused"), "{what}: {text}");
        assert!(
            text.contains(expected),
            "{what}: expected {expected:?} in:\n{text}"
        );
        assert_eq!(
            std::fs::read(&wasm_path).unwrap(),
            wasm_before,
            "{what}: installed component changed"
        );
        assert_eq!(
            std::fs::read_to_string(&plugins_path).unwrap(),
            plugins_before,
            "{what}: plugins.toml changed"
        );
        let dotted: Vec<String> = std::fs::read_dir(config.join("plugins").join("wasm"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(dotted.is_empty(), "{what}: staging left behind: {dotted:?}");
        assert!(
            !dir.join("evil.txt").exists(),
            "{what}: wrote outside the package"
        );
    }

    // A valid package still installs and replaces the existing plugin.
    fake_plugin(&plugin, "demo", VERSION, b"component bytes v2");
    let out2 = dir.join("out2");
    let packed2 = pack(&plugin, &out2, Some(&private));
    assert!(packed2.status.success(), "{}", report(&packed2));
    let updated = run(&[
        "plugin",
        "install",
        out2.join(format!("demo-{VERSION}.lfp")).to_str().unwrap(),
        "--trusted-key",
        &public_arg,
        "--config-dir",
        &config_arg,
        "--require-signature",
    ]);
    assert!(updated.status.success(), "{}", report(&updated));
    assert_eq!(std::fs::read(&wasm_path).unwrap(), b"component bytes v2");
}
