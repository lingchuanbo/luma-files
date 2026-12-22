//! Integration tests for the epoch-based guest watchdog.
//!
//! `tests/fixtures/hang.wasm` (`tests/guest_hang/`), `hang_viewer.wasm`
//! (`tests/guest_hang_viewer/`) and `hang_fs.wasm` (`tests/guest_hang_fs/`)
//! are real `wasm32-wasip2` guests that spin forever on selected entry points.
//! They prove that the content, viewer and filesystem hosts interrupt a
//! looping guest with `HostError::Timeout`, poison the instance so later calls
//! fail fast, bound `shutdown`, and let a freshly opened instance work.

// Test code only: assertions and scratch-file setup are allowed to panic and
// to use synchronous std::fs directly (the workspace `disallowed_methods`
// lint targets app/UI code; see docs/testing.md §3).
#![allow(clippy::disallowed_methods, clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nohrs_plugin_host::{
    ContentPlugin, DEFAULT_CALL_TIMEOUT, HostError, HostOptions, PluginManifest, ViewerOptions,
    WasmDocument, WasmExecResult, WasmFieldResult, WasmFieldValue, WasmFsAttrs, WasmFsPlugin,
    WasmFsVerb, WasmViewer,
};

const SHORT_TIMEOUT: Duration = Duration::from_millis(200);
/// Generous upper bound for "the call returned promptly"; a hang would never
/// return on its own, and a leaked watchdog would take far longer than this.
const FAST_RETURN: Duration = Duration::from_millis(250);
/// Upper bound for a timed-out call to come back.
const TIMEOUT_RETURN: Duration = Duration::from_secs(3);

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

/// Scratch directory below the ignored `target/verify` tree (same convention
/// as the other integration tests; `%TEMP%` may be locked down).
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
            .join("p4-watchdog-tests")
            .join(format!("guest-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create test sandbox");
        Self { path }
    }

    fn data_dir(&self) -> PathBuf {
        self.path.join("data")
    }

    fn cache_dir(&self) -> PathBuf {
        self.path.join("cache")
    }

    fn write_file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        std::fs::write(&path, content).expect("write sample file");
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn content_manifest(id: &str) -> PluginManifest {
    PluginManifest::from_toml_str(&format!(
        "[plugin]\nid = \"{id}\"\nname = \"Fixture\"\nversion = \"1.0.0\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
    ))
    .expect("content manifest is valid")
}

fn viewer_manifest() -> PluginManifest {
    PluginManifest::from_toml_str(
        "[plugin]\nid = \"hangviewer\"\nname = \"HangViewer\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"viewer\"]\n",
    )
    .expect("viewer manifest is valid")
}

fn fs_manifest(with_root_override: bool) -> PluginManifest {
    let mut text = "[plugin]\nid = \"hangfs\"\nname = \"HangFS\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"fs\"]\n".to_owned();
    if with_root_override {
        text.push_str("\n[fs]\nroot_name = \"Hang Root\"\n");
    }
    PluginManifest::from_toml_str(&text).expect("fs manifest is valid")
}

fn value(result: WasmFieldResult) -> WasmFieldValue {
    match result {
        WasmFieldResult::Value(value) => value,
        other => panic!("expected a value, got {other:?}"),
    }
}

/// Assert `error` is a watchdog timeout for `expected_context` and return its
/// user-facing message.
fn assert_timeout(error: HostError, expected_context: &str) -> String {
    assert!(
        matches!(&error, HostError::Timeout(_)),
        "expected HostError::Timeout, got {error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains(expected_context),
        "expected `{expected_context}` in timeout message: {message:?}"
    );
    assert!(
        message.contains("watchdog"),
        "timeout message should say the watchdog stopped the plugin: {message:?}"
    );
    message
}

fn assert_poisoned_fast_fail(error: HostError) {
    let message = assert_timeout(error, "earlier call");
    assert!(
        message.contains("reopen"),
        "poisoned message should say to reopen the plugin: {message:?}"
    );
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[test]
fn default_options_enable_a_ten_second_watchdog_and_can_toggle_it() {
    let options = HostOptions::new("plugin", "data", "cache");
    assert_eq!(DEFAULT_CALL_TIMEOUT, Duration::from_secs(10));
    assert_eq!(options.call_timeout, Some(Duration::from_secs(10)));

    let shorter = options.clone().with_call_timeout(SHORT_TIMEOUT);
    assert_eq!(shorter.call_timeout, Some(SHORT_TIMEOUT));

    let disabled = shorter.clone().without_call_timeout();
    assert_eq!(disabled.call_timeout, None);
    // Everything else is preserved by the builders.
    assert_eq!(disabled.plugin_id, "plugin");
    assert_eq!(disabled.language, "en");
    assert!(!disabled.dark_mode);
}

// ---------------------------------------------------------------------------
// Content host
// ---------------------------------------------------------------------------

fn open_hang_content(options: &HostOptions) -> ContentPlugin {
    ContentPlugin::open(
        content_manifest("hang"),
        &fixture("hang.wasm"),
        options.clone(),
    )
    .expect("open hang content fixture")
}

#[test]
fn looping_content_get_times_out_poisons_the_instance_and_reopen_works() {
    let dir = TestDir::new();
    let file = dir.write_file("sample.txt", b"hello");
    let options =
        HostOptions::new("hang", dir.data_dir(), dir.cache_dir()).with_call_timeout(SHORT_TIMEOUT);

    let mut plugin = ContentPlugin::open(
        content_manifest("hang"),
        &fixture("hang.wasm"),
        options.clone(),
    )
    .expect("open hang guest");

    // Calls before the loop work and do not arm a stale deadline.
    assert_eq!(plugin.detect_string().unwrap(), r#"EXT="HANG""#);
    let fields = plugin.fields().expect("fields");
    let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(names, ["Loop", "Sleep", "Value"]);
    assert!(!plugin.is_poisoned());
    assert!(!plugin.is_shut_down());

    // The looping `get` is interrupted by the watchdog, not left hanging.
    let started = Instant::now();
    let error = plugin
        .get(&file, 0, 0, false)
        .expect_err("looping content::get must time out");
    let elapsed = started.elapsed();
    let message = assert_timeout(error, "content::get");
    assert!(
        message.contains("200ms"),
        "message should name the limit: {message:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(100),
        "timed out suspiciously early: {elapsed:?}"
    );
    assert!(
        elapsed < TIMEOUT_RETURN,
        "timeout took too long: {elapsed:?}"
    );
    assert!(plugin.is_poisoned(), "the interrupted instance is poisoned");

    // A trapped wasm instance cannot be re-entered: later calls fail fast with
    // Timeout instead of entering the guest or hanging.
    let started = Instant::now();
    let error = plugin
        .get(&file, 2, 0, false)
        .expect_err("poisoned instance must fail fast");
    assert!(started.elapsed() < FAST_RETURN, "poisoned get was slow");
    assert_poisoned_fast_fail(error);

    let started = Instant::now();
    let error = plugin.fields().expect_err("poisoned fields must fail fast");
    assert!(started.elapsed() < FAST_RETURN, "poisoned fields was slow");
    assert_poisoned_fast_fail(error);

    // shutdown after a timeout skips the guest and returns immediately.
    let started = Instant::now();
    plugin.shutdown();
    assert!(
        started.elapsed() < FAST_RETURN,
        "shutdown after a timeout took {:?}",
        started.elapsed()
    );
    assert!(plugin.is_shut_down());
    plugin.shutdown(); // idempotent

    // A freshly opened instance is unaffected and works normally.
    let mut fresh = open_hang_content(&options);
    assert!(!fresh.is_poisoned());
    assert_eq!(
        value(fresh.get(&file, 2, 0, false).expect("value after reopen")),
        WasmFieldValue::Text("ok".into())
    );
    assert_eq!(fresh.fields().unwrap().len(), 3);
    fresh.shutdown();
}

#[test]
fn slow_content_calls_within_the_limit_succeed_and_each_call_gets_a_fresh_budget() {
    let dir = TestDir::new();
    let file = dir.write_file("sample.txt", b"x");
    // The Sleep field takes 40 ms. 250 ms is >6 ticks of headroom per call,
    // while the total across the calls below exceeds one whole budget.
    let options = HostOptions::new("hang", dir.data_dir(), dir.cache_dir())
        .with_call_timeout(Duration::from_millis(250));
    let mut plugin = open_hang_content(&options);

    let started = Instant::now();
    let result = plugin
        .get(&file, 1, 0, false)
        .expect("a 40 ms call must finish under a 250 ms timeout");
    let elapsed = started.elapsed();
    assert_eq!(value(result), WasmFieldValue::Text("slept".into()));
    assert!(
        elapsed >= Duration::from_millis(30),
        "guest did not sleep: {elapsed:?}"
    );
    assert!(!plugin.is_poisoned());

    let total = Instant::now();
    for _ in 0..7 {
        assert_eq!(
            value(plugin.get(&file, 1, 0, false).expect("repeated slow call")),
            WasmFieldValue::Text("slept".into())
        );
    }
    assert!(
        total.elapsed() > Duration::from_millis(250),
        "the repeated calls must outlast a single timeout budget (took {:?})",
        total.elapsed()
    );
    assert!(
        !plugin.is_poisoned(),
        "the deadline must reset for each call"
    );
    assert_eq!(
        value(
            plugin
                .get(&file, 2, 0, false)
                .expect("fast call after slow ones")
        ),
        WasmFieldValue::Text("ok".into())
    );
    plugin.shutdown();
}

#[test]
fn fulltext_and_dir_changed_are_also_interrupted_by_the_watchdog() {
    let dir = TestDir::new();
    let file = dir.write_file("sample.txt", b"x");
    let options =
        HostOptions::new("hang", dir.data_dir(), dir.cache_dir()).with_call_timeout(SHORT_TIMEOUT);

    let mut plugin = open_hang_content(&options);
    let started = Instant::now();
    let error = plugin
        .fulltext(&file, 0, 0)
        .expect_err("looping content::fulltext must time out");
    assert!(started.elapsed() < TIMEOUT_RETURN);
    assert_timeout(error, "content::fulltext");
    assert!(plugin.is_poisoned());
    plugin.shutdown();

    let mut plugin = open_hang_content(&options);
    let started = Instant::now();
    let error = plugin
        .dir_changed(Path::new(r"C:\Users"))
        .expect_err("looping content::dir-changed must time out");
    assert!(started.elapsed() < TIMEOUT_RETURN);
    assert_timeout(error, "content::dir-changed");
    assert!(plugin.is_poisoned());
    let started = Instant::now();
    plugin.shutdown();
    assert!(started.elapsed() < FAST_RETURN);
}

#[test]
fn normal_linecount_guest_still_works_under_a_short_timeout() {
    let dir = TestDir::new();
    let file = dir.write_file("readme.txt", b"one\ntwo\nthree\nfour\nfive\n");
    let options = HostOptions::new("linecount", dir.data_dir(), dir.cache_dir())
        .with_call_timeout(SHORT_TIMEOUT);
    let mut plugin = ContentPlugin::open(
        content_manifest("linecount"),
        &fixture("linecount.wasm"),
        options,
    )
    .expect("open linecount template guest");

    assert_eq!(
        plugin.detect_string().expect("detect"),
        r#"EXT="TXT" | EXT="MD" | EXT="CSV" | EXT="LOG""#
    );
    let fields = plugin.fields().expect("fields");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "Lines");
    assert_eq!(
        value(plugin.get(&file, 0, 0, false).expect("fast get")),
        WasmFieldValue::Int(5)
    );
    assert_eq!(
        value(plugin.get(&file, 0, 0, true).expect("slow get")),
        WasmFieldValue::Int(5)
    );
    assert_eq!(plugin.fulltext(&file, 0, 0).expect("fulltext"), None);
    assert!(!plugin.is_poisoned());
    plugin.shutdown();
    assert!(plugin.is_shut_down());
}

#[test]
fn disabled_watchdog_runs_slow_calls_without_a_deadline() {
    let dir = TestDir::new();
    let file = dir.write_file("sample.txt", b"x");
    // 40 ms Sleep would overrun a one-tick (20 ms) limit if epoch interruption
    // were armed; with `None` no ticker runs and the call completes.
    let options = HostOptions::new("hang", dir.data_dir(), dir.cache_dir())
        .with_call_timeout(Duration::from_millis(20))
        .without_call_timeout();
    assert_eq!(options.call_timeout, None);
    let mut plugin = open_hang_content(&options);

    assert_eq!(plugin.fields().unwrap().len(), 3);
    assert_eq!(
        value(
            plugin
                .get(&file, 1, 0, false)
                .expect("slow call without watchdog")
        ),
        WasmFieldValue::Text("slept".into())
    );
    assert_eq!(
        value(
            plugin
                .get(&file, 2, 0, false)
                .expect("fast call without watchdog")
        ),
        WasmFieldValue::Text("ok".into())
    );
    assert!(!plugin.is_poisoned());
    plugin.shutdown();
    assert!(!plugin.is_poisoned());
}

// ---------------------------------------------------------------------------
// Viewer host
// ---------------------------------------------------------------------------

fn open_hang_viewer(options: &HostOptions) -> WasmViewer {
    WasmViewer::open(
        viewer_manifest(),
        &fixture("hang_viewer.wasm"),
        options.clone(),
    )
    .expect("open hang viewer fixture")
}

fn viewer_options(dir: &TestDir) -> HostOptions {
    HostOptions::new("hangviewer", dir.data_dir(), dir.cache_dir()).with_call_timeout(SHORT_TIMEOUT)
}

#[test]
fn viewer_open_and_session_content_are_watched_and_poisoning_is_fast() {
    let dir = TestDir::new();
    let options = viewer_options(&dir);
    let looping = dir.write_file("loop-open.bin", b"data");
    let plain = dir.write_file("plain.pages", b"data");

    let mut viewer = open_hang_viewer(&options);
    assert_eq!(viewer.detect_string().unwrap(), r#"EXT="PAGES""#);
    assert!(!viewer.is_poisoned());

    let started = Instant::now();
    let error = viewer
        .open_file(&looping, ViewerOptions::default())
        .expect_err("looping viewer::open must time out");
    let elapsed = started.elapsed();
    assert_timeout(error, "viewer::open");
    assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
    assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
    assert!(viewer.is_poisoned());

    // Poisoned viewer: open_file/content fail fast without entering the guest.
    let started = Instant::now();
    let error = viewer
        .open_file(&plain, ViewerOptions::default())
        .expect_err("poisoned viewer must fail fast");
    assert!(started.elapsed() < FAST_RETURN);
    assert_poisoned_fast_fail(error);

    let started = Instant::now();
    let error = viewer
        .content()
        .expect_err("poisoned content must fail fast");
    assert!(started.elapsed() < FAST_RETURN);
    assert_poisoned_fast_fail(error);

    let started = Instant::now();
    viewer.shutdown();
    assert!(
        started.elapsed() < FAST_RETURN,
        "shutdown after timeout was slow"
    );
    assert!(viewer.is_shut_down());

    // Reopen: a fresh instance opens a normal document and renders it.
    let mut fresh = open_hang_viewer(&options);
    let document = fresh
        .open_file(&plain, ViewerOptions::default())
        .expect("reopened viewer opens a normal file");
    let WasmDocument::Paged {
        page_count,
        page_width,
        page_height,
    } = document
    else {
        panic!("expected a paged document, got {document:?}");
    };
    assert_eq!((page_count, page_width, page_height), (1, 16, 16));
    let image = fresh.render_page(0, 1, 1).expect("normal render_page");
    assert_eq!((image.width, image.height, image.rgba.len()), (1, 1, 4));
    assert!(!fresh.is_poisoned());
    fresh.shutdown();
}

#[test]
fn viewer_session_methods_and_thumbnail_are_all_under_the_watchdog() {
    let dir = TestDir::new();
    let options = viewer_options(&dir);

    // `session::content`: `open_file` reads the content right after opening,
    // so the guest loop in `content` surfaces through `open_file`.
    {
        let file = dir.write_file("loop-content.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        let started = Instant::now();
        let error = viewer
            .open_file(&file, ViewerOptions::default())
            .expect_err("looping session::content must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "session::content");
        assert!(viewer.is_poisoned());
        let started = Instant::now();
        assert_poisoned_fast_fail(viewer.content().expect_err("poisoned viewer"));
        assert!(started.elapsed() < FAST_RETURN);
        let started = Instant::now();
        viewer.shutdown();
        assert!(started.elapsed() < FAST_RETURN);
    }

    // `session::render-page`.
    {
        let file = dir.write_file("loop-render.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        viewer
            .open_file(&file, ViewerOptions::default())
            .expect("open succeeds; only render_page loops");
        let started = Instant::now();
        let error = viewer
            .render_page(0, 4, 4)
            .expect_err("looping render-page must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "session::render-page");
        assert!(viewer.is_poisoned());
        let started = Instant::now();
        assert_poisoned_fast_fail(
            viewer
                .render_page(0, 4, 4)
                .expect_err("poisoned viewer must fail fast"),
        );
        assert!(started.elapsed() < FAST_RETURN);
        let started = Instant::now();
        viewer.shutdown();
        assert!(started.elapsed() < FAST_RETURN);
    }

    // `session::rows-at`.
    {
        let file = dir.write_file("loop-rows.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        viewer
            .open_file(&file, ViewerOptions::default())
            .expect("open succeeds; only rows_at loops");
        let started = Instant::now();
        let error = viewer
            .rows_at(0, 4)
            .expect_err("looping rows-at must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "session::rows-at");
        assert!(viewer.is_poisoned());
        viewer.shutdown();
    }

    // `session::search`.
    {
        let file = dir.write_file("loop-search.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        viewer
            .open_file(&file, ViewerOptions::default())
            .expect("open succeeds; only search loops");
        let started = Instant::now();
        let error = viewer
            .search("needle", Default::default(), None)
            .expect_err("looping search must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "session::search");
        assert!(viewer.is_poisoned());
        viewer.shutdown();
    }

    // `session::set-options`.
    {
        let file = dir.write_file("loop-options.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        viewer
            .open_file(&file, ViewerOptions::default())
            .expect("open succeeds; only set_options loops");
        let started = Instant::now();
        let error = viewer
            .set_options(ViewerOptions::default())
            .expect_err("looping set-options must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "session::set-options");
        assert!(viewer.is_poisoned());
        viewer.shutdown();
    }

    // `viewer::thumbnail`.
    {
        let file = dir.write_file("loop-thumb.pages", b"data");
        let mut viewer = open_hang_viewer(&options);
        viewer
            .open_file(&file, ViewerOptions::default())
            .expect("open succeeds; only thumbnail loops");
        assert!(!viewer.is_poisoned());
        let started = Instant::now();
        let error = viewer
            .thumbnail(&file, 16, 16)
            .expect_err("looping thumbnail must time out");
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < TIMEOUT_RETURN, "{elapsed:?}");
        assert_timeout(error, "viewer::thumbnail");
        assert!(viewer.is_poisoned());
        let started = Instant::now();
        assert_poisoned_fast_fail(
            viewer
                .thumbnail(&file, 16, 16)
                .expect_err("poisoned viewer must fail fast"),
        );
        assert!(started.elapsed() < FAST_RETURN);
        viewer.shutdown();
    }
}

#[test]
fn viewer_shutdown_of_a_looping_guest_is_bounded() {
    let dir = TestDir::new();
    let options = viewer_options(&dir);
    // Opening this file succeeds but makes the guest's `shutdown` spin forever.
    let file = dir.write_file("loop-shutdown.pages", b"data");
    let mut viewer = open_hang_viewer(&options);
    let document = viewer
        .open_file(&file, ViewerOptions::default())
        .expect("open succeeds; only shutdown loops");
    assert!(matches!(document, WasmDocument::Paged { .. }));
    assert!(!viewer.is_poisoned());

    let started = Instant::now();
    viewer.shutdown();
    let elapsed = started.elapsed();
    // The guest shutdown is bounded by the 250 ms close limit; it must return
    // even though the guest loop would otherwise never end.
    assert!(
        elapsed >= Duration::from_millis(100),
        "shutdown should have hit its short watchdog limit: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "shutdown after a looping guest shutdown took {elapsed:?}"
    );
    assert!(viewer.is_shut_down());
    assert!(
        viewer.is_poisoned(),
        "the timed-out shutdown poisons the viewer"
    );
    viewer.shutdown(); // idempotent, immediate
}

// ---------------------------------------------------------------------------
// Filesystem host
// ---------------------------------------------------------------------------

fn open_hang_fs(options: &HostOptions, root_override: bool) -> WasmFsPlugin {
    WasmFsPlugin::open(
        fs_manifest(root_override),
        &fixture("hang_fs.wasm"),
        options.clone(),
    )
    .expect("open hang fs fixture")
}

fn fs_options(dir: &TestDir) -> HostOptions {
    HostOptions::new("hangfs", dir.data_dir(), dir.cache_dir()).with_call_timeout(SHORT_TIMEOUT)
}

/// Run one fs guest call expected to loop forever; verify it times out with
/// the right context, poisons the plugin, and that shutdown is immediate.
fn assert_fs_call_times_out(
    dir: &TestDir,
    tag: &str,
    expected_context: &str,
    call: impl FnOnce(&mut WasmFsPlugin) -> Result<(), HostError>,
) {
    let options = fs_options(dir);
    // The manifest's root_name overrides the guest's looping `root_name` so
    // only the operation under test runs inside the guest.
    let mut plugin = open_hang_fs(&options, true);
    assert!(!plugin.is_poisoned(), "{tag}");
    let started = Instant::now();
    let error = call(&mut plugin).expect_err("looping fs call must time out");
    let elapsed = started.elapsed();
    let message = assert_timeout(error, expected_context);
    assert!(message.contains("200ms"), "{tag}: {message:?}");
    assert!(
        elapsed >= Duration::from_millis(100),
        "{tag}: timed out suspiciously early: {elapsed:?}"
    );
    assert!(
        elapsed < TIMEOUT_RETURN,
        "{tag}: took too long: {elapsed:?}"
    );
    assert!(plugin.is_poisoned(), "{tag}: instance should be poisoned");

    let started = Instant::now();
    let error = plugin
        .capabilities()
        .expect_err("poisoned fs plugin must fail fast");
    assert!(
        started.elapsed() < FAST_RETURN,
        "{tag}: poisoned call was slow"
    );
    assert_poisoned_fast_fail(error);

    let started = Instant::now();
    plugin.shutdown();
    assert!(
        started.elapsed() < FAST_RETURN,
        "{tag}: shutdown after timeout was slow"
    );
    assert!(plugin.is_shut_down(), "{tag}");
}

#[test]
fn normal_fs_calls_succeed_under_a_short_timeout() {
    let dir = TestDir::new();
    let options = fs_options(&dir);
    // Override root_name so the guest's intentionally looping root_name is not
    // called; capabilities is not exercised on this looping fixture either.
    let mut plugin = open_hang_fs(&options, true);
    assert_eq!(plugin.root_name().unwrap(), "Hang Root");
    let entries = plugin.list("\\", 2).expect("normal batched list");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["docs", "readme.txt", "logo.bin"]);
    let readme = plugin.get_file("\\readme.txt", 0).expect("normal get-file");
    assert_eq!(readme.len(), 42);
    assert!(readme.starts_with(b"SampleFS virtual file: hello, LumaFiles!"));
    plugin
        .put_file("\\upload.txt", b"uploaded bytes", true, 0)
        .expect("normal put-file");
    assert_eq!(
        plugin.get_file("\\upload.txt", 0).expect("read uploaded"),
        b"uploaded bytes"
    );
    assert_eq!(
        plugin.execute("\\readme.txt", WasmFsVerb::Open).unwrap(),
        WasmExecResult::Done
    );
    assert!(plugin.preview("\\readme.txt", 2, 2).unwrap().is_some());
    assert!(plugin.icon("\\docs", 16).unwrap().is_some());
    assert!(!plugin.is_poisoned());
    plugin.shutdown();
    assert!(plugin.is_shut_down());
}

#[test]
fn fs_root_name_and_capabilities_are_watched() {
    let dir = TestDir::new();
    let options = fs_options(&dir);

    // No `[fs] root_name` override: the guest's looping root_name is called.
    let mut plugin = open_hang_fs(&options, false);
    let started = Instant::now();
    let error = plugin
        .root_name()
        .expect_err("looping root-name must time out");
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(started.elapsed() < TIMEOUT_RETURN);
    assert_timeout(error, "fs-provider::root-name");
    assert!(plugin.is_poisoned());
    let started = Instant::now();
    plugin.shutdown();
    assert!(started.elapsed() < FAST_RETURN);

    // `capabilities` always loops in this fixture.
    let mut plugin = open_hang_fs(&options, true);
    let started = Instant::now();
    let error = plugin
        .capabilities()
        .expect_err("looping capabilities must time out");
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(started.elapsed() < TIMEOUT_RETURN);
    assert_timeout(error, "fs-provider::capabilities");
    assert!(plugin.is_poisoned());
    let started = Instant::now();
    plugin.shutdown();
    assert!(started.elapsed() < FAST_RETURN);
}

#[test]
fn all_fs_entry_points_time_out_and_poison_the_instance() {
    let dir = TestDir::new();
    // Each closure calls one fs entry point on a path containing "loop", which
    // makes the fixture guest spin forever inside that entry point.
    assert_fs_call_times_out(&dir, "list", "fs-provider::list", |plugin| {
        plugin.list("\\loop-list", 8).map(|_| ())
    });
    assert_fs_call_times_out(&dir, "listing.next", "fs-provider::list", |plugin| {
        plugin.list("\\loop-next", 8).map(|_| ())
    });
    assert_fs_call_times_out(&dir, "get_file", "fs-provider::get-file", |plugin| {
        plugin.get_file("\\loop-get.bin", 0).map(|_| ())
    });
    assert_fs_call_times_out(&dir, "put_file", "fs-provider::put-file", |plugin| {
        plugin.put_file("\\loop-put.bin", b"data", true, 0)
    });
    assert_fs_call_times_out(
        &dir,
        "transfer_within",
        "fs-provider::transfer-within",
        |plugin| plugin.transfer_within("\\loop-from", "\\to", false, true),
    );
    assert_fs_call_times_out(&dir, "delete", "fs-provider::delete", |plugin| {
        plugin.delete("\\loop-delete")
    });
    assert_fs_call_times_out(&dir, "make_dir", "fs-provider::make-dir", |plugin| {
        plugin.make_dir("\\loop-dir")
    });
    assert_fs_call_times_out(&dir, "remove_dir", "fs-provider::remove-dir", |plugin| {
        plugin.remove_dir("\\loop-dir")
    });
    assert_fs_call_times_out(&dir, "set_attrs", "fs-provider::set-attrs", |plugin| {
        plugin.set_attrs("\\loop-attrs", WasmFsAttrs::default())
    });
    assert_fs_call_times_out(&dir, "set_times", "fs-provider::set-times", |plugin| {
        plugin.set_times("\\loop-times", None, None, None)
    });
    assert_fs_call_times_out(&dir, "execute", "fs-provider::execute", |plugin| {
        plugin.execute("\\loop-exec", WasmFsVerb::Open).map(|_| ())
    });
    assert_fs_call_times_out(&dir, "disconnect", "fs-provider::disconnect", |plugin| {
        plugin.disconnect("\\loop-root")
    });
    assert_fs_call_times_out(&dir, "preview", "fs-provider::preview", |plugin| {
        plugin.preview("\\loop-preview", 8, 8).map(|_| ())
    });
    assert_fs_call_times_out(&dir, "icon", "fs-provider::icon", |plugin| {
        plugin.icon("\\loop-icon", 16).map(|_| ())
    });
}

#[test]
fn fs_plugin_can_be_reopened_after_a_timeout_and_runs_normally() {
    let dir = TestDir::new();
    let options = fs_options(&dir);
    let mut plugin = open_hang_fs(&options, true);
    let started = Instant::now();
    let error = plugin
        .list("\\loop-list", 4)
        .expect_err("looping list must time out");
    assert!(started.elapsed() < TIMEOUT_RETURN);
    assert_timeout(error, "fs-provider::list");
    assert!(plugin.is_poisoned());
    plugin.shutdown();

    let mut fresh = open_hang_fs(&options, true);
    assert!(!fresh.is_poisoned());
    let names: Vec<String> = fresh
        .list("\\docs", 8)
        .expect("fresh fs plugin lists normally")
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, ["guide.txt", "notes.md"]);
    fresh.shutdown();
}
