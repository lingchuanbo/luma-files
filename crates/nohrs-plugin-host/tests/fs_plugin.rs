//! Integration test driving a real `wasm32-wasip2` filesystem component:
//! `tests/fixtures/samplefs.wasm`, built from `plugins/samplefs`.

use std::path::{Path, PathBuf};

use nohrs_plugin_host::{HostOptions, PluginManifest, WasmExecResult, WasmFsPlugin, WasmFsVerb};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn samplefs_lists_batches_runs_verbs_and_serves_images() {
    let manifest = PluginManifest::from_toml_str(
        "[plugin]\nid = \"samplefs\"\nname = \"SampleFS\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"fs\"]\n[fs]\nroot_name = \"Root Override\"\n",
    )
    .expect("fs manifest is valid");
    assert_eq!(manifest.fs.root_name.as_deref(), Some("Root Override"));

    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("verify")
        .join(format!("p4-fs-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::create_dir_all(scratch.join("cache")).unwrap();
    let mut plugin = WasmFsPlugin::open(
        manifest,
        &fixture("samplefs.wasm"),
        HostOptions::new("samplefs", scratch.join("data"), scratch.join("cache")),
    )
    .expect("samplefs opens");

    // The manifest's `[fs] root_name` overrides the guest's `root-name`.
    assert_eq!(plugin.root_name().unwrap(), "Root Override");
    let caps = plugin.capabilities().unwrap();
    assert!(caps.execute && caps.preview && caps.icons);
    assert!(!caps.get && !caps.put && !caps.delete && !caps.make_dir);

    // `max = 1`: the host must keep calling `listing.next` until it is empty.
    let root = plugin.list("\\", 1).unwrap();
    let names: Vec<&str> = root.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["docs", "readme.txt", "logo.bin"]);
    assert!(root[0].is_dir());
    let readme = &root[1];
    assert_eq!(readme.size, Some(42));
    assert!(!readme.attrs.directory);
    assert_eq!(readme.modified.unwrap().seconds, 1_767_225_600);
    assert!(root[2].attrs.readonly && root[2].attrs.executable);

    let docs = plugin.list("\\docs", 8).unwrap();
    let names: Vec<&str> = docs.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, ["guide.txt", "notes.md"]);
    assert!(
        plugin.list("\\missing", 8).is_err(),
        "not-found is a plugin error"
    );

    assert_eq!(
        plugin.execute("\\readme.txt", WasmFsVerb::Open).unwrap(),
        WasmExecResult::Done
    );
    assert_eq!(
        plugin.execute("\\docs", WasmFsVerb::Open).unwrap(),
        WasmExecResult::Navigate("\\docs\\".to_owned())
    );
    assert_eq!(
        plugin
            .execute("\\readme.txt", WasmFsVerb::Properties)
            .unwrap(),
        WasmExecResult::Done
    );
    assert!(
        plugin
            .execute("\\readme.txt", WasmFsVerb::Chmod("rw".into()))
            .is_err()
    );

    let preview = plugin
        .preview("\\readme.txt", 2, 2)
        .unwrap()
        .expect("preview image");
    assert_eq!(
        (preview.width, preview.height, preview.rgba.len()),
        (2, 2, 16)
    );
    assert!(plugin.preview("\\docs", 2, 2).unwrap().is_none());
    let icon = plugin.icon("\\docs", 16).unwrap().expect("icon image");
    assert_eq!((icon.width, icon.height, icon.rgba.len()), (1, 1, 4));

    plugin.disconnect("Root Override").unwrap();
    plugin.shutdown();
    assert!(plugin.is_shut_down());
    assert!(plugin.root_name().is_err(), "calls after shutdown fail");
    let _ = std::fs::remove_dir_all(&scratch);
}
