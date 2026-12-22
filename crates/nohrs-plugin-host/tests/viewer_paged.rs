//! Integration test that drives the `paged` document path of a real
//! `wasm32-wasip2` viewer component: `tests/fixtures/pagepeek.wasm` is built
//! from `plugins/pagepeek` (the committed PagePeek example) against the shared
//! WIT. It covers `open_file` → `WasmDocument::Paged`, `content`, and
//! `render_page` for every page plus the out-of-range and requested-size cases.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use nohrs_plugin_host::{
    HostOptions, PluginManifest, ViewerOptions, WasmDocument, WasmImage, WasmSearchFlags,
    WasmViewer,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn paged_document(document: &WasmDocument) -> (u32, u32, u32) {
    match document {
        WasmDocument::Paged {
            page_count,
            page_width,
            page_height,
        } => (*page_count, *page_width, *page_height),
        other => panic!("expected a paged document, got {other:?}"),
    }
}

fn assert_page(image: &WasmImage, width: u32, height: u32, page: u32) {
    assert_eq!((image.width, image.height), (width, height), "page {page}");
    assert_eq!(
        image.rgba.len(),
        (width as usize) * (height as usize) * 4,
        "page {page} pixel buffer"
    );
    assert!(
        image.rgba.as_chunks::<4>().1.is_empty()
            && image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 0xff),
        "page {page} must be opaque straight RGBA"
    );
}

#[test]
fn pagepeek_opens_a_paged_document_and_renders_distinct_pages() {
    let manifest = PluginManifest::from_toml_str(
        "[plugin]\nid = \"pagepeek\"\nname = \"PagePeek\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"viewer\"]\n[viewer]\ndetect = 'EXT=\"PAGES\"'\nuse_in = [\"viewer\", \"quick_view\"]\n",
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
        .join(format!("p4-paged-viewer-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::create_dir_all(scratch.join("cache")).unwrap();
    let sample = scratch.join("demo.pages");
    let mut sample_file = std::fs::File::create(&sample).unwrap();
    sample_file.write_all(b"paged viewer fixture\n").unwrap();
    let empty = scratch.join("empty.pages");
    std::fs::File::create(&empty).unwrap();

    let mut viewer = WasmViewer::open(
        manifest,
        &fixture("pagepeek.wasm"),
        HostOptions::new("pagepeek", scratch.join("data"), scratch.join("cache")),
    )
    .expect("pagepeek opens");
    assert_eq!(viewer.detect_string().unwrap(), "EXT=\"PAGES\"");

    assert!(
        viewer.open_file(&empty, ViewerOptions::default()).is_err(),
        "PagePeek refuses an empty .pages file"
    );

    let document = viewer
        .open_file(&sample, ViewerOptions::default())
        .expect("pagepeek opens demo.pages");
    assert_eq!(paged_document(&document), (3, 320, 200));
    let (page_count, page_width, page_height) = paged_document(&document);

    let content = viewer.content().expect("paged session keeps its content");
    assert_eq!(paged_document(&content), (3, 320, 200));

    let mut pages = Vec::new();
    for index in 0..page_count {
        let image = viewer
            .render_page(index, page_width, page_height)
            .unwrap_or_else(|error| panic!("page {} renders: {error}", index + 1));
        assert_page(&image, page_width, page_height, index + 1);
        pages.push(image);
    }

    // The three themes differ in their top-left pixels and in their full
    // pixel buffers, so the window really shows three different pages.
    for (left, right) in [(0, 1), (1, 2), (0, 2)] {
        assert_ne!(
            pages[left].rgba[..3],
            pages[right].rgba[..3],
            "pages {} and {} have different backgrounds",
            left + 1,
            right + 1
        );
        assert_ne!(
            pages[left].rgba,
            pages[right].rgba,
            "pages {} and {} have different pixels",
            left + 1,
            right + 1
        );
    }

    // `render-page` honours the size the host asks for.
    let small = viewer.render_page(0, 160, 100).expect("page 1 at 160x100");
    assert_page(&small, 160, 100, 1);
    assert!(
        viewer
            .render_page(page_count, page_width, page_height)
            .is_err()
    );

    assert!(viewer.rows_at(0, 10).unwrap().is_empty());
    assert_eq!(
        viewer
            .search("page", WasmSearchFlags::default(), None)
            .unwrap(),
        None
    );
    viewer.set_options(ViewerOptions::default()).unwrap();

    viewer.close_session();
    assert!(viewer.content().is_err(), "closing ends the session");
    viewer.shutdown();
    assert!(viewer.is_shut_down());
    let _ = std::fs::remove_dir_all(&scratch);
}
