//! End-to-end checks of installed-plugin metadata and the `noh plugin list`,
//! `uninstall`, `update` and `rollback` commands through the real `noh`
//! binary: installation records `installed.toml`; `list` shows managed and
//! unmanaged entries; `update` verifies and stages a newer package, keeps one
//! `<id>.prev` rollback backup and records `previous`; `rollback` restores it
//! (including the recorded signature metadata); `uninstall` removes only
//! managed plugins, preserves data/cache unless `--purge`, and refuses
//! dev/unmanaged entries and mismatched paths; corrupt metadata is refused.
//!
//! Every test works in a scratch directory under `target/verify/` and passes
//! `--config-dir` (or explicit install paths), so the real LumaFiles profile
//! is never read or written.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nohrs_plugin_package::{
    InstalledRegistry, InstalledSignature, PublicKey, TrustStore, installed_registry_path,
    public_key_path, sha256_file, trusted_keys_path,
};
use nohrs_plugins::config::{PluginsFile, WasmPlugin};

fn noh() -> Command {
    Command::new(env!("CARGO_BIN_EXE_noh"))
}

fn plugin(args: &[&str]) -> Output {
    let mut command = noh();
    command.arg("plugin").args(args);
    command.output().expect("noh could not be started")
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

fn ok(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed:\n{}",
        report(output)
    );
}

fn p(path: &Path) -> &str {
    path.to_str().expect("scratch paths are UTF-8")
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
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
        .join(format!("p5-dist-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn install_root(config: &Path) -> PathBuf {
    config.join("plugins").join("wasm")
}

fn manifest(id: &str, version: &str) -> String {
    format!(
        "[plugin]\nid = \"{id}\"\nname = \"Demo Plugin\"\nversion = \"{version}\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
    )
}

/// A fake plugin source directory. `--no-build` packs `dist/<id>.wasm` as-is.
fn fake_plugin(dir: &Path, id: &str, version: &str, component: &[u8]) {
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("plugin.toml"), manifest(id, version)).unwrap();
    std::fs::write(dir.join("dist").join(format!("{id}.wasm")), component).unwrap();
    std::fs::write(dir.join("README.md"), format!("# Demo {version}\n")).unwrap();
}

/// Packs `dir` with `noh plugin pack --no-build` and returns the `.lfp` path.
fn pack(dir: &Path, out_dir: &Path, sign: Option<&Path>) -> PathBuf {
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
    let output = command.output().expect("noh could not be started");
    assert!(output.status.success(), "pack failed:\n{}", report(&output));
    let manifest = nohrs_plugin_package::parse_manifest(
        &std::fs::read_to_string(dir.join("plugin.toml")).unwrap(),
    )
    .unwrap();
    let package = out_dir.join(format!("{}-{}.lfp", manifest.id, manifest.version));
    assert!(package.is_file(), "{} was not packed", package.display());
    package
}

fn keygen(scratch: &Path, name: &str) -> (PathBuf, PathBuf) {
    let private = scratch.join("keys").join(format!("{name}.key"));
    let output = noh()
        .args(["plugin", "keygen", "--out"])
        .arg(&private)
        .output()
        .expect("noh could not be started");
    ok(&output, "keygen");
    let public = public_key_path(&private);
    assert!(public.is_file(), "{} is missing", public.display());
    (private, public)
}

fn trust_key(config: &Path, public: &Path, name: &str) {
    let output = plugin(&[
        "trust",
        p(public),
        "--name",
        name,
        "--config-dir",
        p(config),
    ]);
    ok(&output, "trust");
}

fn install(config: &Path, package: &Path) -> Output {
    plugin(&["install", p(package), "--config-dir", p(config)])
}

fn list(config: &Path) -> Output {
    plugin(&["list", "--config-dir", p(config)])
}

fn update(config: &Path, id: &str, from: Option<&Path>, extra: &[&str]) -> Output {
    let mut args = vec!["update", id, "--config-dir", p(config)];
    if let Some(from) = from {
        args.push("--from");
        args.push(p(from));
    }
    args.extend_from_slice(extra);
    plugin(&args)
}

fn uninstall(config: &Path, id: &str, extra: &[&str]) -> Output {
    let mut args = vec!["uninstall", id, "--config-dir", p(config)];
    args.extend_from_slice(extra);
    plugin(&args)
}

fn rollback(config: &Path, id: &str) -> Output {
    plugin(&["rollback", id, "--config-dir", p(config)])
}

fn root_entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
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

/// Installs v1 unsigned, checks metadata and `list`, updates to v2 (one
/// backup) and then reinstalls v1 as a fresh install: the rollback point and
/// `.prev` backup are cleared.
#[test]
fn install_records_metadata_and_list_shows_managed_plugins() {
    let dir = scratch("install-list");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, None);
    let v2 = pack(&src2, &packages, None);

    let installed = install(&config, &v1);
    ok(&installed, "install");
    let text = stdout(&installed);
    assert!(
        text.contains(&format!(
            "installed linecount 0.1.0 -> {}",
            root.join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "registered linecount in {}",
            config.join("plugins.toml").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "recorded  linecount in {}",
            installed_registry_path(&root).display()
        )),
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

    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").expect("metadata was recorded");
    assert_eq!(record.version, "0.1.0");
    assert_eq!(record.source, absolute(&v1).to_string_lossy());
    assert_eq!(record.sha256, sha256_file(&v1).unwrap());
    assert_eq!(record.signature, InstalledSignature::ChecksumsOnly);
    assert_eq!(record.fingerprint, None);
    assert_eq!(record.signer, None);
    assert_eq!(
        record.install_dir.as_deref(),
        Some(root.join("linecount").as_path())
    );
    assert!(record.previous.is_none());
    assert!(record.installed_at >= 1_700_000_000);
    let metadata_text = std::fs::read_to_string(installed_registry_path(&root)).unwrap();
    assert!(metadata_text.contains("version = 1"), "{metadata_text}");
    assert!(
        metadata_text.contains("signature = \"checksums-only\""),
        "{metadata_text}"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );

    // `list`: the plugins.toml order, version from metadata, install folder
    // path, source, full package SHA-256 and signature state.
    let listed = list(&config);
    ok(&listed, "list");
    let text = stdout(&listed);
    assert!(
        text.contains(&format!("root      {}", root.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "registry  {}",
            installed_registry_path(&root).display()
        )),
        "{text}"
    );
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("plugin    linecount 0.1.0  enabled  managed"),
        "{text}"
    );
    assert!(
        text.contains(&format!("path      {}", root.join("linecount").display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("source    {}", absolute(&v1).display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("sha256    {}", sha256_file(&v1).unwrap())),
        "{text}"
    );
    assert!(
        text.contains("signature checksums-only (publisher not verified)"),
        "{text}"
    );

    // Update to v2 unsigned, then reinstall v1: a fresh install clears the
    // rollback point and removes the stale `.prev` backup.
    let updated = update(&config, "linecount", Some(&v2), &[]);
    ok(&updated, "update to v2");
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(
        record
            .previous
            .as_ref()
            .map(|previous| previous.version.as_str()),
        Some("0.1.0")
    );
    let previous = root.join("linecount.prev");
    assert_eq!(
        std::fs::read(previous.join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );

    let reinstalled = install(&config, &v1);
    ok(&reinstalled, "reinstall v1");
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.1.0");
    assert!(record.previous.is_none());
    assert_eq!(record.sha256, sha256_file(&v1).unwrap());
    assert!(!previous.exists(), "reinstall drops the rollback backup");
    assert_eq!(root_entries(&root), ["installed.toml", "linecount"]);
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );
}

/// Signed packages record the trust status, fingerprint and publisher name;
/// a signed update keeps the replaced version's full metadata in `previous`,
/// and rollback restores it (including the trusted signature state).
#[test]
fn signed_install_update_and_rollback_keep_signature_metadata() {
    let dir = scratch("signed-lifecycle");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let (key, public) = keygen(&dir, "linecount-publisher");
    let public_key = PublicKey::from_file(&public).unwrap();
    trust_key(&config, &public, "BoBO");

    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, Some(&key));
    let v2 = pack(&src2, &packages, Some(&key));
    let trusted_line = format!(
        "signature trusted \"BoBO\" ({})",
        public_key.short_fingerprint()
    );

    let installed = install(&config, &v1);
    ok(&installed, "install signed v1");
    let text = stdout(&installed);
    assert!(text.contains("signature valid: trusted \"BoBO\""), "{text}");
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(
        record.fingerprint.as_deref(),
        Some(public_key.fingerprint())
    );
    assert_eq!(record.signer.as_deref(), Some("BoBO"));
    assert_eq!(record.sha256, sha256_file(&v1).unwrap());

    let listed = list(&config);
    ok(&listed, "list signed");
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("plugin    linecount 0.1.0  enabled  managed"),
        "{text}"
    );
    assert!(text.contains(&trusted_line), "{text}");

    let updated = update(&config, "linecount", Some(&v2), &[]);
    ok(&updated, "update signed v2");
    let text = stdout(&updated);
    assert!(
        text.contains("updated   linecount 0.1.0 -> 0.2.0"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "backup    {} (rollback with `noh plugin rollback linecount`)",
            root.join("linecount.prev").display()
        )),
        "{text}"
    );
    assert!(text.contains("signature valid: trusted \"BoBO\""), "{text}");
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v2"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(record.sha256, sha256_file(&v2).unwrap());
    assert_eq!(record.source, absolute(&v2).to_string_lossy());
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(
        record.fingerprint.as_deref(),
        Some(public_key.fingerprint())
    );
    assert_eq!(record.signer.as_deref(), Some("BoBO"));
    let previous = record.previous.as_ref().expect("previous recorded");
    assert_eq!(previous.version, "0.1.0");
    assert_eq!(previous.sha256, sha256_file(&v1).unwrap());
    assert_eq!(previous.source, absolute(&v1).to_string_lossy());
    assert_eq!(previous.backup_dir, "linecount.prev");
    assert_eq!(previous.signature, Some(InstalledSignature::Trusted));
    assert_eq!(
        previous.fingerprint.as_deref(),
        Some(public_key.fingerprint())
    );
    assert_eq!(previous.signer.as_deref(), Some("BoBO"));
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );
    assert_eq!(
        std::fs::read(
            root.join("linecount.prev")
                .join("dist")
                .join("linecount.wasm")
        )
        .unwrap(),
        b"component v1"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("linecount.prev").join("plugin.toml")).unwrap(),
        manifest("linecount", "0.1.0")
    );
    let listed = list(&config);
    ok(&listed, "list after update");
    let text = stdout(&listed);
    assert!(
        text.contains("plugin    linecount 0.2.0  enabled  managed"),
        "{text}"
    );
    assert!(
        text.contains("previous  0.1.0 (backup linecount.prev)"),
        "{text}"
    );
    assert!(text.contains(&trusted_line), "{text}");

    let rolled = rollback(&config, "linecount");
    ok(&rolled, "rollback");
    let text = stdout(&rolled);
    assert!(
        text.contains("rolled back linecount 0.2.0 -> 0.1.0"),
        "{text}"
    );
    assert!(text.contains(&trusted_line), "{text}");
    assert!(text.contains("backup    none"), "{text}");
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.1.0");
    assert_eq!(record.sha256, sha256_file(&v1).unwrap());
    assert_eq!(record.source, absolute(&v1).to_string_lossy());
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(
        record.fingerprint.as_deref(),
        Some(public_key.fingerprint())
    );
    assert_eq!(record.signer.as_deref(), Some("BoBO"));
    assert!(record.previous.is_none());
    assert_eq!(root_entries(&root), ["installed.toml", "linecount"]);
    let listed = list(&config);
    ok(&listed, "list after rollback");
    let text = stdout(&listed);
    assert!(
        text.contains("plugin    linecount 0.1.0  enabled  managed"),
        "{text}"
    );
    assert!(!text.contains("previous  "), "{text}");
    assert!(text.contains(&trusted_line), "{text}");

    // A second rollback has nothing to restore.
    let again = rollback(&config, "linecount");
    assert!(!again.status.success(), "{}", report(&again));
    assert!(
        stdout(&again).contains("refused   linecount has no previous version to roll back to"),
        "{}",
        stdout(&again)
    );

    // Rolling forward again with the same package works and keeps v1 as the
    // backup once more.
    let forward = update(&config, "linecount", Some(&v2), &[]);
    ok(&forward, "roll forward");
    assert!(
        stdout(&forward).contains("updated   linecount 0.1.0 -> 0.2.0"),
        "{}",
        stdout(&forward)
    );
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );
}

/// `update` refuses equal versions (exit 0 "up to date"), older versions,
/// wrong-id packages, tampered packages, unparseable versions and unsigned
/// packages under `--require-signature`, leaving the installed version, its
/// metadata and any existing rollback backup untouched.
#[test]
fn update_refuses_equal_older_wrong_id_tampered_and_unparseable_packages_without_changes() {
    let dir = scratch("update-refusals");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, None);
    let v2 = pack(&src2, &packages, None);
    ok(&install(&config, &v1), "install v1");

    let assert_v1_intact = |label: &str| {
        assert_eq!(
            std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
            b"component v1",
            "{label}: installed component"
        );
        let registry = InstalledRegistry::load(&root).unwrap();
        let record = registry.get("linecount").unwrap();
        assert_eq!(record.version, "0.1.0", "{label}: version");
        assert_eq!(record.sha256, sha256_file(&v1).unwrap(), "{label}: sha");
        assert_eq!(
            record.source,
            absolute(&v1).to_string_lossy(),
            "{label}: source"
        );
        assert!(record.previous.is_none(), "{label}: previous");
        assert!(
            !root.join("linecount.prev").exists(),
            "{label}: no backup is created"
        );
        assert_eq!(
            root_entries(&root),
            ["installed.toml", "linecount"],
            "{label}: no staging leftovers"
        );
    };

    // Equal version: verification succeeds, nothing changes, exit 0.
    let equal = update(&config, "linecount", Some(&v1), &[]);
    ok(&equal, "equal-version update");
    assert!(
        stdout(&equal).contains("up to date linecount 0.1.0 (nothing changed)"),
        "{}",
        stdout(&equal)
    );
    assert_v1_intact("equal");

    // Unsigned package under --require-signature is refused before any write.
    let strict = update(&config, "linecount", Some(&v2), &["--require-signature"]);
    assert!(!strict.status.success(), "{}", report(&strict));
    let text = stdout(&strict);
    assert!(
        text.contains("refused   the package is not signed (--require-signature)"),
        "{text}"
    );
    assert_v1_intact("require-signature");

    // Wrong id: same shape, different plugin id.
    let src_other = dir.join("other-9.0.0");
    fake_plugin(&src_other, "other", "9.0.0", b"other component");
    let other = pack(&src_other, &packages, None);
    let wrong_id = update(&config, "linecount", Some(&other), &[]);
    assert!(!wrong_id.status.success(), "{}", report(&wrong_id));
    let text = stdout(&wrong_id);
    assert!(
        text.contains(
            "refused   the package is for plugin \"other\", not the installed plugin \"linecount\""
        ),
        "{text}"
    );
    assert_v1_intact("wrong id");

    // Version not made of dot-separated numbers cannot be ordered: refused.
    let src_beta = dir.join("linecount-0.2.0-beta");
    fake_plugin(&src_beta, "linecount", "0.2.0-beta", b"beta component");
    let beta = pack(&src_beta, &packages, None);
    let unparseable = update(&config, "linecount", Some(&beta), &[]);
    assert!(!unparseable.status.success(), "{}", report(&unparseable));
    let text = stdout(&unparseable);
    assert!(
        text.contains("refused   cannot tell whether 0.2.0-beta is newer than linecount 0.1.0"),
        "{text}"
    );
    assert!(text.contains("not dot-separated numbers"), "{text}");
    assert_v1_intact("unparseable");

    // Tampered package: the component byte differs from its checksum.
    let src3 = dir.join("linecount-0.3.0");
    fake_plugin(&src3, "linecount", "0.3.0", b"component v3");
    let v3 = pack(&src3, &packages, None);
    let mut entries = read_zip(&v3);
    let component = entries
        .iter_mut()
        .find(|(name, _)| name == "component.wasm")
        .expect("component entry");
    component.1 = b"component V3".to_vec();
    write_zip(&v3, &entries);
    let tampered = update(&config, "linecount", Some(&v3), &[]);
    assert!(!tampered.status.success(), "{}", report(&tampered));
    let text = stdout(&tampered);
    assert!(text.contains("refused   "), "{text}");
    assert!(
        text.contains("checksum mismatch for component.wasm"),
        "{text}"
    );
    assert_v1_intact("tampered");

    // Unknown id: refused before reading any package.
    let unknown = update(&config, "ghost", None, &[]);
    assert!(!unknown.status.success(), "{}", report(&unknown));
    assert!(
        stdout(&unknown).contains("refused   ghost is not a managed plugin"),
        "{}",
        stdout(&unknown)
    );

    // Now update to v2 and try to go "back" with update: older is refused and
    // the v2 install plus its v1 backup stay exactly as they were.
    ok(&update(&config, "linecount", Some(&v2), &[]), "update v2");
    let older = update(&config, "linecount", Some(&v1), &[]);
    assert!(!older.status.success(), "{}", report(&older));
    let text = stdout(&older);
    assert!(
        text.contains("refused   linecount 0.1.0 is not newer than the installed linecount 0.2.0"),
        "{text}"
    );
    assert!(
        text.contains("use `noh plugin rollback linecount`"),
        "{text}"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v2"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(record.sha256, sha256_file(&v2).unwrap());
    assert_eq!(record.previous.as_ref().unwrap().version, "0.1.0");
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );
    assert_eq!(
        std::fs::read(
            root.join("linecount.prev")
                .join("dist")
                .join("linecount.wasm")
        )
        .unwrap(),
        b"component v1"
    );
}

/// Without `--from`, `update` uses the recorded local source (overwriting a
/// download path with a newer build works); a recorded `settings:` source is
/// accepted once the prefix is stripped and the new metadata records the
/// plain path; non-https URLs and missing local sources are refused with
/// clear messages and no changes. (https:// update sources, before/without
/// `--from` and with `--check`, are covered by `plugin_remote.rs`.)
#[test]
fn update_without_from_uses_the_recorded_local_source_and_refuses_non_https_urls() {
    let dir = scratch("update-source");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let src3 = dir.join("linecount-0.3.0");
    fake_plugin(&src3, "linecount", "0.3.0", b"component v3");
    let built1 = pack(&src1, &packages, None);
    let built2 = pack(&src2, &packages, None);
    let v3 = pack(&src3, &packages, None);

    // Install from a stable download path, then overwrite that path with v2.
    let download = packages.join("linecount.lfp");
    std::fs::copy(&built1, &download).unwrap();
    ok(&install(&config, &download), "install from download path");
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.source, absolute(&download).to_string_lossy());
    assert_eq!(record.sha256, sha256_file(&built1).unwrap());

    std::fs::copy(&built2, &download).unwrap();
    let updated = update(&config, "linecount", None, &[]);
    ok(&updated, "update from recorded local source");
    let text = stdout(&updated);
    assert!(
        text.contains("updated   linecount 0.1.0 -> 0.2.0"),
        "{text}"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v2"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(record.source, absolute(&download).to_string_lossy());
    assert_eq!(record.sha256, sha256_file(&built2).unwrap());

    let save_source = |source: String| {
        let mut registry = InstalledRegistry::load(&root).unwrap();
        let mut record = registry.get("linecount").unwrap().clone();
        record.source = source;
        registry.upsert(record);
        registry.save(&root).unwrap();
    };
    let assert_v2_intact = |label: &str| {
        assert_eq!(
            std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
            b"component v2",
            "{label}"
        );
        let registry = InstalledRegistry::load(&root).unwrap();
        let record = registry.get("linecount").unwrap();
        assert_eq!(record.version, "0.2.0", "{label}");
        assert_eq!(
            record.previous.as_ref().unwrap().version,
            "0.1.0",
            "{label}"
        );
    };

    // A recorded non-https URL is refused before curl runs: clear refusal,
    // nothing changed. (https:// URLs are fetched; see plugin_remote.rs.)
    save_source("http://example.com/linecount-0.4.0.lfp".to_owned());
    let url = update(&config, "linecount", None, &[]);
    assert!(!url.status.success(), "{}", report(&url));
    let text = stdout(&url);
    assert!(
        text.contains("refused   only https:// URLs are supported for remote downloads"),
        "{text}"
    );
    assert!(
        text.contains("http://example.com/linecount-0.4.0.lfp"),
        "{text}"
    );
    assert_v2_intact("url source");
    // `--from` with a non-https URL is refused the same way rather than
    // opened as a path.
    let from_url = update(
        &config,
        "linecount",
        Some(Path::new("http://example.com/linecount-0.4.0.lfp")),
        &[],
    );
    assert!(!from_url.status.success(), "{}", report(&from_url));
    assert!(
        stdout(&from_url)
            .contains("refused   only https:// URLs are supported for remote downloads"),
        "{}",
        stdout(&from_url)
    );
    assert_v2_intact("--from URL");

    // A recorded local source that no longer exists is refused clearly.
    save_source(format!(
        "settings:{}",
        dir.join("gone").join("linecount.lfp").display()
    ));
    let missing = update(&config, "linecount", None, &[]);
    assert!(!missing.status.success(), "{}", report(&missing));
    let text = stdout(&missing);
    assert!(
        text.contains("refused   cannot update from the recorded source"),
        "{text}"
    );
    assert!(
        text.contains("is not a local .lfp file that exists"),
        "{text}"
    );
    assert_v2_intact("missing source");

    // A `settings:<path>` source (as recorded by the Settings install) is
    // resolved to the local file, and the updated metadata records the plain
    // package path.
    save_source(format!("settings:{}", absolute(&v3).display()));
    let settings_update = update(&config, "linecount", None, &[]);
    ok(&settings_update, "update from settings: source");
    let text = stdout(&settings_update);
    assert!(
        text.contains("updated   linecount 0.2.0 -> 0.3.0"),
        "{text}"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.3.0");
    assert_eq!(record.source, absolute(&v3).to_string_lossy());
    assert_eq!(record.sha256, sha256_file(&v3).unwrap());
    // `previous` keeps the metadata exactly as it was before this update:
    // the source the test wrote above (the `settings:` form), not the plain
    // source recorded earlier.
    assert_eq!(
        record.previous.as_ref().unwrap().source,
        format!("settings:{}", absolute(&v3).display())
    );
}

/// `update` keeps exactly one rollback backup: updating v1 -> v2 -> v3 leaves
/// v2 in `<id>.prev` (the v1 backup is dropped), and rollback restores v2, not
/// v1. No staging folders are left behind.
#[test]
fn only_one_rollback_backup_is_kept_across_updates() {
    let dir = scratch("single-backup");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let src3 = dir.join("linecount-0.3.0");
    fake_plugin(&src3, "linecount", "0.3.0", b"component v3");
    let v1 = pack(&src1, &packages, None);
    let v2 = pack(&src2, &packages, None);
    let v3 = pack(&src3, &packages, None);

    ok(&install(&config, &v1), "install v1");
    ok(&update(&config, "linecount", Some(&v2), &[]), "update v2");
    let second = update(&config, "linecount", Some(&v3), &[]);
    ok(&second, "update v3");
    let text = stdout(&second);
    assert!(
        text.contains("updated   linecount 0.2.0 -> 0.3.0"),
        "{text}"
    );
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"],
        "no superseded backup or staging directory remains"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v3"
    );
    assert_eq!(
        std::fs::read(
            root.join("linecount.prev")
                .join("dist")
                .join("linecount.wasm")
        )
        .unwrap(),
        b"component v2",
        "the backup is the immediately replaced v2, not v1"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("linecount.prev").join("plugin.toml")).unwrap(),
        manifest("linecount", "0.2.0")
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.3.0");
    let previous = record.previous.as_ref().unwrap();
    assert_eq!(previous.version, "0.2.0");
    assert_eq!(previous.sha256, sha256_file(&v2).unwrap());
    assert_eq!(previous.source, absolute(&v2).to_string_lossy());

    let rolled = rollback(&config, "linecount");
    ok(&rolled, "rollback to v2");
    assert!(
        stdout(&rolled).contains("rolled back linecount 0.3.0 -> 0.2.0"),
        "{}",
        stdout(&rolled)
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v2"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(record.sha256, sha256_file(&v2).unwrap());
    assert_eq!(record.source, absolute(&v2).to_string_lossy());
    assert!(record.previous.is_none());
    assert_eq!(root_entries(&root), ["installed.toml", "linecount"]);
}

/// `uninstall` removes a managed plugin's folder, `[[wasm]]` entry and
/// metadata while keeping `data/<id>` (including host KV files) and
/// `cache/<id>`; `--purge` removes both. Other wasm entries are preserved. A
/// plugin whose entry is already gone is still listed and can be uninstalled.
#[test]
fn uninstall_removes_the_managed_plugin_and_keeps_or_purges_data() {
    let dir = scratch("uninstall");
    let config = dir.join("config");
    let root = install_root(&config);
    let plugins_path = config.join("plugins.toml");
    let packages = dir.join("packages");
    let src = dir.join("linecount-0.1.0");
    fake_plugin(&src, "linecount", "0.1.0", b"component v1");
    let package = pack(&src, &packages, None);
    ok(&install(&config, &package), "install");

    // Another wasm entry (a dev plugin) that uninstall must leave alone.
    let dev = dir.join("devplug");
    fake_plugin(&dev, "devplug", "9.9.9", b"dev component");
    let mut plugins = nohrs_plugins::config::load(&plugins_path).unwrap();
    plugins.wasm.push(WasmPlugin {
        id: "devplug".into(),
        path: absolute(&dev),
        enabled: false,
    });
    nohrs_plugins::config::save(&plugins_path, &plugins).unwrap();

    // Fake host data: KV state under data/<id>/kv and a cache blob.
    let kv = root
        .join("data")
        .join("linecount")
        .join("kv")
        .join("state.db");
    std::fs::create_dir_all(kv.parent().unwrap()).unwrap();
    std::fs::write(&kv, b"kv state").unwrap();
    let blob = root.join("cache").join("linecount").join("blob.bin");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"cached").unwrap();

    let removed = uninstall(&config, "linecount", &[]);
    ok(&removed, "uninstall");
    let text = stdout(&removed);
    assert!(
        text.contains(&format!(
            "removed   {} (linecount 0.1.0)",
            root.join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "unregistered linecount from {}",
            plugins_path.display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "kept data {}",
            root.join("data").join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "kept cache {}",
            root.join("cache").join("linecount").display()
        )),
        "{text}"
    );
    assert!(!root.join("linecount").exists());
    let registry = InstalledRegistry::load(&root).unwrap();
    assert!(registry.get("linecount").is_none());
    assert!(registry.is_empty());
    let remaining = nohrs_plugins::config::load(&plugins_path).unwrap();
    assert!(
        remaining.wasm.iter().all(|entry| entry.id != "linecount"),
        "{:?}",
        remaining.wasm
    );
    assert_eq!(
        remaining
            .wasm
            .iter()
            .map(|entry| (entry.id.as_str(), entry.enabled))
            .collect::<Vec<_>>(),
        [("devplug", false)],
        "other entries are preserved"
    );
    let plugins_text = std::fs::read_to_string(&plugins_path).unwrap();
    assert!(!plugins_text.contains("linecount"), "{plugins_text}");
    assert!(plugins_text.contains("devplug"), "{plugins_text}");
    assert_eq!(std::fs::read(&kv).unwrap(), b"kv state");
    assert_eq!(std::fs::read(&blob).unwrap(), b"cached");
    let listed = list(&config);
    ok(&listed, "list after uninstall");
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("plugin    devplug  -  disabled  managed: no (dev/unmanaged)"),
        "{text}"
    );

    // Re-install and uninstall with --purge: data (KV included) and cache go.
    ok(&install(&config, &package), "reinstall");
    let purged = uninstall(&config, "linecount", &["--purge"]);
    ok(&purged, "uninstall --purge");
    let text = stdout(&purged);
    assert!(
        text.contains(&format!(
            "purged data {}",
            root.join("data").join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "purged cache {}",
            root.join("cache").join("linecount").display()
        )),
        "{text}"
    );
    assert!(!root.join("data").join("linecount").exists());
    assert!(!root.join("cache").join("linecount").exists());
    assert!(!root.join("linecount").exists());
    assert!(InstalledRegistry::load(&root).unwrap().is_empty());
    let remaining = nohrs_plugins::config::load(&plugins_path).unwrap();
    assert_eq!(
        remaining
            .wasm
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["devplug"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// After the Settings page's remove button (or hand-editing) drops the
/// `[[wasm]]` entry, the managed install is still shown as `unregistered
/// managed` (with its install folder as `path`) and can be uninstalled.
#[test]
fn an_unregistered_managed_install_is_listed_and_can_be_uninstalled() {
    let dir = scratch("unregistered");
    let config = dir.join("config");
    let root = install_root(&config);
    let plugins_path = config.join("plugins.toml");
    let src = dir.join("linecount-0.1.0");
    fake_plugin(&src, "linecount", "0.1.0", b"component v1");
    let package = pack(&src, &dir.join("packages"), None);
    ok(&install(&config, &package), "install");

    let mut plugins = nohrs_plugins::config::load(&plugins_path).unwrap();
    plugins.wasm.clear();
    nohrs_plugins::config::save(&plugins_path, &plugins).unwrap();

    let listed = list(&config);
    ok(&listed, "list unregistered");
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("plugin    linecount 0.1.0  unregistered  managed"),
        "{text}"
    );
    assert!(
        text.contains(&format!("path      {}", root.join("linecount").display())),
        "{text}"
    );
    assert!(
        text.contains("signature checksums-only (publisher not verified)"),
        "{text}"
    );

    let removed = uninstall(&config, "linecount", &[]);
    ok(&removed, "uninstall unregistered managed");
    let text = stdout(&removed);
    assert!(
        text.contains(&format!(
            "removed   {} (linecount 0.1.0)",
            root.join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "unregistered linecount (no entry in {})",
            plugins_path.display()
        )),
        "{text}"
    );
    assert!(!root.join("linecount").exists());
    assert!(InstalledRegistry::load(&root).unwrap().is_empty());
    let listed = list(&config);
    ok(&listed, "list empty");
    let text = stdout(&listed);
    assert!(text.contains("count     0"), "{text}");
    assert!(text.contains("plugins   (none)"), "{text}");
}

/// `uninstall` also removes the `<id>.prev` rollback backup kept by an
/// update, so no files of the managed plugin remain after it is uninstalled.
#[test]
fn uninstall_removes_the_rollback_backup_too() {
    let dir = scratch("uninstall-backup");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, None);
    let v2 = pack(&src2, &packages, None);
    ok(&install(&config, &v1), "install v1");
    ok(&update(&config, "linecount", Some(&v2), &[]), "update v2");
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );

    let removed = uninstall(&config, "linecount", &[]);
    ok(&removed, "uninstall with rollback backup");
    let text = stdout(&removed);
    assert!(
        text.contains(&format!(
            "removed   {} (linecount 0.2.0)",
            root.join("linecount").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "removed   {} (rollback backup)",
            root.join("linecount.prev").display()
        )),
        "{text}"
    );
    assert!(!root.join("linecount").exists());
    assert!(!root.join("linecount.prev").exists());
    assert_eq!(root_entries(&root), ["installed.toml"]);
    assert!(InstalledRegistry::load(&root).unwrap().is_empty());
    assert!(
        nohrs_plugins::config::load(&config.join("plugins.toml"))
            .unwrap()
            .wasm
            .is_empty()
    );
}

/// Dev/unmanaged entries and unknown ids are refused by `uninstall`,
/// `update` and `rollback`; the dev plugin's files and registration are never
/// touched. A managed id whose `[[wasm]]` entry was repointed at a dev folder
/// is refused too, so neither folder is removed or unregistered.
#[test]
fn unmanaged_dev_entries_and_unknown_plugins_are_refused() {
    let dir = scratch("unmanaged");
    let config = dir.join("config");
    let root = install_root(&config);
    let plugins_path = config.join("plugins.toml");
    let dev = dir.join("devplug");
    fake_plugin(&dev, "devplug", "9.9.9", b"dev component");
    let mut file = PluginsFile::default();
    file.wasm.push(WasmPlugin {
        id: "devplug".into(),
        path: absolute(&dev),
        enabled: true,
    });
    nohrs_plugins::config::save(&plugins_path, &file).unwrap();

    let listed = list(&config);
    ok(&listed, "list dev");
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("plugin    devplug  -  enabled  managed: no (dev/unmanaged)"),
        "{text}"
    );
    assert!(
        text.contains(&format!("path      {}", absolute(&dev).display())),
        "{text}"
    );
    assert!(text.contains("signature none (not recorded)"), "{text}");
    assert!(
        !installed_registry_path(&root).exists(),
        "listing does not create a registry"
    );

    let refused_uninstall = uninstall(&config, "devplug", &[]);
    assert!(
        !refused_uninstall.status.success(),
        "{}",
        report(&refused_uninstall)
    );
    let text = stdout(&refused_uninstall);
    assert!(
        text.contains("refused   devplug is not a managed plugin installed from a .lfp"),
        "{text}"
    );
    assert!(text.contains("left alone"), "{text}");
    assert_eq!(
        std::fs::read(dev.join("dist").join("devplug.wasm")).unwrap(),
        b"dev component",
        "the dev plugin's files are untouched"
    );
    assert_eq!(
        nohrs_plugins::config::load(&plugins_path).unwrap().wasm,
        [WasmPlugin {
            id: "devplug".into(),
            path: absolute(&dev),
            enabled: true,
        }],
        "the dev entry is still registered"
    );
    assert!(!installed_registry_path(&root).exists());
    let refused_purge = uninstall(&config, "devplug", &["--purge"]);
    assert!(!refused_purge.status.success());
    assert!(dev.join("dist").join("devplug.wasm").is_file());

    let unknown = uninstall(&config, "ghost", &[]);
    assert!(!unknown.status.success(), "{}", report(&unknown));
    assert!(
        stdout(&unknown).contains("refused   ghost is not a managed plugin"),
        "{}",
        stdout(&unknown)
    );
    let unknown_update = update(&config, "ghost", None, &[]);
    assert!(
        !unknown_update.status.success(),
        "{}",
        report(&unknown_update)
    );
    assert!(
        stdout(&unknown_update).contains("refused   ghost is not a managed plugin"),
        "{}",
        stdout(&unknown_update)
    );
    let unknown_rollback = rollback(&config, "ghost");
    assert!(
        !unknown_rollback.status.success(),
        "{}",
        report(&unknown_rollback)
    );
    assert!(
        stdout(&unknown_rollback).contains("refused   ghost is not a managed plugin"),
        "{}",
        stdout(&unknown_rollback)
    );

    // Install a managed plugin, then repoint its `[[wasm]]` entry at the dev
    // folder: uninstall refuses instead of deleting/unregistering the wrong
    // target, and the managed folder plus metadata stay.
    let src = dir.join("linecount-0.1.0");
    fake_plugin(&src, "linecount", "0.1.0", b"managed v1");
    let package = pack(&src, &dir.join("packages"), None);
    ok(&install(&config, &package), "install");
    let mut file = nohrs_plugins::config::load(&plugins_path).unwrap();
    assert_eq!(file.wasm.len(), 2, "devplug preserved and linecount added");
    for entry in &mut file.wasm {
        if entry.id == "linecount" {
            entry.path = absolute(&dev);
        }
    }
    nohrs_plugins::config::save(&plugins_path, &file).unwrap();
    let mismatched = uninstall(&config, "linecount", &[]);
    assert!(!mismatched.status.success(), "{}", report(&mismatched));
    let text = stdout(&mismatched);
    assert!(
        text.contains("refused   the plugins.toml entry for linecount points to"),
        "{text}"
    );
    assert!(text.contains("not the managed install directory"), "{text}");
    assert!(
        root.join("linecount")
            .join("dist")
            .join("linecount.wasm")
            .is_file(),
        "the managed install folder is untouched"
    );
    assert_eq!(
        InstalledRegistry::load(&root)
            .unwrap()
            .get("linecount")
            .unwrap()
            .version,
        "0.1.0"
    );
    assert_eq!(
        std::fs::read(dev.join("dist").join("devplug.wasm")).unwrap(),
        b"dev component"
    );
    assert_eq!(
        nohrs_plugins::config::load(&plugins_path)
            .unwrap()
            .wasm
            .len(),
        2,
        "no entry was removed from plugins.toml"
    );
}

/// A corrupt `installed.toml` fails closed: `list`, `install`, `uninstall`,
/// `update` and `rollback` all refuse with a clear error naming the file, and
/// nothing on disk (plugin folder, registry, `plugins.toml`) is changed. A
/// registry from a future format version is likewise refused, not guessed at.
#[test]
fn a_corrupt_registry_is_refused_by_list_install_uninstall_update_and_rollback() {
    let dir = scratch("corrupt-registry");
    let config = dir.join("config");
    let root = install_root(&config);
    let registry_path = installed_registry_path(&root);
    std::fs::create_dir_all(&root).unwrap();
    let existing = root.join("linecount");
    std::fs::create_dir_all(existing.join("dist")).unwrap();
    std::fs::write(
        existing.join("dist").join("linecount.wasm"),
        b"old component",
    )
    .unwrap();
    let corrupt = "this is not toml = = =";
    std::fs::write(&registry_path, corrupt).unwrap();

    let src = dir.join("linecount-0.2.0");
    fake_plugin(&src, "linecount", "0.2.0", b"new component");
    let package = pack(&src, &dir.join("packages"), None);

    let outputs = [
        ("list", list(&config)),
        ("install", install(&config, &package)),
        ("uninstall", uninstall(&config, "linecount", &[])),
        ("update", update(&config, "linecount", Some(&package), &[])),
        ("rollback", rollback(&config, "linecount")),
    ];
    for (label, output) in outputs {
        assert!(!output.status.success(), "{label}:\n{}", report(&output));
        let text = stdout(&output);
        assert!(
            text.contains("refused   installed registry"),
            "{label}: {text}"
        );
        assert!(text.contains("is malformed"), "{label}: {text}");
        assert!(
            text.contains(&registry_path.display().to_string()),
            "{label}: {text}"
        );
    }
    assert_eq!(
        std::fs::read(existing.join("dist").join("linecount.wasm")).unwrap(),
        b"old component",
        "the existing plugin folder is untouched"
    );
    assert_eq!(
        std::fs::read_to_string(&registry_path).unwrap(),
        corrupt,
        "the corrupt registry is left as it was for inspection"
    );
    assert!(
        !config.join("plugins.toml").exists(),
        "a refused install registers nothing"
    );
    assert_eq!(root_entries(&root), ["installed.toml", "linecount"]);

    // A future format version is refused with a clear message.
    std::fs::write(&registry_path, "version = 2\n[[plugin]]\nid = \"demo\"\n").unwrap();
    let listed = list(&config);
    assert!(!listed.status.success(), "{}", report(&listed));
    let text = stdout(&listed);
    assert!(text.contains("refused   installed registry"), "{text}");
    assert!(text.contains("has unsupported version 2"), "{text}");
    assert!(text.contains("this build reads version 1"), "{text}");
    assert_eq!(
        std::fs::read(existing.join("dist").join("linecount.wasm")).unwrap(),
        b"old component"
    );
}

/// `rollback` refuses without a recorded previous version, when the backup
/// folder is missing, and when the backup's own manifest does not hold the
/// recorded id/version; in every case the installed version is left in place
/// with its metadata intact.
#[test]
fn rollback_requires_a_recorded_previous_version_and_a_valid_backup() {
    let dir = scratch("rollback-validation");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, None);
    let v2 = pack(&src2, &packages, None);
    ok(&install(&config, &v1), "install v1");

    let none = rollback(&config, "linecount");
    assert!(!none.status.success(), "{}", report(&none));
    assert!(
        stdout(&none).contains("refused   linecount has no previous version to roll back to"),
        "{}",
        stdout(&none)
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );

    ok(&update(&config, "linecount", Some(&v2), &[]), "update v2");
    let backup = root.join("linecount.prev");
    let assert_v2_intact = |label: &str| {
        assert_eq!(
            std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
            b"component v2",
            "{label}: installed component"
        );
        let registry = InstalledRegistry::load(&root).unwrap();
        let record = registry.get("linecount").unwrap();
        assert_eq!(record.version, "0.2.0", "{label}: version");
        assert_eq!(record.sha256, sha256_file(&v2).unwrap(), "{label}: sha");
        assert_eq!(
            record.previous.as_ref().unwrap().version,
            "0.1.0",
            "{label}: previous still recorded"
        );
    };

    // The backup's manifest claims a different version than the metadata.
    let backup_manifest = std::fs::read_to_string(backup.join("plugin.toml")).unwrap();
    assert!(
        backup_manifest.contains("version = \"0.1.0\""),
        "{backup_manifest}"
    );
    std::fs::write(
        backup.join("plugin.toml"),
        backup_manifest.replace("version = \"0.1.0\"", "version = \"9.9.9\""),
    )
    .unwrap();
    let mismatched = rollback(&config, "linecount");
    assert!(!mismatched.status.success(), "{}", report(&mismatched));
    let text = stdout(&mismatched);
    assert!(text.contains("refused   the backup directory"), "{text}");
    assert!(text.contains("not the recorded linecount 0.1.0"), "{text}");
    assert_v2_intact("mismatched backup");
    assert_eq!(
        root_entries(&root),
        ["installed.toml", "linecount", "linecount.prev"]
    );

    // The backup is missing altogether.
    std::fs::remove_dir_all(&backup).unwrap();
    let missing = rollback(&config, "linecount");
    assert!(!missing.status.success(), "{}", report(&missing));
    let text = stdout(&missing);
    assert!(text.contains("refused   the backup directory"), "{text}");
    assert!(
        text.contains("is missing; cannot roll back linecount"),
        "{text}"
    );
    assert_v2_intact("missing backup");
}

/// `--install-dir` and `--plugins-file` move the plugin folder, `plugins.toml`
/// and `installed.toml` together: the registry lives at
/// `<install-dir>/installed.toml`, the default config paths stay untouched,
/// and commands only see the install when given the matching flags.
#[test]
fn custom_install_dir_and_plugins_file_are_honoured() {
    let dir = scratch("custom-dirs");
    let config = dir.join("config");
    let install_dir = dir.join("alt").join("plugins-wasm");
    let plugins_file = dir.join("alt").join("my-plugins.toml");
    let registry_path = installed_registry_path(&install_dir);
    let src = dir.join("linecount-0.1.0");
    fake_plugin(&src, "linecount", "0.1.0", b"component v1");
    let package = pack(&src, &dir.join("packages"), None);

    let installed = plugin(&[
        "install",
        p(&package),
        "--config-dir",
        p(&config),
        "--install-dir",
        p(&install_dir),
        "--plugins-file",
        p(&plugins_file),
    ]);
    ok(&installed, "install custom dirs");
    let text = stdout(&installed);
    assert!(
        text.contains(&format!(
            "recorded  linecount in {}",
            registry_path.display()
        )),
        "{text}"
    );
    assert!(registry_path.is_file());
    assert!(install_dir.join("linecount").join("plugin.toml").is_file());
    assert!(plugins_file.is_file());
    assert!(
        !installed_registry_path(&install_root(&config)).exists(),
        "nothing is written under the default config's plugins folder"
    );
    assert!(!config.join("plugins.toml").exists());
    assert!(!config.join("plugins").exists());
    let registry = InstalledRegistry::load(&install_dir).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(
        record.install_dir.as_deref(),
        Some(install_dir.join("linecount").as_path())
    );
    assert_eq!(
        nohrs_plugins::config::load(&plugins_file).unwrap().wasm,
        [WasmPlugin {
            id: "linecount".into(),
            path: install_dir.join("linecount"),
            enabled: true,
        }]
    );

    // Without the matching flags the install is invisible to list/uninstall.
    let default_list = list(&config);
    ok(&default_list, "default list");
    let text = stdout(&default_list);
    assert!(text.contains("count     0"), "{text}");
    assert!(text.contains("plugins   (none)"), "{text}");
    let default_uninstall = uninstall(&config, "linecount", &[]);
    assert!(
        !default_uninstall.status.success(),
        "{}",
        report(&default_uninstall)
    );
    assert!(
        stdout(&default_uninstall).contains("refused   linecount is not a managed plugin"),
        "{}",
        stdout(&default_uninstall)
    );
    assert!(install_dir.join("linecount").join("plugin.toml").is_file());

    let listed = plugin(&[
        "list",
        "--config-dir",
        p(&config),
        "--install-dir",
        p(&install_dir),
        "--plugins-file",
        p(&plugins_file),
    ]);
    ok(&listed, "list custom dirs");
    let text = stdout(&listed);
    assert!(
        text.contains(&format!("root      {}", install_dir.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("registry  {}", registry_path.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("file      {}", plugins_file.display())),
        "{text}"
    );
    assert!(
        text.contains("plugin    linecount 0.1.0  enabled  managed"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "path      {}",
            install_dir.join("linecount").display()
        )),
        "{text}"
    );

    let removed = plugin(&[
        "uninstall",
        "linecount",
        "--config-dir",
        p(&config),
        "--install-dir",
        p(&install_dir),
        "--plugins-file",
        p(&plugins_file),
    ]);
    ok(&removed, "uninstall custom dirs");
    assert!(!install_dir.join("linecount").exists());
    assert!(
        nohrs_plugins::config::load(&plugins_file)
            .unwrap()
            .wasm
            .is_empty()
    );
    assert!(InstalledRegistry::load(&install_dir).unwrap().is_empty());
}

/// A signed update from a different publisher follows the install rules:
/// `--require-signature` refuses the untrusted key, a one-off `--trusted-key`
/// lets that update through under the key file's stem name without writing
/// the trust store, the metadata records the new signer and keeps the old
/// signer in `previous`, and rollback restores the old trusted publisher.
#[test]
fn signed_update_honours_require_signature_and_one_off_trusted_keys() {
    let dir = scratch("signed-update");
    let config = dir.join("config");
    let root = install_root(&config);
    let packages = dir.join("packages");
    let (key_a, public_a) = keygen(&dir, "publisher-a");
    let (key_b, public_b) = keygen(&dir, "publisher-b");
    let public_key_a = PublicKey::from_file(&public_a).unwrap();
    let public_key_b = PublicKey::from_file(&public_b).unwrap();
    trust_key(&config, &public_a, "Publisher A");
    let src1 = dir.join("linecount-0.1.0");
    fake_plugin(&src1, "linecount", "0.1.0", b"component v1");
    let src2 = dir.join("linecount-0.2.0");
    fake_plugin(&src2, "linecount", "0.2.0", b"component v2");
    let v1 = pack(&src1, &packages, Some(&key_a));
    let v2 = pack(&src2, &packages, Some(&key_b));
    ok(&install(&config, &v1), "install signed by A");

    let listed = list(&config);
    ok(&listed, "list signed by A");
    assert!(
        stdout(&listed).contains(&format!(
            "signature trusted \"Publisher A\" ({})",
            public_key_a.short_fingerprint()
        )),
        "{}",
        stdout(&listed)
    );

    let strict = update(&config, "linecount", Some(&v2), &["--require-signature"]);
    assert!(!strict.status.success(), "{}", report(&strict));
    let text = stdout(&strict);
    assert!(text.contains("warning   the publisher key"), "{text}");
    assert!(
        text.contains(&format!(
            "refused   the publisher key {} is not trusted (--require-signature)",
            public_key_b.fingerprint()
        )),
        "{text}"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.1.0");
    assert!(record.previous.is_none());
    assert!(!root.join("linecount.prev").exists());

    let one_off = update(
        &config,
        "linecount",
        Some(&v2),
        &["--require-signature", "--trusted-key", p(&public_b)],
    );
    ok(&one_off, "update with one-off trusted key");
    let text = stdout(&one_off);
    assert!(
        text.contains("signature valid: trusted \"publisher-b\""),
        "{text}"
    );
    assert!(
        text.contains("updated   linecount 0.1.0 -> 0.2.0"),
        "{text}"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(record.signer.as_deref(), Some("publisher-b"));
    assert_eq!(
        record.fingerprint.as_deref(),
        Some(public_key_b.fingerprint())
    );
    let previous = record.previous.as_ref().unwrap();
    assert_eq!(previous.signature, Some(InstalledSignature::Trusted));
    assert_eq!(previous.signer.as_deref(), Some("Publisher A"));
    assert_eq!(
        previous.fingerprint.as_deref(),
        Some(public_key_a.fingerprint())
    );
    // `--trusted-key` was for this update only; the store still has just A.
    let store = TrustStore::load(&trusted_keys_path(&config)).unwrap();
    assert_eq!(store.len(), 1);
    assert!(store.name_for(&public_key_b).is_none());
    assert!(store.name_for(&public_key_a).is_some());
    let listed = list(&config);
    ok(&listed, "list after one-off update");
    assert!(
        stdout(&listed).contains(&format!(
            "signature trusted \"publisher-b\" ({})",
            public_key_b.short_fingerprint()
        )),
        "{}",
        stdout(&listed)
    );

    let rolled = rollback(&config, "linecount");
    ok(&rolled, "rollback to A");
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.1.0");
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(record.signer.as_deref(), Some("Publisher A"));
    assert_eq!(
        record.fingerprint.as_deref(),
        Some(public_key_a.fingerprint())
    );
    assert!(record.previous.is_none());
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v1"
    );
}

/// The help text names the new subcommands and their flags (including
/// `--purge`, `--from`, `--check`, `--require-signature` and `--trusted-key`).
#[test]
fn help_lists_the_installed_package_commands_and_flags() {
    let help = plugin(&["--help"]);
    ok(&help, "plugin --help");
    let text = stdout(&help);
    for subcommand in ["list", "uninstall", "update", "rollback"] {
        assert!(
            text.contains(subcommand),
            "{subcommand} missing from plugin help:\n{text}"
        );
    }
    let checks: [(&[&str], &[&str]); 4] = [
        (
            &["list", "--help"],
            &["--config-dir", "--install-dir", "--plugins-file"],
        ),
        (
            &["uninstall", "--help"],
            &[
                "--purge",
                "--config-dir",
                "--install-dir",
                "--plugins-file",
                "<ID>",
            ],
        ),
        (
            &["update", "--help"],
            &[
                "--from",
                "--check",
                "--require-signature",
                "--trusted-key",
                "--config-dir",
                "--install-dir",
                "--plugins-file",
                // The id is optional on the command line because `--check`
                // may be used without it to check every managed plugin; clap
                // renders it as `[ID]` with a note that it is required unless
                // `--check` is present.
                "[ID]",
            ],
        ),
        (
            &["rollback", "--help"],
            &["--config-dir", "--install-dir", "--plugins-file", "<ID>"],
        ),
    ];
    for (args, flags) in checks {
        let output = plugin(args);
        ok(&output, &format!("plugin {}", args.join(" ")));
        let text = stdout(&output);
        for flag in flags {
            assert!(
                text.contains(flag),
                "{flag} missing from `noh plugin {}`:\n{text}",
                args.join(" ")
            );
        }
    }
}
