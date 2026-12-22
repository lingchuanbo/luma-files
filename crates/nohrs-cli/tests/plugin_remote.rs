//! End-to-end checks of remote HTTPS `.lfp` install/update, `update --check`
//! and the lightweight repository commands (`repo *`, `search`,
//! `install --repo`) through the real `noh` binary.
//!
//! Nothing here touches the public network or the real LumaFiles profile:
//! every command works in a scratch directory under `target/verify/` and
//! passes `--config-dir`. HTTPS downloads are served by a fake curl shim (a
//! `.cmd` batch file on Windows, a `/bin/sh` script on Unix) selected through
//! `NOHRS_CURL`: it maps the last URL path segment to a file in a scratch
//! "webroot", records a marker when it runs, and exits 22 with a curl-like
//! 404 message when the file is absent. URL validation tests use a valid
//! package in the webroot and assert the shim marker never appears, so a
//! refused URL is proven not to reach the network layer.
//!
//! The real system `curl` path (TLS through the operating system) is not
//! exercised here; it was checked manually. Every command also gets `TEMP`,
//! `TMP` and `TMPDIR` pointed at a scratch directory so temporary downloads
//! can be asserted gone afterwards.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nohrs_plugin_package::{
    InstalledRegistry, InstalledSignature, installed_registry_path, sha256_file, trusted_keys_path,
};

fn p(path: &Path) -> &str {
    path.to_str().expect("scratch paths are UTF-8")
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

fn assert_exit(output: &Output, expected: i32, what: &str) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{what}: expected exit {expected}\n{}",
        report(output)
    );
}

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("the repository root exists");
    // `canonicalize` yields a verbatim `\\?\` path on Windows, which
    // `cmd.exe` (used to run the fake curl `.cmd` shim) cannot execute; use
    // the plain drive path so batch redirection and `copy` work there too.
    #[cfg(windows)]
    {
        let text = root.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    root
}

/// A fresh scratch directory under `target/verify/` for one test.
fn scratch(name: &str) -> PathBuf {
    let directory = repo_root()
        .join("target")
        .join("verify")
        .join(format!("p5a2-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

/// Writes the fake curl shim: it finds `--output`/`--url`, records a line in
/// the marker file, maps the URL's last path segment to `<webroot>/<name>`
/// and copies it to the output; a missing file is a curl-style 404 (exit 22).
fn write_curl_shim(directory: &Path, webroot: &Path) -> PathBuf {
    let marker = directory.join("curl-called.txt");
    #[cfg(windows)]
    {
        let shim = directory.join("fake-curl.cmd");
        let script = format!(
            r#"@echo off
setlocal
set "out="
set "url="
:loop
if "%~1"=="" goto done
if /I "%~1"=="--output" goto got_output
if /I "%~1"=="--url" goto got_url
shift
goto loop
:got_output
set "out=%~2"
shift
shift
goto loop
:got_url
set "url=%~2"
shift
shift
goto loop
:done
if not defined out exit /b 2
if not defined url exit /b 2
echo called>>"{marker}"
set "u=%url:/=\%"
for %%A in ("%u%") do set "base=%%~nxA"
if exist "{webroot}\%base%" goto found
echo curl: (22) The requested URL returned error: 404 1>&2
exit /b 22
:found
copy /Y "{webroot}\%base%" "%out%" >nul
exit /b %errorlevel%
"#,
            marker = marker.display(),
            webroot = webroot.display()
        );
        std::fs::write(&shim, script).unwrap();
        shim
    }
    #[cfg(unix)]
    {
        let shim = directory.join("fake-curl.sh");
        let script = format!(
            "#!/bin/sh\nout=\"\"\nurl=\"\"\nwhile [ \"$#\" -gt 0 ]; do\n  case \"$1\" in\n    --output) out=\"$2\"; shift 2 ;;\n    --url) url=\"$2\"; shift 2 ;;\n    *) shift ;;\n  esac\ndone\n[ -n \"$out\" ] || exit 2\n[ -n \"$url\" ] || exit 2\necho called >> \"{marker}\"\nbase=\"${{url##*/}}\"\nif [ ! -f \"{webroot}/$base\" ]; then\n  echo 'curl: (22) The requested URL returned error: 404' >&2\n  exit 22\nfi\ncp \"{webroot}/$base\" \"$out\"\nexit $?\n",
            marker = marker.display(),
            webroot = webroot.display()
        );
        std::fs::write(&shim, script).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = std::fs::metadata(&shim).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).unwrap();
        shim
    }
}

/// One scratch setup for a test: config dir, packages, local repo area, a
/// webroot served through the fake curl shim, and a private temp directory.
struct Harness {
    dir: PathBuf,
    config: PathBuf,
    repo_dir: PathBuf,
    webroot: PathBuf,
    tmp: PathBuf,
    packages: PathBuf,
    shim: PathBuf,
    marker: PathBuf,
}

impl Harness {
    fn new(name: &str) -> Self {
        let dir = scratch(name);
        let repo_dir = dir.join("repo");
        let webroot = dir.join("webroot");
        let tmp = dir.join("tmp");
        let packages = dir.join("packages");
        for directory in [&repo_dir, &webroot, &tmp, &packages] {
            std::fs::create_dir_all(directory).unwrap();
        }
        let shim = write_curl_shim(&dir, &webroot);
        let marker = dir.join("curl-called.txt");
        Self {
            config: dir.join("config"),
            repo_dir,
            webroot,
            tmp,
            packages,
            shim,
            marker,
            dir,
        }
    }

    fn cfg(&self) -> &str {
        p(&self.config)
    }

    fn root(&self) -> PathBuf {
        self.config.join("plugins").join("wasm")
    }

    fn web(&self, basename: &str) -> PathBuf {
        self.webroot.join(basename)
    }

    /// Runs `noh` with this harness's shim and private temp directory.
    fn noh(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_noh"))
            .args(args)
            .env("NOHRS_CURL", &self.shim)
            .env("TEMP", &self.tmp)
            .env("TMP", &self.tmp)
            .env("TMPDIR", &self.tmp)
            .output()
            .expect("noh could not be started")
    }

    fn plugin(&self, args: &[&str]) -> Output {
        let mut all = vec!["plugin"];
        all.extend_from_slice(args);
        self.noh(&all)
    }

    /// `noh plugin <args> --config-dir <scratch config>`.
    fn plugin_cfg(&self, args: &[&str]) -> Output {
        let mut all: Vec<&str> = vec!["plugin"];
        all.extend_from_slice(args);
        all.extend(["--config-dir", self.cfg()]);
        self.noh(&all)
    }

    fn install(&self, target: &str, extra: &[&str]) -> Output {
        let mut args: Vec<&str> = vec!["plugin", "install", target];
        args.extend_from_slice(extra);
        args.extend(["--config-dir", self.cfg()]);
        self.noh(&args)
    }

    fn update(&self, args: &[&str]) -> Output {
        let mut all: Vec<&str> = vec!["update"];
        all.extend_from_slice(args);
        all.extend(["--config-dir", self.cfg()]);
        self.plugin(&all)
    }

    fn repo(&self, args: &[&str]) -> Output {
        let mut all: Vec<&str> = vec!["repo"];
        all.extend_from_slice(args);
        all.extend(["--config-dir", self.cfg()]);
        self.plugin(&all)
    }

    fn search(&self, args: &[&str]) -> Output {
        let mut all: Vec<&str> = vec!["search"];
        all.extend_from_slice(args);
        all.extend(["--config-dir", self.cfg()]);
        self.plugin(&all)
    }

    /// Copies `source` to `<webroot>/<basename>` so a URL whose last segment
    /// is `basename` serves those bytes.
    fn serve(&self, basename: &str, source: &Path) {
        std::fs::copy(source, self.web(basename)).unwrap();
    }

    fn serve_bytes(&self, basename: &str, bytes: &[u8]) {
        std::fs::write(self.web(basename), bytes).unwrap();
    }

    fn unserve(&self, basename: &str) {
        match std::fs::remove_file(self.web(basename)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("cannot remove {}: {error}", self.web(basename).display()),
        }
    }

    fn clear_marker(&self) {
        match std::fs::remove_file(&self.marker) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("cannot clear the curl marker: {error}"),
        }
    }

    /// How many times the fake curl ran since the last `clear_marker`.
    fn curl_calls(&self) -> usize {
        match std::fs::read_to_string(&self.marker) {
            Ok(text) => text.lines().count(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => panic!("cannot read the curl marker: {error}"),
        }
    }

    fn temp_entries(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.tmp)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn config_snapshot(&self) -> Vec<(String, Vec<u8>)> {
        snapshot(&self.config)
    }

    /// Rewrites one installed registry record's `source` directly, the way a
    /// previous version or a hand edit might have left it.
    fn rewrite_source(&self, id: &str, source: &str) {
        let root = self.root();
        let mut registry = InstalledRegistry::load(&root).unwrap();
        let mut record = registry
            .get(id)
            .unwrap_or_else(|| panic!("{id} is recorded"))
            .clone();
        record.source = source.to_owned();
        registry.upsert(record);
        registry.save(&root).unwrap();
    }
}

/// A sorted recursive listing of `root` with file bytes, used to prove that
/// `--check`, `search`, `repo refresh` and refused commands write nothing.
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, directory: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()))
            .flatten()
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                out.push((format!("{relative}/"), Vec::new()));
                walk(base, &path, out);
            } else {
                out.push((relative, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out
}

fn manifest(id: &str, version: &str) -> String {
    format!(
        "[plugin]\nid = \"{id}\"\nname = \"{id} plugin\"\nversion = \"{version}\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
    )
}

/// A fake plugin source directory with every optional payload file, so a
/// packed package has 7 checksummed payload entries and real zip structure.
fn fake_plugin(dir: &Path, id: &str, version: &str, component: &[u8]) {
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::create_dir_all(dir.join("i18n")).unwrap();
    std::fs::write(dir.join("plugin.toml"), manifest(id, version)).unwrap();
    std::fs::write(dir.join("dist").join(format!("{id}.wasm")), component).unwrap();
    std::fs::write(dir.join("README.md"), format!("# {id} {version}\n")).unwrap();
    std::fs::write(dir.join("LICENSE"), b"MIT\n").unwrap();
    std::fs::write(dir.join("icon.png"), b"not really a png\n").unwrap();
    std::fs::write(dir.join("i18n/en.toml"), b"name = \"Demo\"\n").unwrap();
    std::fs::write(dir.join("i18n/pt.toml"), b"name = \"Demo\"\n").unwrap();
}

/// Packs `id`/`version` with the real `noh plugin pack --no-build` and returns
/// the `.lfp` path. `sign` optionally names a private key file.
fn pack_plugin(
    harness: &Harness,
    id: &str,
    version: &str,
    component: &[u8],
    sign: Option<&Path>,
) -> PathBuf {
    let source = harness.dir.join("src").join(format!("{id}-{version}"));
    fake_plugin(&source, id, version, component);
    let out_dir = harness.packages.join(format!("{id}-{version}"));
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut args = vec![
        "plugin".to_owned(),
        "pack".to_owned(),
        source.to_string_lossy().into_owned(),
        "--no-build".to_owned(),
        "--out".to_owned(),
        out_dir.to_string_lossy().into_owned(),
    ];
    if let Some(private) = sign {
        args.extend(["--sign".to_owned(), private.to_string_lossy().into_owned()]);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = harness.noh(&refs);
    ok(&output, &format!("pack {id} {version}"));
    let package = out_dir.join(format!("{id}-{version}.lfp"));
    assert!(package.is_file(), "{} was not written", package.display());
    package
}

fn pack(harness: &Harness, id: &str, version: &str, component: &[u8]) -> PathBuf {
    pack_plugin(harness, id, version, component, None)
}

fn keygen(harness: &Harness, stem: &str) -> (PathBuf, PathBuf) {
    let private = harness.dir.join("keys").join(format!("{stem}.key"));
    let output = harness.noh(&["plugin", "keygen", "--out", p(&private)]);
    let text = stdout(&output);
    // keygen prints the public key path and the fingerprint; the public key
    // is written beside the private key with a `.pub` extension.
    ok(&output, "keygen");
    let public = private.with_extension("pub");
    assert!(public.is_file(), "public key missing; keygen said:\n{text}");
    (private, public)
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

/// Writes a copy of `source` with a changed `component.wasm` payload while
/// leaving `META-INF/checksums.sha256` untouched: the download is a valid zip
/// whose payload no longer matches its checksums.
fn tampered_copy(source: &Path, destination: &Path) {
    let mut entries = read_zip(source);
    let component = entries
        .iter_mut()
        .find(|(name, _)| name == "component.wasm")
        .expect("component.wasm is in the package");
    component.1 = b"tampered component bytes".to_vec();
    write_zip(destination, &entries);
}

/// Asserts that every needle appears in `text` in the given order.
fn assert_in_order(text: &str, needles: &[&str]) {
    let mut from = 0usize;
    for needle in needles {
        let Some(offset) = text[from..].find(needle) else {
            panic!("missing {needle:?} (in order) in:\n{text}");
        };
        from += offset + needle.len();
    }
}

/// One `[[plugin]]` entry for a repository `index.toml`.
struct IndexEntry<'a> {
    id: &'a str,
    name: &'a str,
    version: &'a str,
    description: &'a str,
    sha256: Option<&'a str>,
    url: &'a str,
}

fn index_toml(entries: &[IndexEntry<'_>]) -> String {
    let mut text = String::from("version = 1\n");
    for entry in entries {
        text.push_str(&format!(
            "\n[[plugin]]\nid = \"{}\"\nname = \"{}\"\nversion = \"{}\"\ndescription = \"{}\"\n",
            entry.id, entry.name, entry.version, entry.description
        ));
        if let Some(sha256) = entry.sha256 {
            text.push_str(&format!("sha256 = \"{sha256}\"\n"));
        }
        text.push_str(&format!("url = \"{}\"\n", entry.url));
    }
    text
}

/// Writes `<dir>/index.toml` and returns the directory.
fn write_index(dir: &Path, entries: &[IndexEntry<'_>]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("index.toml"), index_toml(entries)).unwrap();
    dir.to_path_buf()
}

fn assert_clean_temp(harness: &Harness, what: &str) {
    assert!(
        harness.temp_entries().is_empty(),
        "{what}: temporary downloads were left behind: {:?}",
        harness.temp_entries()
    );
}

// ---------------------------------------------------------------------------
// URL validation and refusal without curl
// ---------------------------------------------------------------------------

#[test]
fn non_https_and_malformed_urls_are_refused_before_curl_runs_and_write_nothing() {
    let h = Harness::new("url-refusals");
    let package = pack(&h, "linecount", "1.0.0", b"component v1");
    // A valid package sits in the webroot: if any refused URL reached the
    // shim, it would download and install instead of refusing.
    h.serve("linecount-1.0.0.lfp", &package);
    let bad_urls = [
        (
            "http://example.invalid/releases/linecount-1.0.0.lfp",
            "only https:// URLs are supported for remote downloads",
        ),
        (
            "ftp://example.invalid/releases/linecount-1.0.0.lfp",
            "only https:// URLs are supported for remote downloads",
        ),
        (
            "file:///D:/releases/linecount-1.0.0.lfp",
            "only https:// URLs are supported for remote downloads",
        ),
        ("https://", "invalid https URL"),
        ("https:///no-host.lfp", "no host"),
        (
            "https://user:secret@example.invalid/linecount-1.0.0.lfp",
            "credentials in a URL are not supported",
        ),
        (
            "https://example.invalid/a b.lfp",
            "whitespace or control character",
        ),
        (
            "https://example.invalid/a\\b.lfp",
            "backslashes are not allowed",
        ),
        ("https://example.invalid:99999/a.lfp", "port"),
    ];
    for (url, expected) in bad_urls {
        let output = h.install(url, &[]);
        assert_exit(&output, 1, &format!("install {url}"));
        let text = stdout(&output);
        assert!(
            text.starts_with("refused   ") && text.contains(expected),
            "install {url}: expected {expected:?} in:\n{}",
            report(&output)
        );
        assert!(!text.contains("download  "), "{url}: {text}");
        assert!(
            !h.config.exists(),
            "{url}: a refused URL created the config directory"
        );
        assert_eq!(h.curl_calls(), 0, "{url}: curl must not run");
        assert_clean_temp(&h, url);
    }

    // `--from` with a non-https URL is refused the same way for an installed
    // plugin, without running curl or changing anything.
    let installed = h.install(p(&package), &[]);
    ok(&installed, "install local v1 before the --from refusal");
    let before = h.config_snapshot();
    let output = h.update(&["linecount", "--from", "http://example.invalid/a.lfp"]);
    assert_exit(&output, 1, "update --from http://");
    let text = stdout(&output);
    assert!(
        text.contains("refused   only https:// URLs are supported for remote downloads"),
        "{text}"
    );
    assert_eq!(
        snapshot(&h.config),
        before,
        "refused --from changed the config dir"
    );
    assert_eq!(h.curl_calls(), 0);
    assert_clean_temp(&h, "update --from http://");
}

// ---------------------------------------------------------------------------
// Remote install
// ---------------------------------------------------------------------------

#[test]
fn https_install_downloads_verifies_and_records_the_url_as_source() {
    let h = Harness::new("https-install");
    let component = b"remote component v1";
    let package = pack(&h, "linecount", "1.0.0", component);
    let package_bytes = std::fs::metadata(&package).unwrap().len();
    let package_sha = sha256_file(&package).unwrap();
    let url = "https://example.invalid/releases/linecount-1.0.0.lfp";
    h.serve("linecount-1.0.0.lfp", &package);

    let output = h.install(url, &[]);
    ok(&output, "install https URL");
    let text = stdout(&output);
    assert_in_order(
        &text,
        &[
            &format!("download  {url} ({package_bytes} bytes)"),
            &format!("package   {url}"),
            "plugin    linecount 1.0.0 (api 0.2; kinds: content)",
            "checksums 7 files ok (META-INF/checksums.sha256)",
            "signature none (checksums only: publisher not verified)",
            "warning   the package is not signed; checksums only detect corruption",
            &format!(
                "installed linecount 1.0.0 -> {}",
                h.root().join("linecount").display()
            ),
            &format!(
                "registered linecount in {}",
                h.config.join("plugins.toml").display()
            ),
            &format!(
                "recorded  linecount in {}",
                installed_registry_path(&h.root()).display()
            ),
        ],
    );
    assert!(!text.contains("refused"), "{text}");
    assert_eq!(h.curl_calls(), 1, "exactly one download");

    // The registry records the URL as source and the hash of the bytes that
    // were verified and unpacked, not a temporary path.
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "1.0.0");
    assert_eq!(record.source, url);
    assert_eq!(record.sha256, package_sha);
    assert_eq!(record.signature, InstalledSignature::ChecksumsOnly);
    assert_eq!(
        record.install_dir.as_deref(),
        Some(h.root().join("linecount").as_path())
    );
    assert_eq!(
        std::fs::read(
            h.root()
                .join("linecount")
                .join("dist")
                .join("linecount.wasm")
        )
        .unwrap(),
        component
    );
    assert!(h.root().join("linecount").join("README.md").is_file());

    // `list` shows the recorded URL.
    let listed = h.plugin_cfg(&["list"]);
    ok(&listed, "list after remote install");
    let listed_text = stdout(&listed);
    assert!(
        listed_text.contains(&format!("source    {url}")),
        "{listed_text}"
    );
    assert!(
        listed_text.contains("plugin    linecount 1.0.0  enabled  managed"),
        "{listed_text}"
    );

    // No temporary download survives, and the install root holds only the
    // registry and the plugin folder (no cache/downloads directory).
    assert_clean_temp(&h, "after install");
    let mut root_entries: Vec<String> = std::fs::read_dir(h.root())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    root_entries.sort();
    assert_eq!(root_entries, ["installed.toml", "linecount"]);
}

#[test]
fn tampered_or_missing_https_downloads_are_refused_and_never_installed() {
    let h = Harness::new("https-tampered");
    let package = pack(&h, "linecount", "1.0.0", b"component v1");
    let tampered = h.dir.join("linecount-tampered.lfp");
    tampered_copy(&package, &tampered);
    h.serve("linecount-1.0.0.lfp", &tampered);

    let url = "https://example.invalid/releases/linecount-1.0.0.lfp";
    let output = h.install(url, &[]);
    assert_exit(&output, 1, "install tampered download");
    let text = stdout(&output);
    assert!(
        text.contains("refused   checksum mismatch for component.wasm"),
        "{text}"
    );
    assert!(text.contains(&format!("download  {url}")), "{text}");
    assert!(!text.contains("installed "), "{text}");
    assert!(!text.contains("registered "), "{text}");
    assert_eq!(h.curl_calls(), 1);
    assert_eq!(
        snapshot(&h.config),
        Vec::new(),
        "a refused download must not create or change anything in the config dir"
    );
    assert!(!h.root().exists(), "no install root for a refused package");
    assert_clean_temp(&h, "after tampered download");

    // A missing resource: the shim behaves like curl --fail with a 404; the
    // refusal names the URL and curl's status/stderr, and nothing is written.
    let missing = "https://example.invalid/releases/missing.lfp";
    let output = h.install(missing, &[]);
    assert_exit(&output, 1, "install missing download");
    let text = stdout(&output);
    assert!(
        text.contains(&format!(
            "refused   download failed for {missing}: curl exited with status 22"
        )),
        "{text}"
    );
    assert!(
        text.contains("The requested URL returned error: 404"),
        "{text}"
    );
    assert!(
        !text.contains("download  "),
        "no successful download line: {text}"
    );
    assert_eq!(snapshot(&h.config), Vec::new());
    assert!(!h.root().exists());
    assert_eq!(h.curl_calls(), 2);
    assert_clean_temp(&h, "after 404 download");
}

#[test]
fn remote_install_applies_signature_and_trust_requirements_like_a_local_package() {
    let h = Harness::new("https-signed");
    let (private, public) = keygen(&h, "publisher");
    let package = pack_plugin(
        &h,
        "linecount",
        "1.0.0",
        b"signed component",
        Some(&private),
    );
    let package_sha = sha256_file(&package).unwrap();
    let trusted_key = nohrs_plugin_package::PublicKey::from_file(&public).unwrap();
    let fingerprint = trusted_key.fingerprint();
    let url = "https://example.invalid/releases/linecount-1.0.0.lfp";
    h.serve("linecount-1.0.0.lfp", &package);

    // --require-signature without trusting the key: refused before unpack.
    let refused = h.install(url, &["--require-signature"]);
    assert_exit(&refused, 1, "remote signed install without trust");
    let text = stdout(&refused);
    assert!(
        text.contains(&format!(
            "refused   the publisher key {fingerprint} is not trusted (--require-signature)"
        )),
        "{text}"
    );
    assert!(text.contains("signature valid: untrusted"), "{text}");
    assert!(!text.contains("installed "), "{text}");
    assert_eq!(snapshot(&h.config), Vec::new());
    assert_clean_temp(&h, "after refused signed install");

    // Trusting the key for this install only satisfies --require-signature;
    // the registry records trusted signature metadata and the URL source.
    let installed = h.install(url, &["--require-signature", "--trusted-key", p(&public)]);
    ok(&installed, "remote signed install with --trusted-key");
    let text = stdout(&installed);
    assert!(
        text.contains(&format!(
            "signature valid: trusted \"publisher\" ({fingerprint})"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "download  {url} ({} bytes)",
            std::fs::metadata(&package).unwrap().len()
        )),
        "{text}"
    );
    assert!(text.contains("installed linecount 1.0.0"), "{text}");
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.source, url);
    assert_eq!(record.sha256, package_sha);
    assert_eq!(record.signature, InstalledSignature::Trusted);
    assert_eq!(record.fingerprint.as_deref(), Some(fingerprint));
    assert_eq!(record.signer.as_deref(), Some("publisher"));
    // The per-install --trusted-key was not written to the trust store.
    assert!(!trusted_keys_path(&h.config).exists());
    assert_clean_temp(&h, "after trusted remote install");
    assert_eq!(h.curl_calls(), 2);
}

// ---------------------------------------------------------------------------
// Remote update
// ---------------------------------------------------------------------------

#[test]
fn update_follows_the_recorded_https_url_and_from_sets_url_or_local_source() {
    let h = Harness::new("https-update");
    let v1 = pack(&h, "linecount", "1.0.0", b"component v1");
    let v2 = pack(&h, "linecount", "2.0.0", b"component v2");
    let v3 = pack(&h, "linecount", "3.0.0", b"component v3");
    let v4 = pack(&h, "linecount", "4.0.0", b"component v4");
    let sha = |path: &Path| sha256_file(path).unwrap();
    let recorded_url = "https://example.invalid/releases/linecount.lfp";

    // Install v1 from the URL that will later serve v2, v1 and v3 in turn.
    h.serve("linecount.lfp", &v1);
    let installed = h.install(recorded_url, &[]);
    ok(&installed, "install v1 from URL");
    let root = h.root();

    // v2 is served at the recorded URL: `update` without --from downloads it.
    h.serve("linecount.lfp", &v2);
    let updated = h.update(&["linecount"]);
    ok(&updated, "update from recorded URL");
    let text = stdout(&updated);
    assert_in_order(
        &text,
        &[
            &format!(
                "download  {recorded_url} ({} bytes)",
                std::fs::metadata(&v2).unwrap().len()
            ),
            &format!("package   {recorded_url}"),
            "plugin    linecount 2.0.0 (api 0.2; kinds: content)",
            "updated   linecount 1.0.0 -> 2.0.0",
            &format!(
                "backup    {} (rollback with `noh plugin rollback linecount`)",
                root.join("linecount.prev").display()
            ),
        ],
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "2.0.0");
    assert_eq!(
        record.source, recorded_url,
        "the URL stays the recorded source"
    );
    assert_eq!(record.sha256, sha(&v2));
    let previous = record.previous.as_ref().expect("previous recorded");
    assert_eq!(previous.version, "1.0.0");
    assert_eq!(previous.source, recorded_url);
    assert_eq!(previous.sha256, sha(&v1));
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v2"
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
    let mut root_entries: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    root_entries.sort();
    assert_eq!(
        root_entries,
        ["installed.toml", "linecount", "linecount.prev"]
    );
    assert_clean_temp(&h, "after URL update");

    // Equal version: downloaded, verified, `up to date`, exit 0, no changes.
    h.serve("linecount.lfp", &v2);
    h.clear_marker();
    let before = h.config_snapshot();
    let equal = h.update(&["linecount"]);
    ok(&equal, "equal-version update from URL");
    let text = stdout(&equal);
    assert!(
        text.contains(&format!("download  {recorded_url}")),
        "{text}"
    );
    assert!(
        text.contains("up to date linecount 2.0.0 (nothing changed)"),
        "{text}"
    );
    assert_eq!(
        h.config_snapshot(),
        before,
        "equal-version update changed files"
    );
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(&h, "after equal-version URL update");

    // Older version: downloaded, verified, refused, exit 1, no changes.
    h.serve("linecount.lfp", &v1);
    h.clear_marker();
    let older = h.update(&["linecount"]);
    assert_exit(&older, 1, "older-version update from URL");
    let text = stdout(&older);
    assert!(
        text.contains(&format!("download  {recorded_url}")),
        "{text}"
    );
    assert!(
        text.contains("refused   linecount 1.0.0 is not newer than the installed linecount 2.0.0"),
        "{text}"
    );
    assert_eq!(
        h.config_snapshot(),
        before,
        "older-version update changed files"
    );
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(&h, "after older-version URL update");

    // `--from <https URL>`: a different URL becomes the recorded source.
    let from_url = "https://example.invalid/other/linecount-3.0.0.lfp";
    h.serve("linecount-3.0.0.lfp", &v3);
    h.clear_marker();
    let updated_from_url = h.update(&["linecount", "--from", from_url]);
    ok(&updated_from_url, "update --from https URL");
    let text = stdout(&updated_from_url);
    assert_in_order(
        &text,
        &[
            &format!(
                "download  {from_url} ({} bytes)",
                std::fs::metadata(&v3).unwrap().len()
            ),
            &format!("package   {from_url}"),
            "updated   linecount 2.0.0 -> 3.0.0",
        ],
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "3.0.0");
    assert_eq!(
        record.source, from_url,
        "--from URL is recorded as the new source"
    );
    assert_eq!(record.sha256, sha(&v3));
    let previous = record.previous.as_ref().unwrap();
    assert_eq!(previous.version, "2.0.0");
    assert_eq!(
        previous.source, recorded_url,
        "previous keeps the old URL source"
    );
    assert_eq!(previous.sha256, sha(&v2));
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(&h, "after --from URL update");

    // `--from <local file>` still works and records the absolute local path.
    h.clear_marker();
    let updated_from_local = h.update(&["linecount", "--from", p(&v4)]);
    ok(&updated_from_local, "update --from local file");
    let text = stdout(&updated_from_local);
    assert!(
        !text.contains("download  "),
        "a local --from downloads nothing: {text}"
    );
    assert_in_order(
        &text,
        &[
            &format!("package   {}", p(&v4)),
            "updated   linecount 3.0.0 -> 4.0.0",
        ],
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "4.0.0");
    assert_eq!(
        record.source,
        p(&v4),
        "a local --from is recorded as an absolute path"
    );
    assert_eq!(record.sha256, sha(&v4));
    let previous = record.previous.as_ref().unwrap();
    assert_eq!(previous.version, "3.0.0");
    assert_eq!(
        previous.source, from_url,
        "previous keeps the URL source it replaced"
    );
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"component v4"
    );
    assert_eq!(h.curl_calls(), 0, "local --from does not run curl");
    assert_clean_temp(&h, "after --from local update");
}

// ---------------------------------------------------------------------------
// update --check
// ---------------------------------------------------------------------------

/// Installs `alpha` from a local file and `beta` from an https URL, returning
/// the package paths built for later checks.
struct CheckFixture {
    harness: Harness,
    alpha_v1: PathBuf,
    alpha_v2: PathBuf,
    beta_v1: PathBuf,
    beta_v2: PathBuf,
    beta_url: String,
}

fn check_fixture(name: &str) -> CheckFixture {
    let h = Harness::new(name);
    let alpha_v1 = pack(&h, "alpha", "1.0.0", b"alpha component v1");
    let alpha_v2 = pack(&h, "alpha", "2.0.0", b"alpha component v2");
    let beta_v1 = pack(&h, "beta", "1.0.0", b"beta component v1");
    let beta_v2 = pack(&h, "beta", "2.0.0", b"beta component v2");
    let beta_url = String::from("https://example.invalid/releases/beta.lfp");
    h.serve("beta.lfp", &beta_v1);
    ok(&h.install(p(&alpha_v1), &[]), "install alpha locally");
    ok(&h.install(&beta_url, &[]), "install beta from URL");
    // The URL now serves beta v2 for the checks below.
    h.serve("beta.lfp", &beta_v2);
    CheckFixture {
        harness: h,
        alpha_v1,
        alpha_v2,
        beta_v1,
        beta_v2,
        beta_url,
    }
}

#[test]
fn update_check_reports_local_and_url_sources_without_writing() {
    let fixture = check_fixture("check-basic");
    let h = &fixture.harness;
    let before = h.config_snapshot();

    // No id: every managed plugin is checked. alpha's recorded local package
    // is still v1 -> up to date; beta's recorded URL now serves v2 -> update
    // available. Exit 0 even though an update is available.
    h.clear_marker();
    let checked = h.update(&["--check"]);
    ok(&checked, "check all");
    let text = stdout(&checked);
    assert_in_order(
        &text,
        &[
            "check     alpha 1.0.0  up to date",
            "check     beta 1.0.0 -> 2.0.0  update available",
            "checked   2 managed plugins: 1 update available, 1 up to date, 0 failed",
        ],
    );
    assert!(
        !text.contains("download  "),
        "check keeps no download output: {text}"
    );
    assert!(!text.contains("refused"), "{text}");
    assert_eq!(
        h.config_snapshot(),
        before,
        "--check changed the config dir"
    );
    assert_eq!(h.curl_calls(), 1, "only the URL plugin is fetched");
    assert_clean_temp(h, "after check all");

    // One id: only that plugin is checked (a URL check fetches only it).
    h.clear_marker();
    let one = h.update(&["beta", "--check"]);
    ok(&one, "check beta");
    let text = stdout(&one);
    assert!(
        text.contains("check     beta 1.0.0 -> 2.0.0  update available"),
        "{text}"
    );
    assert!(!text.contains("check     alpha"), "{text}");
    assert!(
        text.contains("checked   1 managed plugin: 1 update available, 0 up to date, 0 failed"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(h, "after check beta");

    // A local recorded package: overwrite the file at the recorded path with
    // alpha v2; the check reads it, finds the newer version, and leaves
    // everything untouched.
    std::fs::copy(&fixture.alpha_v2, &fixture.alpha_v1).unwrap();
    let before_after_overwrite = h.config_snapshot();
    h.clear_marker();
    let local = h.update(&["alpha", "--check"]);
    ok(&local, "check alpha local update");
    let text = stdout(&local);
    assert!(
        text.contains("check     alpha 1.0.0 -> 2.0.0  update available"),
        "{text}"
    );
    assert!(
        text.contains("checked   1 managed plugin: 1 update available, 0 up to date, 0 failed"),
        "{text}"
    );
    assert_eq!(
        h.config_snapshot(),
        before_after_overwrite,
        "--check wrote to the config dir"
    );
    assert_eq!(h.curl_calls(), 0, "a local source never runs curl");
    assert_clean_temp(h, "after local check");

    // The installed files and registry bytes are exactly what they were.
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    let alpha = registry.get("alpha").unwrap();
    assert_eq!(alpha.version, "1.0.0");
    assert_eq!(alpha.source, p(&fixture.alpha_v1));
    assert_eq!(
        std::fs::read(h.root().join("alpha").join("dist").join("alpha.wasm")).unwrap(),
        b"alpha component v1"
    );

    // URL candidate equal to the installed version -> up to date, exit 0.
    h.serve("beta.lfp", &fixture.beta_v1);
    h.clear_marker();
    let equal = h.update(&["beta", "--check"]);
    ok(&equal, "check equal URL candidate");
    let text = stdout(&equal);
    assert!(text.contains("check     beta 1.0.0  up to date"), "{text}");
    assert_eq!(h.config_snapshot(), before_after_overwrite);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(h, "after equal check");

    // URL candidate older than the installed version: no downgrade is
    // offered, so it is reported up to date (exit 0), still without writes.
    let beta_old = pack(h, "beta", "0.9.0", b"beta component v0.9");
    h.serve("beta.lfp", &beta_old);
    h.clear_marker();
    let older = h.update(&["beta", "--check"]);
    ok(&older, "check older URL candidate");
    let text = stdout(&older);
    assert!(text.contains("check     beta 1.0.0  up to date"), "{text}");
    assert!(!text.contains("update available"), "{text}");
    assert_eq!(h.config_snapshot(), before_after_overwrite);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(h, "after older check");
}

#[test]
fn update_check_honours_from_and_require_signature_without_writing() {
    let h = Harness::new("check-from-signed");
    let (private, public) = keygen(&h, "publisher");
    let v1 = pack_plugin(&h, "linecount", "1.0.0", b"signed v1", Some(&private));
    let v2 = pack_plugin(&h, "linecount", "2.0.0", b"signed v2", Some(&private));
    let v3 = pack_plugin(&h, "linecount", "3.0.0", b"signed v3", Some(&private));
    let trusted_key = nohrs_plugin_package::PublicKey::from_file(&public).unwrap();
    let fingerprint = trusted_key.fingerprint();
    // Install the signed v1 without trusting the key: allowed by default, and
    // recorded as untrusted.
    ok(&h.install(p(&v1), &[]), "install signed v1 untrusted");
    let before = h.config_snapshot();
    assert_eq!(
        InstalledRegistry::load(&h.root())
            .unwrap()
            .get("linecount")
            .unwrap()
            .signature,
        InstalledSignature::Untrusted
    );

    // A signed candidate with intact signature verifies; without
    // --require-signature trust does not matter, so v2 is an available update.
    let plain = h.update(&["linecount", "--check", "--from", p(&v2)]);
    ok(&plain, "check --from signed v2");
    let text = stdout(&plain);
    assert!(
        text.contains("check     linecount 1.0.0 -> 2.0.0  update available"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_eq!(h.curl_calls(), 0);

    // Under --require-signature an untrusted key makes the candidate fail the
    // check; the row explains why and the exit code is 1.
    let untrusted = h.update(&[
        "linecount",
        "--check",
        "--from",
        p(&v2),
        "--require-signature",
    ]);
    assert_exit(&untrusted, 1, "check --require-signature without trust");
    let text = stdout(&untrusted);
    assert!(
        text.contains("check     linecount 1.0.0  cannot check:"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "the publisher key {fingerprint} is not trusted (--require-signature)"
        )),
        "{text}"
    );
    assert!(
        text.contains("checked   1 managed plugin: 0 updates available, 0 up to date, 1 failed"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_clean_temp(&h, "after untrusted check");

    // Trusting the key for this check (--trusted-key, never persisted) makes
    // the same signed candidate an available update again.
    let trusted = h.update(&[
        "linecount",
        "--check",
        "--from",
        p(&v2),
        "--require-signature",
        "--trusted-key",
        p(&public),
    ]);
    ok(&trusted, "check --from signed v2 with trusted key");
    let text = stdout(&trusted);
    assert!(
        text.contains("check     linecount 1.0.0 -> 2.0.0  update available"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert!(!trusted_keys_path(&h.config).exists());
    assert_eq!(h.curl_calls(), 0);

    // `--from <https URL>` is downloaded to a temporary file, verified,
    // compared and deleted; nothing is written anywhere.
    let from_url = "https://example.invalid/other/linecount-3.0.0.lfp";
    h.serve("linecount-3.0.0.lfp", &v3);
    h.clear_marker();
    let from_url_check = h.update(&[
        "linecount",
        "--check",
        "--from",
        from_url,
        "--require-signature",
        "--trusted-key",
        p(&public),
    ]);
    ok(&from_url_check, "check --from https URL");
    let text = stdout(&from_url_check);
    assert!(
        text.contains("check     linecount 1.0.0 -> 3.0.0  update available"),
        "{text}"
    );
    assert!(
        !text.contains("download  "),
        "check prints no download line: {text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(&h, "after --from URL check");
    // The checks really only compared: v1 is still installed.
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    assert_eq!(registry.get("linecount").unwrap().version, "1.0.0");
    assert!(registry.get("linecount").unwrap().previous.is_none());
}

#[test]
fn update_check_failures_are_reported_per_plugin_exit_one_and_change_nothing() {
    let fixture = check_fixture("check-failures");
    let h = &fixture.harness;
    let before = h.config_snapshot();

    // 1. Tampered local candidate: checksums are verified before the version
    // is trusted, so the check fails with the package's own error.
    let tampered = h.dir.join("beta-tampered.lfp");
    tampered_copy(&fixture.beta_v2, &tampered);
    let bad = h.update(&["beta", "--check", "--from", p(&tampered)]);
    assert_exit(&bad, 1, "check tampered --from");
    let text = stdout(&bad);
    assert!(
        text.contains("check     beta 1.0.0  cannot check: checksum mismatch for component.wasm"),
        "{text}"
    );
    assert!(
        text.contains("checked   1 managed plugin: 0 updates available, 0 up to date, 1 failed"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_clean_temp(h, "after tampered check");

    // 2. A tampered URL download fails the same way (the recorded URL serves
    // the tampered bytes for this check) and nothing is installed.
    h.serve("beta.lfp", &tampered);
    h.clear_marker();
    let bad_url = h.update(&["beta", "--check"]);
    assert_exit(&bad_url, 1, "check tampered URL source");
    let text = stdout(&bad_url);
    assert!(
        text.contains("check     beta 1.0.0  cannot check: checksum mismatch for component.wasm"),
        "{text}"
    );
    assert!(!text.contains("download  "), "{text}");
    assert_eq!(h.config_snapshot(), before);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(h, "after tampered URL check");

    // 3. Network/HTTP failure from the fake curl shim: the cannot-check reason
    // carries curl's exit status and stderr, and the temp file is not kept.
    h.unserve("beta.lfp");
    h.clear_marker();
    let missing = h.update(&["beta", "--check"]);
    assert_exit(&missing, 1, "check URL with 404");
    let text = stdout(&missing);
    assert!(
        text.contains(&format!(
            "check     beta 1.0.0  cannot check: download failed for {}: curl exited with status 22",
            fixture.beta_url
        )),
        "{text}"
    );
    assert!(
        text.contains("The requested URL returned error: 404"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before);
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(h, "after 404 check");

    // 4. Checking everything with a mix of success and failure: both rows,
    // a summary, exit 1. Make alpha's recorded local package v2 so it has an
    // update available, while beta's URL still 404s.
    std::fs::copy(&fixture.alpha_v2, &fixture.alpha_v1).unwrap();
    let before_mixed = h.config_snapshot();
    let mixed = h.update(&["--check"]);
    assert_exit(&mixed, 1, "mixed check all");
    let text = stdout(&mixed);
    assert_in_order(
        &text,
        &[
            "check     alpha 1.0.0 -> 2.0.0  update available",
            "check     beta 1.0.0  cannot check: download failed for https://example.invalid/releases/beta.lfp",
            "checked   2 managed plugins: 1 update available, 0 up to date, 1 failed",
        ],
    );
    assert_eq!(h.config_snapshot(), before_mixed);
    assert_clean_temp(h, "after mixed check");

    // 5. A recorded local source that no longer exists is a failed check.
    let gone = h.dir.join("gone").join("alpha-1.0.0.lfp");
    h.rewrite_source("alpha", &format!("settings:{}", gone.display()));
    let before_missing = h.config_snapshot();
    let missing_source = h.update(&["alpha", "--check"]);
    assert_exit(&missing_source, 1, "check missing recorded local source");
    let text = stdout(&missing_source);
    assert!(
        text.contains(
            "check     alpha 1.0.0  cannot check: cannot update from the recorded source"
        ),
        "{text}"
    );
    assert!(
        text.contains("is not a local .lfp file that exists"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before_missing);
    assert_clean_temp(h, "after missing local source check");

    // 6. `--check --from` needs a plugin id; an unknown id is refused; both
    // exit 1 without reading/writing anything or running curl.
    h.clear_marker();
    let before_refusals = h.config_snapshot();
    let from_without_id = h.update(&["--check", "--from", p(&fixture.alpha_v2)]);
    assert_exit(&from_without_id, 1, "check --from without id");
    let text = stdout(&from_without_id);
    assert!(
        text.contains("refused   `--check --from <FILE_OR_URL>` needs a plugin id"),
        "{text}"
    );
    let unknown = h.update(&["nosuch", "--check"]);
    assert_exit(&unknown, 1, "check unknown id");
    let text = stdout(&unknown);
    assert!(
        text.contains("refused   nosuch is not a managed plugin installed from a .lfp"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before_refusals);
    assert_eq!(h.curl_calls(), 0);
    assert_clean_temp(h, "after refused checks");

    // 7. `--check` on an empty registry: nothing selected, exit 0, no rows,
    // and the missing config directory is not created.
    let empty = Harness::new("check-empty");
    let checked = empty.update(&["--check"]);
    ok(&checked, "check with no managed plugins");
    let text = stdout(&checked);
    assert!(text.contains("check     (no managed plugins)"), "{text}");
    assert!(
        text.contains("checked   0 managed plugins: 0 updates available, 0 up to date, 0 failed"),
        "{text}"
    );
    assert!(
        !empty.config.exists(),
        "checking nothing must not create the config dir"
    );
    assert_eq!(empty.curl_calls(), 0);
    assert_clean_temp(&empty, "after empty check");
}

// ---------------------------------------------------------------------------
// Repository list commands
// ---------------------------------------------------------------------------

#[test]
fn repo_add_list_remove_validates_names_and_sources_and_writes_the_list_atomically() {
    let h = Harness::new("repo-list");
    let repo_dir = h.dir.join("local-repo");
    write_index(&repo_dir, &[]);
    let repo_index = repo_dir.join("index.toml");
    let list_path = h.config.join("plugins").join("repositories.toml");

    // A missing list is empty; `repo list` reports it without creating a file.
    let listed = h.repo(&["list"]);
    ok(&listed, "list with no file");
    let text = stdout(&listed);
    assert!(
        text.contains(&format!("file      {}", list_path.display())),
        "{text}"
    );
    assert!(text.contains("count     0"), "{text}");
    assert!(text.contains("repos     (none)"), "{text}");
    assert!(
        !h.config.exists(),
        "repo list must not create the config dir"
    );

    // Add from a directory: stored as the absolute index.toml path.
    let added = h.repo(&["add", "local", p(&repo_dir)]);
    ok(&added, "repo add local");
    let text = stdout(&added);
    assert!(
        text.contains(&format!(
            "added     repository local -> {}",
            repo_index.display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("file      {}", list_path.display())),
        "{text}"
    );
    let saved = std::fs::read_to_string(&list_path).unwrap();
    assert!(saved.contains("[[repo]]"), "{saved}");
    assert!(saved.contains("name = \"local\""), "{saved}");
    assert!(
        saved.contains(&format!("source = '{}'", repo_index.display()))
            || saved.contains(&format!(
                "source = \"{}\"",
                repo_index.to_string_lossy().replace('\\', "\\\\")
            )),
        "{saved}"
    );
    // Only the list file is written; no install root or cache appears.
    let mut plugins_entries: Vec<String> = std::fs::read_dir(list_path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    plugins_entries.sort();
    assert_eq!(
        plugins_entries,
        ["repositories.toml"],
        "no temp/install files beside the list"
    );

    // Duplicate name (even with another source): refused; the old entry and
    // the file bytes are untouched.
    let before_duplicate = snapshot(&h.config);
    let other_dir = h.dir.join("other-repo");
    write_index(&other_dir, &[]);
    let duplicate = h.repo(&["add", "local", p(&other_dir)]);
    assert_exit(&duplicate, 1, "duplicate repo add");
    let text = stdout(&duplicate);
    assert!(
        text.contains("refused   repository \"local\" is already configured"),
        "{text}"
    );
    assert!(
        text.contains("remove it first with `noh plugin repo remove local`"),
        "{text}"
    );
    assert_eq!(snapshot(&h.config), before_duplicate);

    // Invalid names are refused before anything is fetched or written.
    let long_name = "a".repeat(33);
    for bad_name in ["bad name", "bad.name", "bad/name", long_name.as_str()] {
        let output = h.repo(&["add", bad_name, "https://example.invalid/index.toml"]);
        assert_exit(&output, 1, &format!("repo add {bad_name:?}"));
        let text = stdout(&output);
        assert!(
            text.contains("refused   invalid repository name"),
            "{bad_name}: {text}"
        );
        assert_eq!(snapshot(&h.config), before_duplicate);
    }
    assert_eq!(h.curl_calls(), 0, "adding a repository never fetches it");

    // https source: stored as typed, not fetched.
    let added_web = h.repo(&["add", "web", "https://example.invalid/plugins/index.toml"]);
    ok(&added_web, "repo add web");
    assert_eq!(h.curl_calls(), 0, "repo add does not fetch the index");
    // Non-https URL, missing local source and empty source are refused.
    let before_bad_sources = snapshot(&h.config);
    for (name, source, expected) in [
        (
            "badhttp",
            "http://example.invalid/index.toml",
            "only https:// URLs are supported for remote downloads",
        ),
        (
            "badftp",
            "ftp://example.invalid/index.toml",
            "only https:// URLs are supported for remote downloads",
        ),
        (
            "badfile",
            "file:///D:/index.toml",
            "only https:// URLs are supported for remote downloads",
        ),
        (
            "missing",
            "target/verify/definitely-not-an-index.toml",
            "is not an index.toml file or a directory containing index.toml",
        ),
        ("emptydir", "   ", "the repository source is empty"),
    ] {
        let output = h.repo(&["add", name, source]);
        assert_exit(&output, 1, &format!("repo add {name}"));
        let text = stdout(&output);
        assert!(
            text.starts_with("refused   ") && text.contains(expected),
            "repo add {name}: expected {expected:?} in:\n{text}"
        );
        assert_eq!(
            snapshot(&h.config),
            before_bad_sources,
            "{name}: file changed"
        );
    }
    assert_eq!(h.curl_calls(), 0);

    // Both repositories are listed in order.
    let listed = h.repo(&["list"]);
    ok(&listed, "repo list with two entries");
    let text = stdout(&listed);
    assert!(text.contains("count     2"), "{text}");
    assert!(
        text.contains(&format!("repo      local  {}", repo_index.display())),
        "{text}"
    );
    assert!(
        text.contains("repo      web  https://example.invalid/plugins/index.toml"),
        "{text}"
    );

    // Remove one; the other stays. Removing an unknown name is refused and
    // says which names exist.
    let removed = h.repo(&["remove", "local"]);
    ok(&removed, "repo remove local");
    let text = stdout(&removed);
    assert!(
        text.contains(&format!(
            "removed   repository local ({})",
            repo_index.display()
        )),
        "{text}"
    );
    let again = h.repo(&["remove", "local"]);
    assert_exit(&again, 1, "remove missing repo");
    assert!(
        stdout(&again).contains("refused   repository \"local\" is not configured (known: web)"),
        "{}",
        stdout(&again)
    );
    let listed = h.repo(&["list"]);
    ok(&listed, "repo list after remove");
    let text = stdout(&listed);
    assert!(text.contains("count     1"), "{text}");
    assert!(
        text.contains("repo      web  https://example.invalid/plugins/index.toml"),
        "{text}"
    );
    assert!(!text.contains("repo      local"), "{text}");

    // Adding the same name again is allowed once it was removed, and the
    // source may be the index file itself as well as its directory.
    let readded = h.repo(&["add", "local", p(&repo_index)]);
    ok(&readded, "repo add local from index file");
    assert!(stdout(&readded).contains(&format!("repository local -> {}", repo_index.display())));
    // No temporary files remain beside the list after several saves.
    let mut plugins_entries: Vec<String> = std::fs::read_dir(list_path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    plugins_entries.sort();
    assert_eq!(plugins_entries, ["repositories.toml"]);
    assert_clean_temp(&h, "after repository list commands");
}

#[test]
fn a_broken_repository_list_is_refused_rather_than_treated_as_empty() {
    let h = Harness::new("repo-broken");
    let list_path = h.config.join("plugins").join("repositories.toml");
    std::fs::create_dir_all(list_path.parent().unwrap()).unwrap();
    let cases = [
        ("repo = [\n", "is malformed"),
        (
            "[[repo]]\nname = \"a\"\nsource = \"relative/index.toml\"\n",
            "is invalid",
        ),
        (
            "[[repo]]\nname = \"a\"\nsource = \"http://example.invalid/index.toml\"\n",
            "only https:// URLs are supported",
        ),
        (
            "[[repo]]\nname = \"a\"\nsource = \"https://example.invalid/index.toml\"\n\n[[repo]]\nname = \"a\"\nsource = \"https://other.invalid/index.toml\"\n",
            "listed more than once",
        ),
    ];
    for (text, expected) in cases {
        std::fs::write(&list_path, text).unwrap();
        let before = snapshot(&h.config);
        for (what, output) in [
            ("list", h.repo(&["list"])),
            (
                "add",
                h.repo(&["add", "new", "https://example.invalid/index.toml"]),
            ),
            ("remove", h.repo(&["remove", "a"])),
            ("search", h.search(&[])),
            ("refresh", h.repo(&["refresh"])),
        ] {
            assert_exit(&output, 1, &format!("{what} with broken list"));
            let rendered = stdout(&output);
            assert!(
                rendered.contains("refused   repositories file") && rendered.contains(expected),
                "{what}: expected {expected:?} in:\n{rendered}"
            );
        }
        assert_eq!(snapshot(&h.config), before, "a broken list was rewritten");
        assert_eq!(h.curl_calls(), 0);
    }
    // Search/refresh with a valid but empty list: search refuses (nothing to
    // search), refresh reports no repositories and exits 0.
    std::fs::write(&list_path, "").unwrap();
    let search = h.search(&[]);
    assert_exit(&search, 1, "search with no repositories");
    assert!(
        stdout(&search).contains("refused   no repositories are configured"),
        "{}",
        stdout(&search)
    );
    let refresh = h.repo(&["refresh"]);
    ok(&refresh, "repo refresh with no repositories");
    assert!(
        stdout(&refresh).contains("repos     (none)"),
        "{}",
        stdout(&refresh)
    );
    let refresh_named = h.repo(&["refresh", "nope"]);
    assert_exit(&refresh_named, 1, "repo refresh unknown name");
    assert!(
        stdout(&refresh_named).contains("refused   repository \"nope\" is not configured"),
        "{}",
        stdout(&refresh_named)
    );
}

// ---------------------------------------------------------------------------
// Search and local repositories
// ---------------------------------------------------------------------------

/// Builds two local repositories: `first` lists `linecount` 0.2.0 and
/// `hexdump` 0.1.0, `second` lists `linecount` 0.3.0.
fn search_fixture(h: &Harness) -> (PathBuf, PathBuf) {
    let first = h.dir.join("first-repo");
    let second = h.dir.join("second-repo");
    write_index(
        &first,
        &[
            IndexEntry {
                id: "linecount",
                name: "Line Count",
                version: "0.2.0",
                description: "Counts lines of text files",
                sha256: None,
                url: "packages/linecount-0.2.0.lfp",
            },
            IndexEntry {
                id: "hexdump",
                name: "Hex Dump",
                version: "0.1.0",
                description: "Shows bytes as hex",
                sha256: None,
                url: "packages/hexdump-0.1.0.lfp",
            },
        ],
    );
    write_index(
        &second,
        &[IndexEntry {
            id: "linecount",
            name: "Line Count Next",
            version: "0.3.0",
            description: "Faster counting for big files",
            sha256: None,
            url: "packages/linecount-0.3.0.lfp",
        }],
    );
    (first, second)
}

#[test]
fn search_filters_repositories_and_reports_per_repo_errors() {
    let h = Harness::new("search");
    let (first, second) = search_fixture(&h);
    ok(&h.repo(&["add", "first", p(&first)]), "add first");
    ok(&h.repo(&["add", "second", p(&second)]), "add second");
    let before = h.config_snapshot();
    h.clear_marker();

    // No query: every entry from every repository, annotated with its repo.
    let all = h.search(&[]);
    ok(&all, "search all");
    let text = stdout(&all);
    assert_in_order(
        &text,
        &[
            &format!("repo      first  {}", first.join("index.toml").display()),
            "plugin    linecount 0.2.0  Line Count  Counts lines of text files  (repo first)",
            "plugin    hexdump 0.1.0  Hex Dump  Shows bytes as hex  (repo first)",
            &format!("repo      second  {}", second.join("index.toml").display()),
            "plugin    linecount 0.3.0  Line Count Next  Faster counting for big files  (repo second)",
        ],
    );
    assert!(!text.contains("error     repo"), "{text}");

    // Query terms are case-insensitive and all must match across id, name and
    // description; the same id may appear from two repositories.
    let lower = h.search(&["line count"]);
    ok(&lower, "search line count");
    let text = stdout(&lower);
    assert!(
        text.contains("plugin    linecount 0.2.0  Line Count"),
        "{text}"
    );
    assert!(
        text.contains("plugin    linecount 0.3.0  Line Count Next"),
        "{text}"
    );
    assert!(!text.contains("hexdump"), "{text}");
    let mixed = h.search(&["HEX Bytes"]);
    ok(&mixed, "search HEX Bytes");
    let text = stdout(&mixed);
    assert!(
        text.contains("plugin    hexdump 0.1.0  Hex Dump  Shows bytes as hex  (repo first)"),
        "{text}"
    );
    assert!(!text.contains("linecount"), "{text}");
    let description = h.search(&["counts"]);
    ok(&description, "search counts");
    let text = stdout(&description);
    assert!(
        text.contains("plugin    linecount 0.2.0  Line Count"),
        "{text}"
    );
    assert!(!text.contains("0.3.0"), "{text}");
    let name = h.search(&["FAST"]);
    ok(&name, "search FAST");
    let text = stdout(&name);
    assert!(text.contains("plugin    linecount 0.3.0  Line Count Next  Faster counting for big files  (repo second)"), "{text}");
    assert!(!text.contains("0.2.0"), "{text}");

    // No match: exit 0 with a clear line when at least one repository loaded.
    let none = h.search(&["zzz-no-such-plugin"]);
    ok(&none, "search no match");
    let text = stdout(&none);
    assert!(text.contains("plugins   (no matches)"), "{text}");
    assert!(!text.contains("plugin    "), "{text}");

    // `--repo` restricts the search; an unknown name is refused.
    let only_second = h.search(&["line", "--repo", "second"]);
    ok(&only_second, "search --repo second");
    let text = stdout(&only_second);
    assert!(
        text.contains("plugin    linecount 0.3.0  Line Count Next"),
        "{text}"
    );
    assert!(!text.contains("(repo first)"), "{text}");
    assert!(!text.contains("hexdump"), "{text}");
    let unknown = h.search(&["line", "--repo", "nope"]);
    assert_exit(&unknown, 1, "search unknown repo");
    assert!(
        stdout(&unknown)
            .contains("refused   repository \"nope\" is not configured (known: first, second)"),
        "{}",
        stdout(&unknown)
    );

    // Search never runs curl for local repositories, never writes, and never
    // leaves temp files.
    assert_eq!(h.curl_calls(), 0);
    assert_eq!(h.config_snapshot(), before, "search changed the config dir");
    assert_clean_temp(&h, "after local searches");

    // A repository whose index cannot be fetched reports an error for that
    // repo: alone it exits 1, alongside usable repos it exits 0 and still
    // lists the others.
    ok(
        &h.repo(&["add", "dead", "https://example.invalid/repo/missing.toml"]),
        "add dead repo",
    );
    let before_dead = h.config_snapshot();
    let dead_only = h.search(&["line", "--repo", "dead"]);
    assert_exit(&dead_only, 1, "search dead repo only");
    let text = stdout(&dead_only);
    assert!(
        text.contains("error     repo dead: download failed for https://example.invalid/repo/missing.toml: curl exited with status 22"),
        "{text}"
    );
    assert!(text.contains("404"), "{text}");
    assert_eq!(h.curl_calls(), 1);
    assert_clean_temp(&h, "after dead repo search");

    h.clear_marker();
    let mixed = h.search(&["line"]);
    ok(&mixed, "search with one dead repo");
    let text = stdout(&mixed);
    assert_in_order(
        &text,
        &[
            &format!("repo      first  {}", first.join("index.toml").display()),
            "plugin    linecount 0.2.0  Line Count",
            &format!("repo      second  {}", second.join("index.toml").display()),
            "plugin    linecount 0.3.0  Line Count Next",
            "error     repo dead: download failed for https://example.invalid/repo/missing.toml",
        ],
    );
    assert_eq!(h.curl_calls(), 1, "only the dead repo runs curl");
    assert_eq!(h.config_snapshot(), before_dead);
    assert_clean_temp(&h, "after mixed search");

    // `repo refresh` validates indexes: it reports the entry count for usable
    // repositories, errors for a dead one, and exits 1 if any failed.
    let refresh_all = h.repo(&["refresh"]);
    assert_exit(&refresh_all, 1, "refresh with dead repo");
    let text = stdout(&refresh_all);
    assert!(
        text.contains(&format!(
            "repo      first  2 entries  {}",
            first.join("index.toml").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "repo      second  1 entry  {}",
            second.join("index.toml").display()
        )),
        "{text}"
    );
    assert!(
        text.contains("error     repo dead: download failed for"),
        "{text}"
    );
    assert_eq!(
        h.config_snapshot(),
        before_dead,
        "refresh changed the config dir"
    );
    assert_clean_temp(&h, "after refresh");

    let refresh_one = h.repo(&["refresh", "second"]);
    ok(&refresh_one, "refresh second");
    assert!(
        stdout(&refresh_one).contains(&format!(
            "repo      second  1 entry  {}",
            second.join("index.toml").display()
        )),
        "{}",
        stdout(&refresh_one)
    );
    let refresh_unknown = h.repo(&["refresh", "nope"]);
    assert_exit(&refresh_unknown, 1, "refresh unknown");
    assert!(
        stdout(&refresh_unknown).contains("refused   repository \"nope\" is not configured"),
        "{}",
        stdout(&refresh_unknown)
    );
}

// ---------------------------------------------------------------------------
// install --repo
// ---------------------------------------------------------------------------

#[test]
fn install_from_a_local_repository_checks_sha256_and_records_the_package_path() {
    let h = Harness::new("repo-install-local");
    let linecount = pack(&h, "linecount", "0.2.0", b"linecount component v0.2");
    let nohash = pack(&h, "nohash", "0.1.0", b"nohash component");
    let badsha = pack(&h, "badsha", "0.1.0", b"badsha component");
    let repo = write_index(&h.repo_dir, &[]);
    let packages_dir = repo.join("packages");
    std::fs::create_dir_all(&packages_dir).unwrap();
    std::fs::copy(&linecount, packages_dir.join("linecount-0.2.0.lfp")).unwrap();
    std::fs::copy(&nohash, packages_dir.join("nohash-0.1.0.lfp")).unwrap();
    std::fs::copy(&badsha, packages_dir.join("badsha-0.1.0.lfp")).unwrap();
    std::fs::write(
        repo.join("index.toml"),
        index_toml(&[
            IndexEntry {
                id: "linecount",
                name: "Line Count",
                version: "0.2.0",
                description: "Counts lines",
                sha256: Some(&sha256_file(&linecount).unwrap()),
                url: "packages/linecount-0.2.0.lfp",
            },
            IndexEntry {
                id: "nohash",
                name: "No Hash",
                version: "0.1.0",
                description: "No sha256 listed",
                sha256: None,
                url: "packages/nohash-0.1.0.lfp",
            },
            IndexEntry {
                id: "badsha",
                name: "Bad Hash",
                version: "0.1.0",
                description: "Mismatched sha256",
                sha256: Some("0000000000000000000000000000000000000000000000000000000000000000"),
                url: "packages/badsha-0.1.0.lfp",
            },
            IndexEntry {
                id: "ghost",
                name: "Ghost",
                version: "0.1.0",
                description: "Missing package file",
                sha256: None,
                url: "packages/ghost-0.1.0.lfp",
            },
        ]),
    )
    .unwrap();
    ok(&h.repo(&["add", "local", p(&repo)]), "repo add local");
    let index_path = repo.join("index.toml");
    let package_path = packages_dir.join("linecount-0.2.0.lfp");
    let package_sha = sha256_file(&package_path).unwrap();
    let root = h.root();
    let before_install = h.config_snapshot();

    // Entry with a matching sha256: verified before unpacking, installed from
    // the local package file, registry source is the absolute package path.
    let installed = h.install("linecount", &["--repo", "local"]);
    ok(&installed, "install linecount --repo local");
    let text = stdout(&installed);
    assert_in_order(
        &text,
        &[
            &format!("repo      local {}", index_path.display()),
            &format!("entry     linecount 0.2.0  {}", package_path.display()),
            &format!("sha256    {package_sha} (matches repository index)"),
            &format!("package   {}", package_path.display()),
            "plugin    linecount 0.2.0 (api 0.2; kinds: content)",
            &format!(
                "installed linecount 0.2.0 -> {}",
                root.join("linecount").display()
            ),
        ],
    );
    assert!(
        !text.contains("download  "),
        "local repo package is not downloaded: {text}"
    );
    assert_eq!(h.curl_calls(), 0);
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.version, "0.2.0");
    assert_eq!(
        record.source,
        p(&package_path),
        "source is the package path, not the index"
    );
    assert_eq!(record.sha256, package_sha);
    assert_eq!(
        std::fs::read(root.join("linecount").join("dist").join("linecount.wasm")).unwrap(),
        b"linecount component v0.2"
    );
    assert_clean_temp(&h, "after local repo install");

    // Entry without a sha256: a warning, then the normal package checks; the
    // registry records the actual package hash.
    let nohash_install = h.install("nohash", &["--repo", "local"]);
    ok(&nohash_install, "install nohash --repo local");
    let text = stdout(&nohash_install);
    assert!(
        text.contains("warning   the repository index lists no sha256 for nohash; the package's own checksums and signature are still verified"),
        "{text}"
    );
    assert!(
        !text.contains("sha256    "),
        "no index sha256 line without a listed hash: {text}"
    );
    let registry = InstalledRegistry::load(&root).unwrap();
    let record = registry.get("nohash").unwrap();
    assert_eq!(record.source, p(&packages_dir.join("nohash-0.1.0.lfp")));
    assert_eq!(
        record.sha256,
        sha256_file(&packages_dir.join("nohash-0.1.0.lfp")).unwrap()
    );

    // Index sha256 mismatch: refused before package verification/unpacking;
    // nothing installed or registered, no staging folder, no temp files.
    let before_badsha = h.config_snapshot();
    let mismatch = h.install("badsha", &["--repo", "local"]);
    assert_exit(&mismatch, 1, "install badsha --repo local");
    let text = stdout(&mismatch);
    assert!(
        text.contains("refused   the package for \"badsha\" from repository \"local\" does not match the sha256 recorded in the index: expected 0000000000000000000000000000000000000000000000000000000000000000, got "),
        "{text}"
    );
    assert!(text.contains("nothing was installed"), "{text}");
    assert!(!text.contains("installed "), "{text}");
    assert!(!text.contains("plugin    badsha"), "{text}");
    assert_eq!(
        h.config_snapshot(),
        before_badsha,
        "a sha256 mismatch changed the config dir"
    );
    assert!(!root.join("badsha").exists());
    let mut root_entries: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    root_entries.sort();
    assert_eq!(root_entries, ["installed.toml", "linecount", "nohash"]);
    assert_clean_temp(&h, "after sha256 mismatch");

    // Missing entry and missing package file are clear refusals that write
    // nothing.
    let before_missing = h.config_snapshot();
    let absent = h.install("nosuch", &["--repo", "local"]);
    assert_exit(&absent, 1, "install missing entry");
    let text = stdout(&absent);
    assert!(
        text.contains(&format!(
            "refused   plugin \"nosuch\" is not in repository \"local\" ({}); available: linecount, nohash, badsha, ghost",
            index_path.display()
        )),
        "{text}"
    );
    let ghost = h.install("ghost", &["--repo", "local"]);
    assert_exit(&ghost, 1, "install ghost entry");
    let text = stdout(&ghost);
    assert!(
        text.contains(&format!(
            "refused   the package for \"ghost\" in repository \"local\" is missing: {} (resolved from \"packages/ghost-0.1.0.lfp\")",
            packages_dir.join("ghost-0.1.0.lfp").display()
        )),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before_missing);
    assert_eq!(h.curl_calls(), 0);
    assert_clean_temp(&h, "after entry refusals");

    // Unknown repository, and a package path/URL passed together with
    // --repo, are refused without fetching anything.
    let unknown_repo = h.install("linecount", &["--repo", "nope"]);
    assert_exit(&unknown_repo, 1, "install --repo nope");
    assert!(
        stdout(&unknown_repo)
            .contains("refused   repository \"nope\" is not configured (known: local)"),
        "{}",
        stdout(&unknown_repo)
    );
    let url_with_repo = h.install(
        "https://example.invalid/linecount.lfp",
        &["--repo", "local"],
    );
    assert_exit(&url_with_repo, 1, "install URL --repo local");
    let text = stdout(&url_with_repo);
    assert!(
        text.contains("refused   --repo local looks up a plugin by id in the repository; pass a plugin id (not a package path or URL)"),
        "{text}"
    );
    assert_eq!(h.config_snapshot(), before_missing);
    assert_eq!(h.curl_calls(), 0);

    // The first install's snapshot was before any install; the installs did
    // write (sanity check that snapshots are meaningful).
    assert_ne!(before_install, before_missing);
}

#[test]
fn install_from_a_local_index_can_point_at_an_absolute_https_package() {
    let h = Harness::new("repo-install-https-entry");
    let package = pack(&h, "remote", "1.0.0", b"remote component");
    let package_size = std::fs::metadata(&package).unwrap().len();
    let package_sha = sha256_file(&package).unwrap();
    let url = "https://example.invalid/releases/remote-1.0.0.lfp";
    h.serve("remote-1.0.0.lfp", &package);
    let repo = write_index(
        &h.repo_dir,
        &[IndexEntry {
            id: "remote",
            name: "Remote",
            version: "1.0.0",
            description: "Package URL in a local index",
            sha256: Some(&package_sha),
            url,
        }],
    );
    ok(&h.repo(&["add", "local", p(&repo)]), "repo add local");
    let index_path = repo.join("index.toml");

    let installed = h.install("remote", &["--repo", "local"]);
    ok(&installed, "install remote --repo local");
    let text = stdout(&installed);
    assert_in_order(
        &text,
        &[
            &format!("repo      local {}", index_path.display()),
            &format!("entry     remote 1.0.0  {url}"),
            &format!("download  {url} ({package_size} bytes)"),
            &format!("sha256    {package_sha} (matches repository index)"),
            &format!("package   {url}"),
            "plugin    remote 1.0.0 (api 0.2; kinds: content)",
            &format!(
                "installed remote 1.0.0 -> {}",
                h.root().join("remote").display()
            ),
        ],
    );
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    let record = registry.get("remote").unwrap();
    assert_eq!(
        record.source, url,
        "an https entry records the URL as source"
    );
    assert_eq!(record.sha256, package_sha);
    assert_eq!(
        std::fs::read(h.root().join("remote").join("dist").join("remote.wasm")).unwrap(),
        b"remote component"
    );
    assert_eq!(
        h.curl_calls(),
        1,
        "only the package is fetched; the index is local"
    );
    assert_clean_temp(&h, "after https-entry install");
}

#[test]
fn https_repository_index_is_fetched_for_refresh_search_and_install() {
    let h = Harness::new("repo-https");
    let package = pack(&h, "linecount", "0.2.0", b"remote repo component");
    let package_size = std::fs::metadata(&package).unwrap().len();
    let package_sha = sha256_file(&package).unwrap();
    let index_url = "https://example.invalid/repo/index.toml";
    let package_url = "https://example.invalid/repo/linecount-0.2.0.lfp";
    let bad_package = pack(&h, "badsha", "0.1.0", b"badsha component");
    h.serve("linecount-0.2.0.lfp", &package);
    h.serve("badsha-0.1.0.lfp", &bad_package);
    h.serve_bytes(
        "index.toml",
        index_toml(&[
            IndexEntry {
                id: "linecount",
                name: "Line Count",
                version: "0.2.0",
                description: "Counts lines of text files",
                sha256: Some(&package_sha),
                url: "linecount-0.2.0.lfp",
            },
            IndexEntry {
                id: "badsha",
                name: "Bad Hash",
                version: "0.1.0",
                description: "Wrong hash in the remote index",
                sha256: Some("1111111111111111111111111111111111111111111111111111111111111111"),
                url: "badsha-0.1.0.lfp",
            },
        ])
        .as_bytes(),
    );
    // A malformed remote index for the refresh failure path.
    h.serve_bytes("bad-index.toml", b"plugin = [");

    // `repo add` only stores and validates the URL; it does not fetch.
    let added = h.repo(&["add", "web", index_url]);
    ok(&added, "repo add web");
    assert_eq!(h.curl_calls(), 0, "repo add never fetches the index");
    let list_before = h.config_snapshot();

    // `repo refresh web`: downloads and parses the index to a temp file,
    // checks that relative entry URLs resolve, prints the entry count, and
    // deletes the download; the repository list is not rewritten.
    let refreshed = h.repo(&["refresh", "web"]);
    ok(&refreshed, "repo refresh web");
    let text = stdout(&refreshed);
    assert!(
        text.contains(&format!("repo      web  2 entries  {index_url}")),
        "{text}"
    );
    assert_eq!(h.curl_calls(), 1);
    assert_eq!(
        h.config_snapshot(),
        list_before,
        "refresh rewrote the repository list"
    );
    assert_clean_temp(&h, "after https refresh");

    // Search over the https index lists its entries.
    h.clear_marker();
    let searched = h.search(&["counts", "--repo", "web"]);
    ok(&searched, "search web");
    let text = stdout(&searched);
    assert!(
        text.contains(&format!("repo      web  {index_url}")),
        "{text}"
    );
    assert!(
        text.contains(
            "plugin    linecount 0.2.0  Line Count  Counts lines of text files  (repo web)"
        ),
        "{text}"
    );
    assert!(!text.contains("badsha"), "{text}");
    assert_eq!(h.curl_calls(), 1);
    assert_eq!(h.config_snapshot(), list_before);
    assert_clean_temp(&h, "after https search");

    // Install from the https index: index fetched, relative url resolved
    // against the index URL, package downloaded, index sha256 checked,
    // package verified and unpacked, registry source = the resolved URL.
    h.clear_marker();
    let installed = h.install("linecount", &["--repo", "web"]);
    ok(&installed, "install linecount --repo web");
    let text = stdout(&installed);
    assert_in_order(
        &text,
        &[
            &format!("repo      web {index_url}"),
            &format!("entry     linecount 0.2.0  {package_url}"),
            &format!("download  {package_url} ({package_size} bytes)"),
            &format!("sha256    {package_sha} (matches repository index)"),
            &format!("package   {package_url}"),
            "plugin    linecount 0.2.0 (api 0.2; kinds: content)",
            &format!(
                "installed linecount 0.2.0 -> {}",
                h.root().join("linecount").display()
            ),
        ],
    );
    assert_eq!(h.curl_calls(), 2, "index then package");
    let registry = InstalledRegistry::load(&h.root()).unwrap();
    let record = registry.get("linecount").unwrap();
    assert_eq!(record.source, package_url);
    assert_eq!(record.sha256, package_sha);
    assert_eq!(
        std::fs::read(
            h.root()
                .join("linecount")
                .join("dist")
                .join("linecount.wasm")
        )
        .unwrap(),
        b"remote repo component"
    );
    assert_clean_temp(&h, "after https repo install");

    // A mismatch against the sha256 in a remote index is refused before the
    // package is verified/unpacked; the temp index and package are gone.
    let before_badsha = h.config_snapshot();
    h.clear_marker();
    let mismatch = h.install("badsha", &["--repo", "web"]);
    assert_exit(&mismatch, 1, "install badsha --repo web");
    let text = stdout(&mismatch);
    assert!(
        text.contains("refused   the package for \"badsha\" from repository \"web\" does not match the sha256 recorded in the index: expected 1111111111111111111111111111111111111111111111111111111111111111, got "),
        "{text}"
    );
    assert!(text.contains("nothing was installed"), "{text}");
    assert!(!text.contains("installed "), "{text}");
    assert_eq!(h.curl_calls(), 2, "index then the mismatched package");
    assert_eq!(h.config_snapshot(), before_badsha);
    assert!(!h.root().join("badsha").exists());
    assert_clean_temp(&h, "after remote sha256 mismatch");

    // A malformed remote index: refresh and search/in install report the
    // source-aware parse error, exit 1, and leave no temp files.
    ok(
        &h.repo(&["add", "bad", "https://example.invalid/repo/bad-index.toml"]),
        "add bad",
    );
    let before_bad = h.config_snapshot();
    h.clear_marker();
    for what in ["refresh", "search", "install"] {
        let output = match what {
            "refresh" => h.repo(&["refresh", "bad"]),
            "search" => h.search(&["line", "--repo", "bad"]),
            _ => h.install("linecount", &["--repo", "bad"]),
        };
        assert_exit(&output, 1, &format!("{what} with malformed remote index"));
        let text = stdout(&output);
        assert!(
            text.contains(
                "repository index https://example.invalid/repo/bad-index.toml is malformed"
            ),
            "{what}: {text}"
        );
        assert_eq!(h.curl_calls(), 1, "{what}: one index fetch");
        h.clear_marker();
    }
    assert_eq!(
        h.config_snapshot(),
        before_bad,
        "failed remote-index commands wrote files"
    );
    assert_clean_temp(&h, "after malformed remote index");
}
