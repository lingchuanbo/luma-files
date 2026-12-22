//! Integration tests driving a real `wasm32-wasip2` filesystem component:
//! `tests/fixtures/samplefs.wasm`, built from `plugins/samplefs`.
//!
//! Covers the P4 slice (listing batches, verbs, previews, icons) and the
//! WASI-stream transfer and mutation slice (`get-file`, `put-file`,
//! `transfer-within`, `delete`, `make-dir`, `remove-dir`, `set-attrs`,
//! `set-times`) end to end through the host and the real guest component.

// Test code only: assertions and scratch-file setup are allowed to panic and
// to use synchronous std::fs directly (the workspace `disallowed_methods`
// lint targets app/UI code; see docs/testing.md §3).
#![allow(clippy::disallowed_methods, clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use nohrs_plugin_host::{
    HostOptions, PluginManifest, WasmExecResult, WasmFsAttrs, WasmFsPlugin, WasmFsVerb,
    WasmTimestamp,
};

const README_LEN: usize = 42;
const GUIDE_LEN: usize = 128;
const NOTES_LEN: usize = 64;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn manifest() -> PluginManifest {
    PluginManifest::from_toml_str(
        "[plugin]\nid = \"samplefs\"\nname = \"SampleFS\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"fs\"]\n[fs]\nroot_name = \"Root Override\"\n",
    )
    .expect("fs manifest is valid")
}

/// Open a fresh samplefs instance with its own scratch data/cache directory
/// under `target/verify/` (never the real profile).
fn open_samplefs(tag: &str) -> (WasmFsPlugin, PathBuf) {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("verify")
        .join(format!("p4-fs-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::create_dir_all(scratch.join("cache")).unwrap();
    let plugin = WasmFsPlugin::open(
        manifest(),
        &fixture("samplefs.wasm"),
        HostOptions::new("samplefs", scratch.join("data"), scratch.join("cache")),
    )
    .expect("samplefs opens");
    (plugin, scratch)
}

fn names(entries: &[nohrs_plugin_host::WasmFsEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.name.as_str()).collect()
}

#[test]
fn samplefs_lists_batches_runs_verbs_and_serves_images() {
    let (mut plugin, scratch) = open_samplefs("slice");
    // The manifest's `[fs] root_name` overrides the guest's `root-name`.
    assert_eq!(plugin.root_name().unwrap(), "Root Override");
    let caps = plugin.capabilities().unwrap();
    assert!(caps.execute && caps.preview && caps.icons);
    assert!(caps.get && caps.put && caps.resume);
    assert!(caps.rename && caps.copy_within && caps.delete);
    assert!(caps.make_dir && caps.remove_dir && caps.set_attrs && caps.set_times);

    // `max = 1`: the host must keep calling `listing.next` until it is empty.
    let root = plugin.list("\\", 1).unwrap();
    assert_eq!(names(&root), ["docs", "readme.txt", "logo.bin"]);
    assert!(root[0].is_dir());
    let readme = &root[1];
    assert_eq!(readme.size, Some(README_LEN as u64));
    assert!(!readme.attrs.directory);
    assert_eq!(readme.modified.unwrap().seconds, 1_767_225_600);
    assert!(root[2].attrs.readonly && root[2].attrs.executable);

    let docs = plugin.list("\\docs", 8).unwrap();
    assert_eq!(names(&docs), ["guide.txt", "notes.md"]);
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

#[test]
fn samplefs_get_file_serves_virtual_files_and_resumes() {
    let (mut plugin, scratch) = open_samplefs("get");

    let readme = plugin.get_file("\\readme.txt", 0).unwrap();
    assert_eq!(readme.len(), README_LEN);
    assert!(readme.starts_with(b"SampleFS virtual file: hello, LumaFiles!"));
    assert!(readme.ends_with(b"\n"));

    let guide = plugin.get_file("\\docs\\guide.txt", 0).unwrap();
    assert_eq!(guide.len(), GUIDE_LEN);
    assert!(guide.starts_with(b"SampleFS guide: move files with WASI streams."));
    let notes = plugin.get_file("\\docs\\notes.md", 0).unwrap();
    assert_eq!(notes.len(), NOTES_LEN);
    assert!(notes.starts_with(b"# SampleFS notes"));
    assert_eq!(
        plugin.get_file("\\logo.bin", 0).unwrap(),
        vec![0x4C, 0x46, 0x53, 0x01]
    );

    // Reading is repeatable and does not consume guest state.
    assert_eq!(plugin.get_file("\\readme.txt", 0).unwrap(), readme);

    // Resume: `offset` serves the tail of the same bytes.
    let tail = plugin.get_file("\\readme.txt", 10).unwrap();
    assert_eq!(tail, readme[10..]);
    assert!(
        plugin
            .get_file("\\readme.txt", README_LEN as u64)
            .unwrap()
            .is_empty()
    );
    assert!(
        plugin
            .get_file("\\readme.txt", README_LEN as u64 + 1)
            .is_err(),
        "an offset past the end is a plugin error"
    );
    assert!(
        plugin
            .get_file("\\readme.txt", nohrs_plugin_host::MAX_TRANSFER_BYTES + 1)
            .is_err(),
        "the host refuses offsets beyond its transfer cap before calling the guest"
    );

    // Missing files, directories and malformed paths are errors.
    assert!(plugin.get_file("\\missing.txt", 0).is_err());
    assert!(plugin.get_file("\\docs", 0).is_err());
    assert!(plugin.get_file("\\", 0).is_err());
    assert!(plugin.get_file("readme.txt", 0).is_err());
    assert!(plugin.get_file("\\docs\\..\\readme.txt", 0).is_err());

    plugin.shutdown();
    assert!(
        plugin.get_file("\\readme.txt", 0).is_err(),
        "calls after shutdown fail"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn samplefs_put_file_stores_lists_overwrites_and_resumes() {
    let (mut plugin, scratch) = open_samplefs("put");
    assert_eq!(
        names(&plugin.list("\\", 8).unwrap()),
        ["docs", "readme.txt", "logo.bin"]
    );

    // New upload at offset 0 appears in the listing and reads back exactly.
    plugin
        .put_file("\\upload.txt", b"hello upload", false, 0)
        .expect("new upload");
    let root = plugin.list("\\", 8).unwrap();
    assert_eq!(
        names(&root),
        ["docs", "readme.txt", "logo.bin", "upload.txt"],
        "uploaded files are listed after the defaults"
    );
    let uploaded = root.last().unwrap();
    assert_eq!(uploaded.size, Some(12));
    assert!(!uploaded.is_dir());
    assert!(!uploaded.attrs.readonly && !uploaded.attrs.executable);
    assert_eq!(plugin.get_file("\\upload.txt", 0).unwrap(), b"hello upload");

    // Existing files are protected unless `overwrite` is set.
    assert!(
        plugin
            .put_file("\\upload.txt", b"clobber", false, 0)
            .is_err(),
        "put without overwrite must not replace an existing file"
    );
    assert_eq!(plugin.get_file("\\upload.txt", 0).unwrap(), b"hello upload");
    assert!(
        plugin
            .put_file("\\readme.txt", b"clobber", false, 0)
            .is_err(),
        "default files are protected the same way"
    );
    assert_eq!(
        plugin.get_file("\\readme.txt", 0).unwrap().len(),
        README_LEN
    );

    plugin
        .put_file("\\upload.txt", b"replaced!", true, 0)
        .expect("overwrite");
    assert_eq!(plugin.get_file("\\upload.txt", 0).unwrap(), b"replaced!");
    let size = plugin
        .list("\\", 8)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "upload.txt")
        .and_then(|entry| entry.size);
    assert_eq!(size, Some(9), "listing size follows the replaced bytes");

    // Resume: bytes are written from `offset` and keep the prefix.
    plugin
        .put_file("\\upload.txt", b" more", false, 9)
        .expect("resume upload");
    assert_eq!(
        plugin.get_file("\\upload.txt", 0).unwrap(),
        b"replaced! more"
    );
    assert!(
        plugin.put_file("\\upload.txt", b"x", false, 100).is_err(),
        "a resume offset past the end is an error"
    );
    assert!(
        plugin.put_file("\\nope\\x", b"x", false, 100).is_err(),
        "a resume on a missing file is an error"
    );

    // Uploads can go into existing directories, including binary data.
    plugin
        .put_file("\\docs\\uploaded.bin", &[0, 1, 2, 3, 255], false, 0)
        .expect("upload into docs");
    assert_eq!(
        names(&plugin.list("\\docs", 8).unwrap()),
        ["guide.txt", "notes.md", "uploaded.bin"]
    );
    assert_eq!(
        plugin.get_file("\\docs\\uploaded.bin", 0).unwrap(),
        vec![0, 1, 2, 3, 255]
    );

    // Missing parent directories, directory targets and bad paths are errors.
    assert!(plugin.put_file("\\missing\\x.txt", b"x", false, 0).is_err());
    assert!(plugin.put_file("\\docs", b"x", true, 0).is_err());
    assert!(plugin.put_file("\\", b"x", true, 0).is_err());
    assert!(plugin.put_file("relative.txt", b"x", false, 0).is_err());
    let too_big = usize::try_from(nohrs_plugin_host::MAX_TRANSFER_BYTES + 1).unwrap();
    assert!(
        plugin
            .put_file("\\big.bin", &vec![0u8; too_big], true, 0)
            .is_err(),
        "the host refuses uploads beyond its size cap before calling the guest"
    );

    // Failed uploads left the earlier state intact.
    assert_eq!(
        plugin.get_file("\\upload.txt", 0).unwrap(),
        b"replaced! more"
    );

    plugin.shutdown();
    assert!(
        plugin.put_file("\\late.txt", b"x", false, 0).is_err(),
        "calls after shutdown fail"
    );
    assert!(plugin.get_file("\\late.txt", 0).is_err());
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn samplefs_transfer_within_delete_dirs_attrs_and_times() {
    let (mut plugin, scratch) = open_samplefs("mutations");
    let readme = plugin.get_file("\\readme.txt", 0).unwrap();

    // Copy inside the same directory.
    plugin
        .transfer_within("\\readme.txt", "\\readme-copy.txt", false, false)
        .expect("copy readme");
    assert!(names(&plugin.list("\\", 8).unwrap()).contains(&"readme-copy.txt"));
    assert_eq!(
        plugin.get_file("\\readme-copy.txt", 0).unwrap(),
        readme,
        "a copy carries the same bytes"
    );

    // Existing targets need `overwrite`; moving removes the source.
    assert!(
        plugin
            .transfer_within("\\readme.txt", "\\readme-copy.txt", false, false)
            .is_err()
    );
    plugin
        .transfer_within("\\readme.txt", "\\readme-copy.txt", false, true)
        .expect("copy over an existing file");
    plugin
        .transfer_within("\\readme-copy.txt", "\\docs\\readme-copy.txt", true, false)
        .expect("move into docs");
    let root = names_owned(&plugin.list("\\", 8).unwrap());
    assert!(!root.iter().any(|name| name == "readme-copy.txt"));
    let docs = names_owned(&plugin.list("\\docs", 8).unwrap());
    assert!(docs.iter().any(|name| name == "readme-copy.txt"));
    assert_eq!(
        plugin.get_file("\\docs\\readme-copy.txt", 0).unwrap(),
        readme
    );
    assert!(plugin.get_file("\\readme-copy.txt", 0).is_err());
    assert!(
        plugin
            .transfer_within("\\nope.txt", "\\x.txt", false, false)
            .is_err()
    );
    assert!(
        plugin
            .transfer_within("\\docs", "\\docs2", false, false)
            .is_err()
    );

    // Directories: make, upload into, refuse non-empty removal, then remove.
    plugin.make_dir("\\newdir").expect("make-dir");
    assert!(
        plugin.make_dir("\\newdir").is_err(),
        "make-dir never overwrites"
    );
    assert!(plugin.make_dir("\\missing\\child").is_err());
    let newdir = plugin.list("\\", 8).unwrap();
    let entry = newdir.iter().find(|entry| entry.name == "newdir").unwrap();
    assert!(entry.is_dir());
    assert!(entry.attrs.directory);
    plugin
        .put_file("\\newdir\\inside.txt", b"inside", false, 0)
        .expect("upload into the new dir");
    assert_eq!(names(&plugin.list("\\newdir", 8).unwrap()), ["inside.txt"]);
    assert!(
        plugin.remove_dir("\\newdir").is_err(),
        "a non-empty directory cannot be removed"
    );
    assert!(plugin.remove_dir("\\docs").is_err());
    assert!(plugin.remove_dir("\\missing").is_err());

    // Delete removes one file; it refuses directories and missing paths.
    plugin
        .delete("\\newdir\\inside.txt")
        .expect("delete inside.txt");
    assert!(plugin.get_file("\\newdir\\inside.txt", 0).is_err());
    assert!(plugin.delete("\\newdir\\inside.txt").is_err());
    assert!(plugin.delete("\\docs").is_err());
    assert!(plugin.delete("\\newdir").is_err());
    plugin.remove_dir("\\newdir").expect("remove the empty dir");
    assert!(plugin.list("\\newdir", 8).is_err());
    assert!(
        !names_owned(&plugin.list("\\", 8).unwrap())
            .iter()
            .any(|name| name == "newdir")
    );

    // Attributes are replaced and reflected by the next listing.
    let attrs = WasmFsAttrs {
        readonly: true,
        hidden: true,
        archive: true,
        ..WasmFsAttrs::default()
    };
    plugin.set_attrs("\\readme.txt", attrs).expect("set-attrs");
    let readme_entry = plugin
        .list("\\", 8)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "readme.txt")
        .unwrap();
    assert!(readme_entry.attrs.readonly && readme_entry.attrs.hidden && readme_entry.attrs.archive);
    assert!(!readme_entry.attrs.directory && !readme_entry.attrs.executable);
    assert!(plugin.set_attrs("\\missing.txt", attrs).is_err());
    assert!(
        plugin
            .set_attrs("\\readme.txt", WasmFsAttrs::default())
            .is_ok(),
        "clearing the flags is allowed"
    );

    // Timestamps: supplied fields replace, `None` leaves the old value alone.
    let modified = WasmTimestamp {
        seconds: 1_800_000_000,
        nanoseconds: 123,
    };
    let created = WasmTimestamp {
        seconds: 1_700_000_000,
        nanoseconds: 0,
    };
    let accessed = WasmTimestamp {
        seconds: 1_750_000_000,
        nanoseconds: 7,
    };
    plugin
        .set_times(
            "\\readme.txt",
            Some(modified),
            Some(created),
            Some(accessed),
        )
        .expect("set-times");
    let entry = plugin
        .list("\\", 8)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "readme.txt")
        .unwrap();
    assert_eq!(entry.modified, Some(modified));
    assert_eq!(entry.created, Some(created));
    assert_eq!(entry.accessed, Some(accessed));

    let later = WasmTimestamp {
        seconds: 1_900_000_000,
        nanoseconds: 0,
    };
    plugin
        .set_times("\\readme.txt", None, Some(later), None)
        .expect("partial set-times");
    let entry = plugin
        .list("\\", 8)
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "readme.txt")
        .unwrap();
    assert_eq!(entry.modified, Some(modified), "None leaves modified alone");
    assert_eq!(entry.created, Some(later), "Some replaces created");
    assert_eq!(entry.accessed, Some(accessed), "None leaves accessed alone");
    assert!(
        plugin
            .set_times("\\missing.txt", Some(modified), None, None)
            .is_err()
    );

    // The readme bytes and size survive attribute/time edits.
    assert_eq!(plugin.get_file("\\readme.txt", 0).unwrap(), readme);

    plugin.shutdown();
    assert!(plugin.delete("\\readme.txt").is_err());
    assert!(plugin.make_dir("\\x").is_err());
    assert!(
        plugin
            .set_attrs("\\readme.txt", WasmFsAttrs::default())
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

fn names_owned(entries: &[nohrs_plugin_host::WasmFsEntry]) -> Vec<String> {
    entries.iter().map(|entry| entry.name.clone()).collect()
}
