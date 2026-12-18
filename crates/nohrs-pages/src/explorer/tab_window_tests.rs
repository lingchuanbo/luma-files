// Test fixtures write files directly; the synchronous-fs ban targets app code.
#![allow(clippy::disallowed_methods)]

use super::{ExplorerPage, PaneSnapshot, SESSION_KEY, SessionSnapshot, TabMetadata};
use crate::explorer::{ExplorerPane, types::ViewMode};
use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use gpui_component::resizable::ResizableState;
use nohrs_core::config::SplitDirection;
use nohrs_services::fs::{listing::FileEntryDto, trash::Ledger as TrashLedger};
use nohrs_store::{KvStore, RedbKvStore, StoreLogConfig};
use std::sync::Arc;

fn page_window(cx: &mut TestAppContext) -> (Entity<ExplorerPage>, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    cx.add_window_view(|window, cx| {
        let state = cx.new(|_| ResizableState::default());
        ExplorerPage::new(state, None, None, TrashLedger::KeptByOs, false, window, cx)
    })
}

fn start_tab_drag(cx: &mut VisualTestContext) {
    let first = cx.debug_bounds("tab-0-0").expect("first tab").center();
    cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        first + point(px(10.0), px(0.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
}

#[gpui::test]
fn tab_drag_target_hides_on_return_to_the_strip(cx: &mut TestAppContext) {
    let (page, cx) = page_window(cx);
    page.update_in(cx, |page, window, cx| page.test_new_tab(0, window, cx));
    cx.run_until_parked();
    start_tab_drag(cx);
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    let second = cx.debug_bounds("tab-0-1").expect("second tab").center();
    cx.simulate_mouse_move(second, MouseButton::Left, Modifiers::default());
    assert!(cx.debug_bounds("tab-tear-off-0").is_none());
    let content = cx.debug_bounds("pane-content-0").expect("content");
    cx.simulate_mouse_move(content.center(), MouseButton::Left, Modifiers::default());
    let target = cx
        .debug_bounds("tab-tear-off-0")
        .expect("window target over content");
    assert_eq!(content, target);
    cx.simulate_mouse_move(second, MouseButton::Left, Modifiers::default());
    assert!(cx.debug_bounds("tab-tear-off-0").is_none());
    cx.simulate_mouse_up(second, MouseButton::Left, Modifiers::default());
    assert!(!cx.update(|_, cx| cx.has_active_drag()));
}

#[gpui::test]
fn tab_bar_blank_reorders_to_the_end(cx: &mut TestAppContext) {
    let (page, cx) = page_window(cx);
    let dragged = page.update_in(cx, |page, window, cx| {
        page.test_new_tab(0, window, cx);
        page.test_new_tab(0, window, cx);
        page.group.tab(0, 0).expect("first tab").entity_id()
    });
    cx.run_until_parked();
    start_tab_drag(cx);
    let blank = cx
        .debug_bounds("tab-bar-drag-0")
        .expect("blank tab strip")
        .center();
    cx.simulate_mouse_move(blank, MouseButton::Left, Modifiers::default());
    assert!(cx.debug_bounds("tab-tear-off-0").is_none());
    cx.simulate_mouse_up(blank, MouseButton::Left, Modifiers::default());
    page.read_with(cx, |page, _| {
        assert_eq!(3, page.group.tab_count(0));
        assert_eq!(dragged, page.group.tab(0, 2).expect("last tab").entity_id());
    });
}

#[gpui::test]
fn listing_drop_requests_the_dragged_folder_once(cx: &mut TestAppContext) {
    let (page, cx) = page_window(cx);
    let requested = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    crate::multi_window::install({
        let requested = requested.clone();
        move |_, path| {
            requested.borrow_mut().push(path);
            None
        }
    });
    let folder = page.update_in(cx, |page, window, cx| {
        page.test_new_tab(0, window, cx);
        page.tab_cwd(0, 0, cx).expect("first folder")
    });
    cx.run_until_parked();
    start_tab_drag(cx);
    let listing = cx.debug_bounds("pane-content-0").expect("content").center();
    cx.simulate_mouse_move(listing, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(listing, MouseButton::Left, Modifiers::default());
    assert_eq!(vec![folder], *requested.borrow());
    assert!(cx.debug_bounds("tab-tear-off-0").is_none());
    page.read_with(cx, |page, _| assert_eq!(2, page.group.tab_count(0)));
}

// An entry inside an archive is dragged out as an in-app drag and dropped on
// the other pane's listing (not on a folder row): it unpacks into that pane's
// folder. Dropping onto a pane's own listing is the normal case, so the guard
// against dropping back into the archive must not treat the target pane's
// folder as "already there".
#[gpui::test]
async fn archive_entry_drops_into_the_other_panes_folder(cx: &mut TestAppContext) {
    use std::io::Write as _;

    let dir = tempfile::tempdir().expect("temp folder");
    let root = dir.path();
    let target = root.join("target");
    std::fs::create_dir(&target).expect("target folder");
    let archive_path = root.join("pacote.zip");
    {
        let file = std::fs::File::create(&archive_path).expect("zip file");
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("leiame.txt", options).expect("entry");
        zip.write_all(b"oi").expect("write entry");
        zip.finish().expect("finish archive");
    }
    let archive = crate::explorer::archive::location(&archive_path.to_string_lossy(), "");
    let target_folder = target.to_string_lossy().to_string();

    let (page, cx) = page_window(cx);
    page.update_in(cx, |page, window, cx| {
        page.split(SplitDirection::Vertical, window, cx);
        let right = page.pane(1).entity_id().as_u64();
        page.navigate_tab(right, target_folder.clone(), None, window, cx);
        let left = page.pane(0).entity_id().as_u64();
        page.navigate_tab(left, archive.clone(), None, window, cx);
    });
    cx.run_until_parked();
    page.read_with(cx, |page, cx| {
        assert_eq!(page.pane_cwd(0, cx).as_deref(), Some(archive.as_str()));
        assert_eq!(
            page.pane_cwd(1, cx).as_deref(),
            Some(target_folder.as_str())
        );
    });

    let row = cx
        .debug_bounds("list-row-0")
        .expect("the archive entry row")
        .center();
    let destination = cx
        .debug_bounds("pane-content-1")
        .expect("the other pane")
        .center();
    cx.simulate_mouse_down(row, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        row + point(px(12.0), px(0.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    assert!(
        cx.update(|_, cx| cx.has_active_drag()),
        "an archive row starts an in-app drag instead of a shell drag with no path"
    );
    cx.simulate_mouse_move(destination, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(destination, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(target.join("leiame.txt"))
            .expect("entry unpacked in the other pane"),
        "oi"
    );
}

#[gpui::test]
fn single_tab_window_discards_restored_panes_and_protected_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let folder = std::env::current_dir()
        .expect("workspace folder")
        .to_string_lossy()
        .into_owned();
    let protected = TabMetadata {
        pinned: true,
        resident: true,
        locked: true,
        open_folders_in_new_tab: true,
        ..Default::default()
    };
    let snapshot = SessionSnapshot {
        panes: vec![
            PaneSnapshot {
                tabs: vec![folder.clone(); 3],
                active_tab: 2,
                tab_metadata: vec![protected; 3]
            };
            2
        ],
        active_pane: 1,
        direction: SplitDirection::Horizontal,
    };
    let store: Arc<dyn KvStore> =
        Arc::new(RedbKvStore::open_in_memory(&StoreLogConfig::default()).expect("store"));
    store
        .put(
            &SESSION_KEY,
            &serde_json::to_vec(&snapshot).expect("session"),
        )
        .expect("saved session");
    for restore_tabs in [false, true] {
        let window = cx.add_window(|window, cx| {
            let state = cx.new(|_| ResizableState::default());
            ExplorerPage::new(
                state,
                None,
                Some(store.clone()),
                TrashLedger::KeptByOs,
                restore_tabs,
                window,
                cx,
            )
        });
        window
            .update(cx, |page, window, cx| {
                assert_eq!(2, page.group.pane_count());
                assert_eq!(3, page.group.tab_count(0));
                page.open_single_tab_path(folder.clone(), None, window, cx);
                assert_eq!(1, page.group.pane_count());
                assert_eq!(1, page.group.tab_count(0));
                assert_eq!(1, page.subscription_count());
                assert_eq!(Some(folder.clone()), page.tab_cwd(0, 0, cx));
                let tab = page.group.active_pane();
                assert_eq!(
                    TabMetadata::default(),
                    page.group.tab_metadata(tab.entity_id())
                );
                assert!(!tab.read(cx).open_folders_in_new_tab);
            })
            .expect("new window");
    }
}

fn prepare_listing(page: &mut ExplorerPane, fixed_header: bool) {
    page.cwd = "C:/width-test".into();
    page.loaded = true;
    page.sidebar_visible = false;
    page.preview_visible = false;
    page.fixed_header = fixed_header;
    page.view_mode = ViewMode::List;
    page.zebra_rows = true;
    page.selection_outline = true;
    page.entries = vec![FileEntryDto {
        name: "width-test.txt".into(),
        path: "C:/width-test/width-test.txt".into(),
        kind: "file".into(),
        size: 1,
        modified: 0,
    }];
    page.apply_filter();
    page.select_single(0);
}

#[gpui::test]
fn listing_rows_and_header_fill_the_viewport_after_resize(cx: &mut TestAppContext) {
    let (page, cx) = page_window(cx);
    let pane = page.read_with(cx, |page, _| page.pane(0));
    for fixed_header in [false, true] {
        pane.update(cx, |pane, cx| {
            prepare_listing(pane, fixed_header);
            cx.notify();
        });
        for width in [1800.0, 1200.0, 640.0] {
            cx.simulate_resize(size(px(width), px(900.0)));
            cx.run_until_parked();
            let expected = pane.read_with(cx, |pane, _| {
                let viewport = pane.hit_boxes.listing().expect("listing bounds");
                px(pane.total_table_width()).max(viewport.size.width)
            });
            let row = cx.debug_bounds("list-row-0").expect("file row");
            let header = cx.debug_bounds("column-header-row").expect("column header");
            assert_eq!(
                expected,
                row.size.width,
                "row width at {width}px, fixed header={fixed_header}, bounds={:?}",
                pane.read_with(cx, |pane, _| pane.hit_boxes.listing())
            );
            assert_eq!(expected, header.size.width);
            pane.read_with(cx, |pane, _| {
                assert!(pane.listing_extent.width >= px(pane.total_table_width()))
            });
        }
    }
}
