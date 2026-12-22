//! End-to-end checks of the P4 developer commands through the real `noh`
//! binary: `noh plugin new` scaffolds a plugin without touching the network
//! or the repository, `noh plugin dev` validates before registering,
//! and — when `plugins/linecount/dist/linecount.wasm` has been built — the
//! committed example is loaded through `nohrs-plugin-host` by
//! `noh plugin test` and reports the value of `Lines` for its sample file.
//!
//! The example's component is deliberately not committed (it is a build
//! product, ignored via `.gitignore`), so the `plugin test` case skips with a
//! note when the component has not been built in this checkout; run
//! `cargo run -p nohrs-cli -- plugin build plugins/linecount` first to
//! exercise it.

// These tests stage and inspect real files on disk through the CLI; there is
// no UI thread in a test binary to keep responsive.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The `noh` binary Cargo built for this integration test.
fn noh() -> Command {
    Command::new(env!("CARGO_BIN_EXE_noh"))
}

/// Run `noh` with `args` and return its output; panics with both streams on a
/// failure to start.
fn run(args: &[&str]) -> Output {
    noh().args(args).output().expect("noh could not be started")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The repository root: `crates/nohrs-cli/../..`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("the repository root exists")
}

#[test]
fn plugin_new_writes_a_buildable_looking_plugin_and_refuses_to_overwrite_it() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path();
    let output = noh()
        .args(["plugin", "new", "widget", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    assert!(
        output.status.success(),
        "noh plugin new failed: {}\n{}",
        stdout(&output),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = stdout(&output);
    let plugin = parent.join("widget");
    assert!(text.contains("created"), "{text}");
    assert!(text.contains(&plugin.display().to_string()), "{text}");
    assert!(text.contains("next      noh plugin build"), "{text}");

    for relative in [
        "plugin.toml",
        "Cargo.toml",
        "wit/lumafiles-plugin.wit",
        "wit/deps/io.wit",
        "wit/deps/clocks.wit",
        "wit/deps/sockets.wit",
        "src/lib.rs",
        "samples/hello.txt",
        "README.md",
        ".gitignore",
    ] {
        assert!(plugin.join(relative).is_file(), "{relative} is missing");
    }
    let manifest = std::fs::read_to_string(plugin.join("plugin.toml")).unwrap();
    assert!(manifest.contains("id = \"widget\""), "{manifest}");
    assert!(manifest.contains("api = \"0.2\""), "{manifest}");
    assert!(manifest.contains("kinds = [\"content\"]"), "{manifest}");
    let cargo = std::fs::read_to_string(plugin.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("crate-type = [\"cdylib\"]"), "{cargo}");
    assert!(cargo.contains("wit-bindgen = \"0.57\""), "{cargo}");
    assert!(cargo.contains("[workspace]"), "{cargo}");

    // A second run must not overwrite what the author has since changed.
    std::fs::write(plugin.join("plugin.toml"), "# edited by the author\n").unwrap();
    let again = noh()
        .args(["plugin", "new", "widget", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    assert!(!again.status.success(), "{}", stdout(&again));
    let again_text = stdout(&again);
    assert!(again_text.contains("already exists"), "{again_text}");
    assert!(again_text.contains("refusing to overwrite"), "{again_text}");
    assert_eq!(
        std::fs::read_to_string(plugin.join("plugin.toml")).unwrap(),
        "# edited by the author\n"
    );
}

#[test]
fn plugin_new_refuses_bad_names_and_the_kinds_without_a_template() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path();

    let bad = noh()
        .args(["plugin", "new", "Not-A-Name", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    assert!(!bad.status.success());
    assert!(
        stdout(&bad).contains("not a valid plugin name"),
        "{}",
        stdout(&bad)
    );
    assert!(std::fs::read_dir(parent).unwrap().next().is_none());

    // Viewer is a shipped template.
    let viewer = noh()
        .args(["plugin", "new", "widget", "--kind", "viewer", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    let text = stdout(&viewer);
    assert!(viewer.status.success(), "viewer scaffold failed:\n{text}");
    assert!(text.contains("rust viewer"), "{text}");
    let manifest = std::fs::read_to_string(parent.join("widget/plugin.toml")).unwrap();
    assert!(manifest.contains("kinds = [\"viewer\"]"), "{manifest}");

    // Filesystem is a shipped template too.
    let fs = noh()
        .args(["plugin", "new", "vfs", "--kind", "fs", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    let text = stdout(&fs);
    assert!(fs.status.success(), "fs scaffold failed:\n{text}");
    assert!(text.contains("rust fs"), "{text}");
    let manifest = std::fs::read_to_string(parent.join("vfs/plugin.toml")).unwrap();
    assert!(manifest.contains("kinds = [\"fs\"]"), "{manifest}");
}

#[test]
fn plugin_test_explains_how_to_get_a_component_when_none_is_built() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path();
    let created = noh()
        .args(["plugin", "new", "widget", "--dir"])
        .arg(parent)
        .output()
        .expect("noh could not be started");
    assert!(created.status.success(), "{}", stdout(&created));

    let tested = noh()
        .args(["plugin", "test", "--file", "samples/hello.txt", "--dir"])
        .arg(parent.join("widget"))
        .output()
        .expect("noh could not be started");
    assert!(!tested.status.success(), "{}", stdout(&tested));
    let text = stdout(&tested);
    assert!(text.contains("no component was produced"), "{text}");
    assert!(text.contains("noh plugin build"), "{text}");
    assert!(text.contains("--wasm"), "{text}");
}

#[test]
fn plugin_dev_refuses_a_kind_the_host_cannot_load_yet() {
    let dir = repo_root()
        .join("target")
        .join("verify")
        .join(format!("p4-dev-refuse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        "[plugin]\nid = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"fs\"]\n",
    )
    .unwrap();
    let output = run(&[
        "plugin",
        "dev",
        dir.to_str().unwrap(),
        "--plugins-file",
        dir.join("plugins.toml").to_str().unwrap(),
    ]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!output.status.success());
    let text = stdout(&output);
    assert!(text.contains("not a content or viewer plugin"), "{text}");
}

#[test]
fn plugin_test_runs_the_committed_linecount_example() {
    let root = repo_root();
    let plugin = root.join("plugins").join("linecount");
    let dist = plugin.join("dist").join("linecount.wasm");
    if !dist.is_file() {
        eprintln!(
            "skipping: {} has not been built in this checkout; run `cargo run -p nohrs-cli -- plugin build plugins/linecount`",
            dist.display()
        );
        return;
    }
    let sample = plugin.join("samples").join("hello.txt");
    let output = noh()
        .arg("plugin")
        .arg("test")
        .arg("--dir")
        .arg(&plugin)
        .arg("--file")
        .arg(&sample)
        .output()
        .expect("noh could not be started");
    let text = stdout(&output);
    assert!(
        output.status.success(),
        "noh plugin test failed:\n{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("plugin    linecount 0.1.0"), "{text}");
    assert!(
        text.contains("detect    EXT=\"TXT\" | EXT=\"MD\" | EXT=\"CSV\" | EXT=\"LOG\""),
        "{text}"
    );
    assert!(text.contains("fields    1"), "{text}");
    assert!(text.contains("field     0"), "{text}");
    assert!(text.contains("  name    Lines"), "{text}");
    assert!(text.contains("  kind    int64"), "{text}");
    assert!(text.contains("  units   (none)"), "{text}");
    assert!(text.contains("  choices (none)"), "{text}");
    assert!(text.contains("  flags   slow"), "{text}");
    assert!(text.contains("  sort    descending"), "{text}");
    assert!(text.contains("  value   5"), "{text}");
    // Scratch data lives under the plugin's target/verify, not a real profile.
    assert!(text.contains("p4-data"), "{text}");
    let scratch = plugin
        .join("target")
        .join("verify")
        .join("p4-data")
        .join("linecount");
    assert!(
        scratch.join("data").is_dir(),
        "{} was not created",
        scratch.display()
    );
    assert!(
        scratch.join("cache").is_dir(),
        "{} was not created",
        scratch.display()
    );

    // Another file goes through the same path and counts its own lines.
    let other = tmp_file("one\ntwo\nthree\n");
    let output = noh()
        .arg("plugin")
        .arg("test")
        .arg("--dir")
        .arg(&plugin)
        .arg("--wasm")
        .arg(&dist)
        .arg("--file")
        .arg(other.path())
        .output()
        .expect("noh could not be started");
    let text = stdout(&output);
    assert!(output.status.success(), "noh plugin test failed:\n{text}");
    assert!(text.contains("  value   3"), "{text}");
}

/// A temporary sample file outside the plugin directory.
fn tmp_file(content: &str) -> tempfile::NamedTempFile {
    let file = tempfile::Builder::new()
        .suffix(".txt")
        .tempfile()
        .expect("a temporary sample file");
    std::fs::write(file.path(), content).unwrap();
    file
}

#[test]
fn pack_and_install_round_trip_the_linecount_example() {
    let root = repo_root();
    let plugin = root.join("plugins").join("linecount");
    let dist = plugin.join("dist").join("linecount.wasm");
    if !dist.is_file() {
        eprintln!("skipping: linecount.wasm has not been built in this checkout");
        return;
    }
    let scratch = root
        .join("target")
        .join("verify")
        .join(format!("p4-pack-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let out = scratch.join("out");
    let packed = run(&[
        "plugin",
        "pack",
        plugin.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--no-build",
    ]);
    let text = stdout(&packed);
    assert!(packed.status.success(), "pack failed:\n{text}");
    assert!(text.contains("packed"), "{text}");
    let package = out.join("linecount-0.1.0.lfp");
    assert!(package.is_file(), "{} missing", package.display());

    let install_dir = scratch.join("installed");
    let plugins_file = scratch.join("plugins.toml");
    // An empty profile folder for the installer's trust store, so the test
    // never reads the real user's `trusted-keys.toml`.
    let config_dir = scratch.join("config");
    let installed = run(&[
        "plugin",
        "install",
        package.to_str().unwrap(),
        "--install-dir",
        install_dir.to_str().unwrap(),
        "--plugins-file",
        plugins_file.to_str().unwrap(),
        "--config-dir",
        config_dir.to_str().unwrap(),
    ]);
    let text = stdout(&installed);
    assert!(installed.status.success(), "install failed:\n{text}");
    assert!(text.contains("installed linecount 0.1.0"), "{text}");
    assert!(
        install_dir
            .join("linecount")
            .join("dist")
            .join("linecount.wasm")
            .is_file()
    );
    let registered = std::fs::read_to_string(&plugins_file).unwrap();
    assert!(registered.contains("[[wasm]]"), "{registered}");
    assert!(registered.contains("id = \"linecount\""), "{registered}");

    let tested = run(&[
        "plugin",
        "test",
        "--dir",
        install_dir.join("linecount").to_str().unwrap(),
        "--file",
        plugin.join("samples").join("hello.txt").to_str().unwrap(),
    ]);
    let text = stdout(&tested);
    assert!(
        tested.status.success(),
        "installed plugin test failed:\n{text}"
    );
    assert!(text.contains("  value   5"), "{text}");
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn test_view_renders_the_textpeek_viewer_document() {
    let root = repo_root();
    let plugin = root.join("plugins").join("textpeek");
    let wasm = root
        .join("crates")
        .join("nohrs-plugin-host")
        .join("tests")
        .join("fixtures")
        .join("textpeek.wasm");
    let output = run(&[
        "plugin",
        "test-view",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--file",
        plugin.join("samples").join("hello.txt").to_str().unwrap(),
    ]);
    let text = stdout(&output);
    assert!(output.status.success(), "plugin test-view failed:\n{text}");
    assert!(text.contains("plugin    textpeek (viewer)"), "{text}");
    assert!(text.contains("document  text"), "{text}");
    assert!(text.contains("|    1  Hello from LumaFiles!"), "{text}");
    assert!(text.contains("|    5  Replace this sample"), "{text}");
}

#[test]
fn test_fs_lists_the_samplefs_root_and_runs_a_verb() {
    let root = repo_root();
    let plugin = root.join("plugins").join("samplefs");
    let wasm = root
        .join("crates")
        .join("nohrs-plugin-host")
        .join("tests")
        .join("fixtures")
        .join("samplefs.wasm");
    let output = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--path",
        "\\",
    ]);
    let text = stdout(&output);
    assert!(output.status.success(), "plugin test-fs failed:\n{text}");
    assert!(text.contains("plugin    samplefs (fs)"), "{text}");
    assert!(text.contains("root      Sample FS"), "{text}");
    assert!(
        text.contains(
            "caps      get, put, rename, copy-within, delete, make-dir, remove-dir, \
             set-attrs, set-times, execute, resume, preview, icons"
        ),
        "{text}"
    );
    assert!(text.contains("entries   3"), "{text}");
    assert!(text.contains("readme.txt"), "{text}");
    assert!(text.contains("open      \\readme.txt -> Done"), "{text}");
    assert!(
        text.contains("preview   \\readme.txt -> 2x2 (16 rgba bytes)"),
        "{text}"
    );
    assert!(
        text.contains("icon      \\docs -> 1x1 (4 rgba bytes)"),
        "{text}"
    );
}

#[test]
fn test_fs_gets_and_puts_files_through_wasi_streams() {
    let root = repo_root();
    let plugin = root.join("plugins").join("samplefs");
    let wasm = root
        .join("crates")
        .join("nohrs-plugin-host")
        .join("tests")
        .join("fixtures")
        .join("samplefs.wasm");
    let scratch = root
        .join("target")
        .join("verify")
        .join(format!("p4-fsio-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();

    // Download a default guest file to a local file via `--get --out`.
    let out = scratch.join("readme.txt");
    let downloaded = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--get",
        "\\readme.txt",
        "--out",
        out.to_str().unwrap(),
    ]);
    let text = stdout(&downloaded);
    assert!(downloaded.status.success(), "test-fs --get failed:\n{text}");
    assert!(
        text.contains("get       \\readme.txt -> 42 bytes"),
        "{text}"
    );
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes.len(), 42);
    assert!(
        bytes.starts_with(b"SampleFS virtual file: hello, LumaFiles!"),
        "got {:?}",
        String::from_utf8_lossy(&bytes)
    );

    // `--offset` resumes a download (the tail of the same file).
    let tail = scratch.join("readme.tail");
    let resumed = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--get",
        "\\readme.txt",
        "--offset",
        "10",
        "--out",
        tail.to_str().unwrap(),
    ]);
    let text = stdout(&resumed);
    assert!(
        resumed.status.success(),
        "test-fs --get --offset failed:\n{text}"
    );
    assert!(
        text.contains("get       \\readme.txt -> 32 bytes"),
        "{text}"
    );
    assert_eq!(std::fs::read(&tail).unwrap(), bytes[10..]);

    // Upload a local file and download it back in the same run; the listing
    // happens after the upload, so the new entry is shown too.
    let payload = b"uploaded through noh plugin test-fs\n";
    let input = scratch.join("upload.txt");
    std::fs::write(&input, payload).unwrap();
    let roundtrip = scratch.join("roundtrip.txt");
    let output = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--put",
        "\\cli-upload.txt",
        "--input",
        input.to_str().unwrap(),
        "--get",
        "\\cli-upload.txt",
        "--out",
        roundtrip.to_str().unwrap(),
        "--path",
        "\\",
    ]);
    let text = stdout(&output);
    assert!(
        output.status.success(),
        "test-fs --put/--get failed:\n{text}"
    );
    assert!(
        text.contains(&format!(
            "put       \\cli-upload.txt <- {} bytes from",
            payload.len()
        )),
        "{text}"
    );
    assert!(text.contains("entries   4"), "{text}");
    assert!(
        text.contains(&format!(
            "get       \\cli-upload.txt -> {} bytes",
            payload.len()
        )),
        "{text}"
    );
    assert_eq!(std::fs::read(&roundtrip).unwrap(), payload);

    // Overwriting an existing guest file needs `--overwrite`.
    let refused = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--put",
        "\\readme.txt",
        "--input",
        input.to_str().unwrap(),
    ]);
    let text = stdout(&refused);
    assert!(
        !refused.status.success(),
        "put without --overwrite must fail:\n{text}"
    );
    assert!(text.contains("error     put \\readme.txt"), "{text}");
    assert!(text.contains("Exists"), "{text}");

    let replaced = scratch.join("replaced.txt");
    let output = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--put",
        "\\readme.txt",
        "--input",
        input.to_str().unwrap(),
        "--overwrite",
        "--get",
        "\\readme.txt",
        "--out",
        replaced.to_str().unwrap(),
    ]);
    let text = stdout(&output);
    assert!(
        output.status.success(),
        "test-fs --overwrite failed:\n{text}"
    );
    assert_eq!(std::fs::read(&replaced).unwrap(), payload);

    // Invalid flag combinations are refused before a plugin is opened.
    let missing_input = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--put",
        "\\x.txt",
    ]);
    let text = stdout(&missing_input);
    assert!(!missing_input.status.success(), "{text}");
    assert!(text.contains("--put needs --input"), "{text}");
    let stray_out = run(&[
        "plugin",
        "test-fs",
        "--dir",
        plugin.to_str().unwrap(),
        "--wasm",
        wasm.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let text = stdout(&stray_out);
    assert!(!stray_out.status.success(), "{text}");
    assert!(text.contains("--out is only used with --get"), "{text}");

    let _ = std::fs::remove_dir_all(&scratch);
}
