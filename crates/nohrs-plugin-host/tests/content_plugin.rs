//! Integration tests that drive real `wasm32-wasip2` component guests.
//!
//! `tests/fixtures/content_guest.wasm` is built from `tests/guest/` (see
//! `tests/README.md`); it exercises every host import and value kind.
//! `tests/fixtures/linecount.wasm` is the output of the SDK/template
//! `linecount` example, proving the host accepts what `noh plugin build`
//! produces.

// Test code only: assertions and scratch-file setup are allowed to panic and
// to use synchronous std::fs directly (the workspace `disallowed_methods`
// lint targets app/UI code; see docs/testing.md §3).
#![allow(clippy::disallowed_methods, clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nohrs_plugin_host::{
    ContentPlugin, HostError, HostOptions, PluginManifest, WasmFieldKind, WasmFieldResult,
    WasmFieldValue,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn manifest(id: &str, detect: Option<&str>) -> PluginManifest {
    let mut text = format!(
        "[plugin]\nid = \"{id}\"\nname = \"Fixture\"\nversion = \"1.0.0\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
    );
    if let Some(detect) = detect {
        text.push_str(&format!("\n[content]\ndetect = {detect:?}\n"));
    }
    PluginManifest::from_toml_str(&text).expect("fixture manifest is valid")
}

fn hex_key(key: &str) -> String {
    key.bytes().map(|byte| format!("{byte:02x}")).collect()
}

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

/// Scratch directory below the ignored `target/verify` tree.
///
/// `tempfile` is avoided on purpose: `%TEMP%` can be locked down in sandboxed
/// CI environments, while the repository target dir is always writable.
struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        let id = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join("p4-host-tests")
            .join(format!("guest-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create test sandbox");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Temporary data/cache directories plus helpers for the fixture guest.
struct Sandbox {
    dir: TestDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            dir: TestDir::new(),
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn cache_dir(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    fn options(&self) -> HostOptions {
        HostOptions {
            plugin_id: "content_guest".to_owned(),
            data_dir: self.data_dir(),
            cache_dir: self.cache_dir(),
            language: "zh".to_owned(),
            dark_mode: true,
            call_timeout: Some(nohrs_plugin_host::DEFAULT_CALL_TIMEOUT),
        }
    }

    fn open(&self) -> ContentPlugin {
        ContentPlugin::open(
            manifest("content_guest", None),
            &fixture("content_guest.wasm"),
            self.options(),
        )
        .expect("open content_guest fixture")
    }

    fn write_file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, content).expect("write sample file");
        path
    }

    fn kv_file(&self, key: &str) -> PathBuf {
        self.data_dir().join("kv").join(hex_key(key))
    }
}

fn value(result: WasmFieldResult) -> WasmFieldValue {
    match result {
        WasmFieldResult::Value(value) => value,
        other => panic!("expected a value, got {other:?}"),
    }
}

#[test]
fn plugin_is_send_so_it_can_live_on_a_worker_thread() {
    fn assert_send<T: Send>() {}
    assert_send::<ContentPlugin>();
    assert_send::<HostError>();
    assert_send::<PluginManifest>();
}

#[test]
fn content_guest_exposes_every_field_kind_and_host_defaults() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    assert_eq!(plugin.plugin_id(), "content_guest");
    assert!(!plugin.is_shut_down());

    // init validated api-version/language and the kv/secret/ask defaults.
    assert_eq!(
        plugin.detect_string().expect("detect-string"),
        r#"EXT="TXT" | EXT="LOG""#
    );
    assert_eq!(
        plugin.guest_detect_string().expect("guest detect-string"),
        r#"EXT="TXT" | EXT="LOG""#
    );

    let fields = plugin.fields().expect("fields");
    assert_eq!(fields.len(), 21);
    let names: Vec<&str> = fields.iter().map(|def| def.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Lines",
            "Name",
            "Size",
            "Ratio",
            "Enabled",
            "Date",
            "Time",
            "Timestamp",
            "Choice",
            "FullText",
            "Empty",
            "Lazy",
            "Unsupported",
            "SlowValue",
            "Env",
            "Failure",
            "ReadLen",
            "Tail",
            "Dir",
            "Unit",
            "Trap",
        ]
    );

    // flags / units / choices / sort order survive the WIT round trip.
    let lines = &fields[0];
    assert_eq!(lines.kind, WasmFieldKind::Int64);
    assert_eq!(lines.units, vec!["lines"]);
    assert!(lines.flags.slow);
    assert!(!lines.flags.editable);
    assert!(!lines.flags.on_demand);
    assert!(lines.sort_descending);
    assert_eq!(lines.unit(0), Some("lines"));
    assert_eq!(lines.unit(1), None);

    assert_eq!(fields[1].kind, WasmFieldKind::Text);
    assert_eq!(fields[2].kind, WasmFieldKind::Int64);
    assert_eq!(fields[3].kind, WasmFieldKind::Float);
    assert_eq!(fields[4].kind, WasmFieldKind::Boolean);
    assert_eq!(fields[5].kind, WasmFieldKind::Date);
    assert_eq!(fields[6].kind, WasmFieldKind::Time);
    assert_eq!(fields[7].kind, WasmFieldKind::DateTime);
    assert_eq!(fields[8].kind, WasmFieldKind::Choice);
    assert_eq!(fields[8].choices, vec!["alpha", "beta", "gamma"]);
    assert_eq!(fields[8].choice(1), Some("beta"));
    assert_eq!(fields[8].choice(9), None);
    assert_eq!(fields[9].kind, WasmFieldKind::FullText);
    assert!(fields[11].flags.on_demand);
    assert!(fields[13].flags.slow);
    assert_eq!(fields[19].kind, WasmFieldKind::Int32);
    assert_eq!(fields[19].units, vec!["bytes", "kilobytes"]);
    for def in &fields {
        assert!(!def.flags.editable, "{} must not be editable", def.name);
    }

    let content = b"one\ntwo\nthree\nfour\nfive\n";
    let file = sandbox.write_file("five-lines.txt", content);

    // Lines: slow on the fast pass, then computed on the slow pass.
    assert_eq!(
        plugin.get(&file, 0, 0, false).expect("fast get"),
        WasmFieldResult::Slow
    );
    assert_eq!(
        value(plugin.get(&file, 0, 0, true).expect("slow get")),
        WasmFieldValue::Int(5)
    );
    // `unit` is passed through to the guest unchanged.
    assert_eq!(
        value(plugin.get(&file, 0, 3, true).expect("unit get")),
        WasmFieldValue::Int(5)
    );

    // Blob metadata and every value kind.
    assert_eq!(
        value(plugin.get(&file, 1, 0, false).expect("name")),
        WasmFieldValue::Text("five-lines.txt".to_owned())
    );
    assert_eq!(
        value(plugin.get(&file, 2, 0, false).expect("size")),
        WasmFieldValue::Int(content.len() as i64)
    );
    assert_eq!(
        value(plugin.get(&file, 3, 0, false).expect("float")),
        WasmFieldValue::Float(1.5)
    );
    assert_eq!(
        value(plugin.get(&file, 4, 0, false).expect("bool")),
        WasmFieldValue::Boolean(true)
    );
    assert_eq!(
        value(plugin.get(&file, 5, 0, false).expect("date")),
        WasmFieldValue::Date {
            year: 2026,
            month: 3,
            day: 7
        }
    );
    assert_eq!(
        value(plugin.get(&file, 6, 0, false).expect("time")),
        WasmFieldValue::Time {
            hour: 9,
            minute: 5,
            second: 1
        }
    );
    assert_eq!(
        value(plugin.get(&file, 7, 0, false).expect("datetime")),
        WasmFieldValue::DateTime {
            seconds: 1_772_729_123,
            nanoseconds: 500_000_000
        }
    );
    assert_eq!(
        value(plugin.get(&file, 8, 0, false).expect("choice")),
        WasmFieldValue::Choice(1)
    );
    assert_eq!(
        value(plugin.get(&file, 9, 0, false).expect("fulltext value")),
        WasmFieldValue::Text("see fulltext".to_owned())
    );
    assert_eq!(
        plugin.get(&file, 10, 0, false).expect("empty"),
        WasmFieldResult::Empty
    );
    assert_eq!(
        plugin.get(&file, 11, 0, false).expect("on-demand"),
        WasmFieldResult::OnDemand
    );
    assert_eq!(
        plugin.get(&file, 12, 0, false).expect("unsupported"),
        WasmFieldResult::Unsupported
    );
    assert_eq!(
        plugin.get(&file, 13, 0, false).expect("lazy fast"),
        WasmFieldResult::Slow
    );
    assert_eq!(
        value(plugin.get(&file, 13, 0, true).expect("lazy slow")),
        WasmFieldValue::Int(42)
    );

    // host::language / host::dark-mode come from HostOptions.
    assert_eq!(
        value(plugin.get(&file, 14, 0, false).expect("env")),
        WasmFieldValue::Text("zh|dark".to_owned())
    );
    // A guest `plugin-error` surfaces as HostError::Plugin.
    let error = plugin.get(&file, 15, 0, false).expect_err("guest error");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    // HostOptions::unit for an int32 field.
    assert_eq!(
        value(plugin.get(&file, 19, 2, false).expect("unit")),
        WasmFieldValue::Int(2)
    );
    // Reading at/past EOF is empty, not an error.
    assert_eq!(
        value(plugin.get(&file, 17, 0, false).expect("tail")),
        WasmFieldValue::Int(0)
    );
    assert_eq!(
        value(plugin.get(&file, 16, 0, false).expect("read len")),
        WasmFieldValue::Int(content.len() as i64)
    );

    plugin.shutdown();
}

#[test]
fn fulltext_returns_chunks_until_the_guest_says_none() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let file = sandbox.write_file("doc.txt", b"hello world");

    assert_eq!(
        plugin.fulltext(&file, 9, 0).expect("chunk 1"),
        Some("hello ".to_owned())
    );
    assert_eq!(
        plugin.fulltext(&file, 9, 6).expect("chunk 2"),
        Some("world".to_owned())
    );
    assert_eq!(plugin.fulltext(&file, 9, 11).expect("end"), None);
    assert_eq!(plugin.fulltext(&file, 9, 99).expect("past end"), None);
    // Non-fulltext fields simply have no more text.
    assert_eq!(plugin.fulltext(&file, 0, 0).expect("other field"), None);

    // A missing file is a host I/O error before the guest is called.
    let missing = sandbox.dir.path().join("does-not-exist.txt");
    let error = plugin.fulltext(&missing, 9, 0).expect_err("missing file");
    assert!(matches!(error, HostError::Io(_)), "{error:?}");
    let error = plugin.get(&missing, 2, 0, false).expect_err("missing file");
    assert!(matches!(error, HostError::Io(_)), "{error:?}");

    plugin.shutdown();
}

#[test]
fn blob_reads_are_capped_at_four_mib_per_call() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let five_mib_plus = 5 * 1024 * 1024 + 77;
    let mut content = vec![b'a'; five_mib_plus];
    content[five_mib_plus - 1] = b'\n';
    let file = sandbox.write_file("big.bin", &content);

    assert_eq!(
        value(plugin.get(&file, 2, 0, false).expect("size")),
        WasmFieldValue::Int(five_mib_plus as i64)
    );
    // The guest asked for 10,000,000 bytes and must only get 4 MiB.
    assert_eq!(
        value(plugin.get(&file, 16, 0, false).expect("read len")),
        WasmFieldValue::Int(4 * 1024 * 1024)
    );

    plugin.shutdown();
}

#[test]
fn dir_changed_reaches_the_guest() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let file = sandbox.write_file("doc.txt", b"x");

    assert_eq!(
        value(plugin.get(&file, 18, 0, false).expect("dir before")),
        WasmFieldValue::Text(String::new())
    );

    let dir = Path::new("some").join("nested").join("dir");
    plugin.dir_changed(&dir).expect("dir-changed");
    let expected = dir.to_string_lossy().into_owned();
    assert_eq!(
        value(plugin.get(&file, 18, 0, false).expect("dir after")),
        WasmFieldValue::Text(expected)
    );

    // The empty directory is forwarded as an empty string.
    plugin
        .dir_changed(Path::new(""))
        .expect("dir-changed empty");
    assert_eq!(
        value(plugin.get(&file, 18, 0, false).expect("dir reset")),
        WasmFieldValue::Text(String::new())
    );

    plugin.shutdown();
}

#[test]
fn guest_traps_are_reported_as_wasm_errors_and_poison_the_instance() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let file = sandbox.write_file("doc.txt", b"abc");

    let error = plugin.get(&file, 20, 0, false).expect_err("guest trap");
    assert!(matches!(error, HostError::Wasm(_)), "{error:?}");
    assert!(
        error.to_string().contains("trapped"),
        "unexpected message: {error}"
    );

    // wasmtime 52 does not allow re-entering a component instance that
    // trapped; later calls fail cleanly with HostError::Wasm instead of
    // panicking or hanging. Callers should drop the plugin and reopen it.
    let error = plugin.get(&file, 2, 0, false).expect_err("after trap");
    assert!(matches!(error, HostError::Wasm(_)), "{error:?}");

    // shutdown after a trap is attempted, its failure is swallowed, and the
    // plugin is marked shut down (Drop must not panic either).
    plugin.shutdown();
    assert!(plugin.is_shut_down());
    plugin.shutdown();
}

#[test]
fn kv_entries_are_hex_named_files_under_data_kv() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();

    // init did kv-delete("greeting") then kv-set("greeting", "hello kv").
    let greeting = sandbox.kv_file("greeting");
    assert_eq!(
        greeting,
        sandbox.data_dir().join("kv").join("6772656574696e67")
    );
    assert_eq!(
        std::fs::read(&greeting).expect("kv file exists"),
        b"hello kv"
    );
    assert_eq!(
        greeting.file_name().and_then(|n| n.to_str()),
        Some("6772656574696e67")
    );

    // The data and cache dirs were created and preopened; `/data/kv` written
    // through the host must land in the same directory the guest sees.
    assert!(sandbox.data_dir().is_dir());
    assert!(sandbox.cache_dir().is_dir());

    plugin.shutdown();
    let marker = sandbox.kv_file("shutdown");
    assert_eq!(std::fs::read(&marker).expect("shutdown marker"), b"yes");
    drop(plugin);

    // Re-open with a stale value for the same key: init's kv-delete + kv-set
    // must replace it, proving the store persists across instances.
    std::fs::write(&greeting, b"stale").expect("write stale kv");
    let mut reopened = sandbox.open();
    assert_eq!(
        std::fs::read(&greeting).expect("kv file after reopen"),
        b"hello kv"
    );
    let file = sandbox.write_file("after-reopen.txt", b"a\nb\n");
    assert_eq!(
        value(reopened.get(&file, 0, 0, true).expect("lines after reopen")),
        WasmFieldValue::Int(2)
    );
    reopened.shutdown();
}

#[test]
fn shutdown_is_idempotent_and_drop_calls_it() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let file = sandbox.write_file("doc.txt", b"x\n");

    let marker = sandbox.kv_file("shutdown");
    assert!(!marker.exists(), "shutdown must not have run yet");

    plugin.shutdown();
    assert!(plugin.is_shut_down());
    assert_eq!(std::fs::read(&marker).expect("shutdown marker"), b"yes");

    // Calling shutdown again is harmless and does not trap.
    plugin.shutdown();
    assert!(plugin.is_shut_down());

    // Every guest-facing call is rejected after shutdown.
    let error = plugin.detect_string().expect_err("detect after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin
        .guest_detect_string()
        .expect_err("guest detect after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin.fields().expect_err("fields after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin
        .get(&file, 2, 0, false)
        .expect_err("get after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin
        .fulltext(&file, 9, 0)
        .expect_err("fulltext after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin
        .dir_changed(Path::new("x"))
        .expect_err("dir after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");
    let error = plugin
        .set(&file, 0, 0, WasmFieldValue::Int(1))
        .expect_err("set after shutdown");
    assert!(matches!(error, HostError::Plugin(_)), "{error:?}");

    // Drop after an explicit shutdown must not call the guest again: remove
    // the marker and verify it is not re-created.
    std::fs::remove_file(&marker).expect("remove marker");
    drop(plugin);
    assert!(!marker.exists(), "Drop must not shut down twice");

    // Dropping without an explicit shutdown calls lifecycle::shutdown.
    let dropped = sandbox.open();
    drop(dropped);
    assert_eq!(
        std::fs::read(&marker).expect("marker written by Drop"),
        b"yes"
    );
}

#[test]
fn manifest_detect_overrides_the_guest_detect_string() {
    let sandbox = Sandbox::new();
    let mut plugin = ContentPlugin::open(
        manifest("content_guest", Some(r#"EXT="OVERRIDE""#)),
        &fixture("content_guest.wasm"),
        sandbox.options(),
    )
    .expect("open with detect override");

    assert_eq!(
        plugin.detect_string().expect("effective detect"),
        r#"EXT="OVERRIDE""#
    );
    // The guest's own export is still reachable.
    assert_eq!(
        plugin.guest_detect_string().expect("guest detect"),
        r#"EXT="TXT" | EXT="LOG""#
    );
    plugin.shutdown();
}

#[test]
fn set_is_unsupported_and_never_reaches_the_guest() {
    let sandbox = Sandbox::new();
    let mut plugin = sandbox.open();
    let file = sandbox.write_file("doc.txt", b"a\nb\n");
    let error = plugin
        .set(&file, 0, 0, WasmFieldValue::Int(99))
        .expect_err("set must be unsupported");
    assert!(matches!(error, HostError::Unsupported(_)), "{error:?}");
    assert!(error.to_string().contains("not implemented"), "{error}");
    plugin.shutdown();
}

#[test]
fn open_reports_missing_and_invalid_components_as_wasm_errors() {
    let sandbox = Sandbox::new();

    let missing = ContentPlugin::open(
        manifest("content_guest", None),
        &sandbox.dir.path().join("missing.wasm"),
        sandbox.options(),
    )
    .err()
    .expect("missing wasm");
    assert!(matches!(missing, HostError::Wasm(_)), "{missing:?}");

    let not_wasm = sandbox.write_file("garbage.wasm", b"this is not a component");
    let invalid = ContentPlugin::open(
        manifest("content_guest", None),
        &not_wasm,
        sandbox.options(),
    )
    .err()
    .expect("invalid wasm");
    assert!(matches!(invalid, HostError::Wasm(_)), "{invalid:?}");
}

#[test]
fn linecount_template_guest_works_end_to_end() {
    let sandbox = Sandbox::new();
    let wasm = fixture("linecount.wasm");
    let mut plugin = ContentPlugin::open(
        manifest("linecount", None),
        &wasm,
        HostOptions::new("linecount", sandbox.data_dir(), sandbox.cache_dir()),
    )
    .expect("open linecount template guest");

    assert_eq!(
        plugin.detect_string().expect("detect"),
        r#"EXT="TXT" | EXT="MD" | EXT="CSV" | EXT="LOG""#
    );
    let fields = plugin.fields().expect("fields");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "Lines");
    assert_eq!(fields[0].kind, WasmFieldKind::Int64);
    assert!(fields[0].units.is_empty());
    assert!(fields[0].choices.is_empty());
    assert!(fields[0].flags.slow);
    assert!(!fields[0].flags.editable);
    assert!(!fields[0].flags.on_demand);
    assert!(fields[0].sort_descending);

    let content = b"one\ntwo\nthree\nfour\nfive\n";
    let file = sandbox.write_file("readme.txt", content);
    // Small file: the template computes immediately even on the fast pass.
    assert_eq!(
        value(plugin.get(&file, 0, 0, false).expect("get fast")),
        WasmFieldValue::Int(5)
    );
    assert_eq!(
        value(plugin.get(&file, 0, 0, true).expect("get slow")),
        WasmFieldValue::Int(5)
    );
    assert_eq!(
        plugin.get(&file, 1, 0, false).expect("unknown field"),
        WasmFieldResult::Unsupported
    );
    assert_eq!(plugin.fulltext(&file, 0, 0).expect("fulltext"), None);

    // Large file: the template asks for the slow pass first.
    let mut big = vec![b'x'; 1024 * 1024 + 1];
    big.extend_from_slice(b"\nsecond\n");
    let big_file = sandbox.write_file("big.log", &big);
    assert_eq!(
        plugin.get(&big_file, 0, 0, false).expect("big fast"),
        WasmFieldResult::Slow
    );
    assert_eq!(
        value(plugin.get(&big_file, 0, 0, true).expect("big slow")),
        WasmFieldValue::Int(2)
    );

    plugin.shutdown();
}
