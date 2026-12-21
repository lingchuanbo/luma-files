//! Integration test that drives a real `wasm32-wasip2` viewer component:
//! `tests/fixtures/textpeek.wasm` is built from `plugins/textpeek` (the
//! committed TextPeek example) against the shared WIT.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use nohrs_plugin_host::{HostOptions, PluginManifest, ViewerOptions, WasmDocument, WasmViewer};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn textpeek_opens_and_numbers_text_files() {
    let manifest = PluginManifest::from_toml_str(
        "[plugin]\nid = \"textpeek\"\nname = \"TextPeek\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"viewer\"]\n[viewer]\ndetect = 'EXT=\"TXT\"'\nuse_in = [\"viewer\", \"quick_view\"]\n",
    )
    .expect("viewer manifest is valid");
    assert!(manifest.has_kind("viewer"));
    assert_eq!(
        manifest.viewer.use_in,
        vec!["viewer".to_owned(), "quick_view".to_owned()]
    );

    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("verify")
        .join(format!("p4-viewer-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::create_dir_all(scratch.join("cache")).unwrap();
    let sample = scratch.join("sample.txt");
    let mut sample_file = std::fs::File::create(&sample).unwrap();
    sample_file.write_all(b"alpha\nbeta\ngamma\n").unwrap();

    let mut viewer = WasmViewer::open(
        manifest,
        &fixture("textpeek.wasm"),
        HostOptions::new("textpeek", scratch.join("data"), scratch.join("cache")),
    )
    .expect("textpeek opens");
    assert_eq!(viewer.detect_string().unwrap(), "EXT=\"TXT\"");

    let document = viewer
        .open_file(&sample, ViewerOptions::default())
        .expect("textpeek opens sample.txt");
    let WasmDocument::Text {
        text,
        monospace,
        syntax,
    } = document
    else {
        panic!("expected a text document, got {document:?}");
    };
    assert!(monospace);
    assert_eq!(syntax, None);
    assert!(text.contains("   1  alpha"), "{text}");
    assert!(text.contains("   3  gamma"), "{text}");

    viewer.set_options(ViewerOptions::default()).unwrap();
    viewer.close_session();
    assert!(viewer.content().is_err(), "closing ends the session");
    viewer.shutdown();
    assert!(viewer.is_shut_down());
    let _ = std::fs::remove_dir_all(&scratch);
}
