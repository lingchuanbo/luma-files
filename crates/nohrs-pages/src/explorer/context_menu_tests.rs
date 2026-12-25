// Fixtures write files directly; the synchronous-fs ban targets app code.
#![allow(clippy::disallowed_methods)]

use super::*;
use crate::shell_menu::ItemKind;
use gpui::{TestAppContext, WindowHandle};
use gpui_component::{input::InputState, resizable::ResizableState};
use nohrs_services::fs::{listing::FileEntryDto, trash::Ledger};

fn explorer(cx: &mut TestAppContext) -> WindowHandle<ExplorerPane> {
    cx.update(gpui_component::init);
    cx.add_window(|window, cx| {
        let resizable = cx.new(|_| ResizableState::default());
        let search = cx.new(|cx| InputState::new(window, cx));
        ExplorerPane::new(resizable, search, None, Ledger::KeptByOs, cx.focus_handle())
    })
}

fn entry(name: &str, kind: &str) -> FileEntryDto {
    FileEntryDto {
        name: name.into(),
        path: format!("C:/menu-test/{name}"),
        kind: kind.into(),
        size: 0,
        modified: 0,
    }
}

fn item(menu: &OpenMenu, command: Command) -> Option<&MenuItem> {
    menu.items.iter().find(|item| item.id == command as u32)
}

fn submenu<'a>(menu: &'a OpenMenu, label: &str) -> Option<&'a MenuItem> {
    menu.items.iter().find(|item| item.label == label)
}

fn children(item: &MenuItem) -> &[MenuItem] {
    match &item.kind {
        ItemKind::Submenu(children) => children,
        _ => panic!("not a submenu: {}", item.label),
    }
}

#[gpui::test]
fn item_menu_is_ready_synchronously_without_a_shell_session(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.filtered_entries = vec![entry("folder", "dir")];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane
                .context_menu
                .as_ref()
                .expect("menu ready without pumping tasks");
            assert!(menu.session.is_none());
            assert_eq!(4, menu.quick.len());
            let ids: Vec<u32> = menu.items.iter().map(|item| item.id).collect();
            let labels: Vec<String> = menu
                .items
                .iter()
                .map(|item| format!("{}({})", item.label, item.id))
                .collect();
            for command in [
                Command::OpenSelection,
                Command::BatchRename,
                Command::SpaceMapSelection,
                Command::MoreOptions,
            ] {
                assert!(
                    ids.contains(&(command as u32)),
                    "{command:?} missing; the menu holds {labels:?}"
                );
            }
            let MenuPurpose::Listing {
                target: Target::Items(paths),
                one_folder,
                extended,
            } = &menu.purpose
            else {
                panic!("original Shell target must be retained")
            };
            assert_eq!(&vec!["C:/menu-test/folder".to_owned()], paths);
            assert!(*one_folder && !*extended);
        })
        .unwrap();
}

#[gpui::test]
fn background_menu_is_ready_without_shell_and_keeps_common_commands(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.open_context_menu(None, false, window, cx);
            let menu = pane.context_menu.as_ref().expect("background menu ready");
            assert!(menu.session.is_none());
            assert!(menu.quick.is_empty());
            for command in [
                Command::Refresh,
                Command::Paste,
                Command::NewFolder,
                Command::MoreOptions,
            ] {
                assert!(menu.items.iter().any(|item| item.id == command as u32));
            }
            let MenuPurpose::Listing {
                target: Target::Background(path),
                ..
            } = &menu.purpose
            else {
                panic!("background target must be retained for more options")
            };
            assert_eq!("C:/menu-test", path);
        })
        .unwrap();
}

#[gpui::test]
fn own_open_command_opens_all_selected_regular_files(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            super::super::navigation::OPENED_WITH_DEFAULT_APP
                .with(|paths| paths.borrow_mut().clear());
            pane.filtered_entries = vec![entry("first.txt", "file"), entry("second.txt", "file")];
            pane.select_all();
            pane.open_context_menu(Some(0), false, window, cx);
            pane.choose_menu_item(Command::OpenSelection as u32, window, cx);
            assert!(pane.context_menu.is_none());
            super::super::navigation::OPENED_WITH_DEFAULT_APP.with(|paths| {
                assert_eq!(
                    vec!["C:/menu-test/first.txt", "C:/menu-test/second.txt"],
                    *paths.borrow()
                );
            });
        })
        .unwrap();
}

#[test]
fn quick_actions_preserve_common_file_operations() {
    let commands: Vec<_> = quick_actions()
        .into_iter()
        .map(|action| action.id)
        .collect();
    assert_eq!(
        vec![
            Command::Cut as u32,
            Command::Copy as u32,
            Command::Rename as u32,
            Command::Delete as u32
        ],
        commands
    );
}

// The listing's menu, as Pulse's item menu reads: the ways to open, copy path,
// search and properties near the top; the archivers' rows collapsed into one
// "Compress" flyout.
#[gpui::test]
fn the_item_menu_offers_the_ways_to_open_and_one_compress_flyout(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.filtered_entries = vec![entry("folder", "dir")];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");

            for command in [
                Command::OpenSelection,
                Command::OpenInNewTab,
                Command::CopyPath,
                Command::SearchCurrentFolder,
                Command::Properties,
            ] {
                let row = item(menu, command).unwrap_or_else(|| panic!("{command:?} missing"));
                assert!(row.enabled, "{command:?} must be offered for a folder");
            }
            let copy_path = item(menu, Command::CopyPath).expect("copy path");
            assert_eq!(
                copy_path.shortcut.as_deref(),
                Some(keys_of(Action::CopyPath)),
                "the row shows Explorer's Copy Path key"
            );

            let open_with = submenu(menu, t!("Abrir com")).expect("open-with flyout");
            let ids: Vec<u32> = children(open_with).iter().map(|item| item.id).collect();
            assert!(ids.contains(&(Command::OpenTerminalHere as u32)));
            assert!(ids.contains(&(Command::OpenExplorerHere as u32)));
            // A folder has no "choose how to open": that dialog is for a file.
            assert!(!ids.contains(&(Command::OpenWithDialog as u32)));

            // One "Compress" flyout holds every format the folder can take.
            let compress = submenu(menu, t!("Comprimir")).expect("compress flyout");
            let ids: Vec<u32> = children(compress).iter().map(|item| item.id).collect();
            assert_eq!(
                vec![
                    Command::CompressZipStandard as u32,
                    Command::Compress7z as u32,
                    Command::CompressZipFast as u32,
                    Command::CompressZipMax as u32,
                    Command::CompressTar as u32,
                    Command::CompressTarGz as u32,
                    Command::CompressIso as u32,
                ],
                ids
            );
        })
        .unwrap();
}

#[gpui::test]
fn a_file_menu_offers_choose_how_to_open_and_no_new_tab(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            // Even in a split the tab rows are folders-only: a file has no
            // folder of its own to show in the other pane either.
            pane.multi_pane = true;
            pane.filtered_entries = vec![entry("file.txt", "file")];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");

            assert!(
                item(menu, Command::OpenInNewTab).is_none(),
                "a file has no folder to open in a tab"
            );
            assert!(
                item(menu, Command::OpenInOtherPaneTab).is_none(),
                "a file has no folder to open in the other pane"
            );
            assert!(item(menu, Command::Properties).is_some_and(|row| row.enabled));

            let open_with = submenu(menu, t!("Abrir com")).expect("open-with flyout");
            let ids: Vec<u32> = children(open_with).iter().map(|item| item.id).collect();
            assert!(
                ids.contains(&(Command::OpenWithDialog as u32)),
                "the Shell's Open With dialog is offered for a file"
            );

            // A file gets the same built-in archive/ISO formats a folder gets.
            let compress = submenu(menu, t!("Comprimir")).expect("compress flyout");
            let ids: Vec<u32> = children(compress).iter().map(|item| item.id).collect();
            assert_eq!(
                vec![
                    Command::CompressZipStandard as u32,
                    Command::Compress7z as u32,
                    Command::CompressZipFast as u32,
                    Command::CompressZipMax as u32,
                    Command::CompressTar as u32,
                    Command::CompressTarGz as u32,
                    Command::CompressIso as u32,
                ],
                ids
            );
        })
        .unwrap();
}

// A split is what gives the row something to do, so a single pane leaves it
// out and the split's folder menu offers it, right after "open in new tab"
// and disabled for a selection that is not all folders.
#[gpui::test]
fn the_folder_menu_offers_the_other_pane_tab_only_in_a_split(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.filtered_entries = vec![entry("folder", "dir")];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");
            assert!(
                item(menu, Command::OpenInOtherPaneTab).is_none(),
                "without a split there is no other pane"
            );

            pane.multi_pane = true;
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");
            let row =
                item(menu, Command::OpenInOtherPaneTab).expect("the split offers the other pane");
            assert!(row.enabled, "a folder can be opened in the other pane");

            // The row sits with its sibling: the two are the first way to open.
            let labels: Vec<&str> = menu.items.iter().map(|item| item.label.as_str()).collect();
            let new_tab = labels
                .iter()
                .position(|label| *label == t!("Abrir em nova aba"))
                .expect("the new-tab row");
            let other_pane = labels
                .iter()
                .position(|label| *label == t!("Abrir em nova aba no outro painel"))
                .expect("the other-pane row");
            assert_eq!(other_pane, new_tab + 1, "right after it: {labels:?}");
        })
        .unwrap();
}

// The row lists are read from `[context_menu]`: hidden rows leave the menu,
// the configured order is kept, and a preset hides what it names.
#[test]
fn menu_rows_follow_the_configured_hidden_rows_and_order() {
    let defaults = menu_rows(MenuSurface::Folder, &config::ContextMenu::default());
    assert_eq!(defaults.first(), Some(&MenuRow::Open));
    assert_eq!(defaults.last(), Some(&MenuRow::MoreOptions));
    assert!(defaults.contains(&MenuRow::Compress));

    let menu = config::ContextMenu {
        hidden_folders: vec!["batch_rename".to_string(), "space_map".to_string()],
        order_folders: vec![
            "copy_path".to_string(),
            "open".to_string(),
            "more_options".to_string(),
        ],
        ..config::ContextMenu::default()
    };
    let rows = menu_rows(MenuSurface::Folder, &menu);
    assert!(!rows.contains(&MenuRow::BatchRename), "hidden row left out");
    assert!(!rows.contains(&MenuRow::SpaceMap), "hidden row left out");
    assert_eq!(rows.first(), Some(&MenuRow::Open), "open stays first");
    assert_eq!(
        rows.get(1),
        Some(&MenuRow::CopyPath),
        "the configured order is kept after the fixed row"
    );
    assert_eq!(rows.last(), Some(&MenuRow::MoreOptions));
    // Rows the saved order leaves out come back after it.
    assert!(rows.contains(&MenuRow::Compress));
    assert!(rows.contains(&MenuRow::OpenWith));

    // A fixed row cannot be hidden: the menu always keeps its way out.
    let menu = config::ContextMenu {
        hidden_files: vec!["open".to_string(), "more_options".to_string()],
        ..config::ContextMenu::default()
    };
    let rows = menu_rows(MenuSurface::File, &menu);
    assert!(rows.contains(&MenuRow::Open));
    assert!(rows.contains(&MenuRow::MoreOptions));
}

#[test]
fn presets_put_away_what_they_name() {
    let full = preset_hidden(config::MenuPreset::Full).expect("full is a preset");
    assert!(full.iter().all(Vec::is_empty));

    let standard = preset_hidden(config::MenuPreset::Standard).expect("standard is a preset");
    assert!(standard[0].contains(&"batch_rename"));
    assert!(standard[2].is_empty(), "the empty space keeps its rows");

    let slim = preset_hidden(config::MenuPreset::Slim).expect("slim is a preset");
    assert!(slim[0].contains(&"compress"));
    assert!(slim[2].contains(&"view"));

    assert!(preset_hidden(config::MenuPreset::Custom).is_none());
}

#[test]
fn a_dragged_row_lands_where_it_was_dropped() {
    let menu = config::ContextMenu::default();
    // Copy path dropped onto Compress takes its place, just before it.
    let order = order_after_drop(
        MenuSurface::File,
        &menu,
        MenuRow::CopyPath,
        MenuRow::Compress,
    );
    let copy = order.iter().position(|row| *row == MenuRow::CopyPath);
    let compress = order.iter().position(|row| *row == MenuRow::Compress);
    let (Some(copy), Some(compress)) = (copy, compress) else {
        panic!("both rows are still in the order");
    };
    assert_eq!(
        compress,
        copy + 1,
        "the dragged row sits right before its target"
    );
    assert_eq!(order.first(), Some(&MenuRow::Open), "open stays first");

    // A fixed row does not move, and dropping a row on itself changes nothing.
    let untouched = order_after_drop(MenuSurface::File, &menu, MenuRow::Open, MenuRow::Compress);
    assert_eq!(untouched, ordered_rows(MenuSurface::File, &menu));
    let same = order_after_drop(
        MenuSurface::File,
        &menu,
        MenuRow::Compress,
        MenuRow::Compress,
    );
    assert_eq!(same, ordered_rows(MenuSurface::File, &menu));
}

#[gpui::test]
fn the_menu_hides_the_rows_the_config_puts_away(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.filtered_entries = vec![entry("folder", "dir")];
            pane.context_menu_config.hidden_folders =
                vec!["batch_rename".to_string(), "workspaces".to_string()];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");
            assert!(
                item(menu, Command::BatchRename).is_none(),
                "a hidden row is left out"
            );
            assert!(
                !menu
                    .items
                    .iter()
                    .any(|item| item.label == t!("Espaços de trabalho")),
                "a hidden flyout is left out"
            );
            assert!(item(menu, Command::CopyPath).is_some(), "the rest stay");
        })
        .unwrap();
}

#[gpui::test]
fn the_menu_copies_the_selected_paths(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.filtered_entries = vec![entry("folder", "dir"), entry("file.txt", "file")];
            pane.select_all();
            pane.open_context_menu(Some(0), false, window, cx);
            pane.choose_menu_item(Command::CopyPath as u32, window, cx);
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default();
            assert_eq!("C:/menu-test/folder\nC:/menu-test/file.txt", text);
        })
        .unwrap();
}

#[gpui::test]
fn copy_path_gives_the_folder_on_screen_when_nothing_is_selected(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, _window, cx| {
            pane.cwd = "C:/menu-test".to_string();
            pane.filtered_entries = vec![entry("file.txt", "file")];
            // As after a click on empty space: no selection and no active row.
            pane.clear_selection();
            pane.copy_path(cx);
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default();
            assert_eq!(
                "C:/menu-test", text,
                "the shortcut always has a path to give"
            );

            // An entry picked still comes first.
            pane.select_single(0);
            pane.copy_path(cx);
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default();
            assert_eq!("C:/menu-test/file.txt", text);
        })
        .unwrap();
}

#[gpui::test]
fn the_background_menu_offers_search_and_the_folder_properties(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.open_context_menu(None, false, window, cx);
            let menu = pane.context_menu.as_ref().expect("background menu ready");
            for command in [Command::SearchCurrentFolder, Command::FolderProperties] {
                assert!(
                    item(menu, command).is_some_and(|row| row.enabled),
                    "{command:?} missing from the folder's own menu"
                );
            }
            let open_with = submenu(menu, t!("Abrir com")).expect("open-with flyout");
            let ids: Vec<u32> = children(open_with).iter().map(|item| item.id).collect();
            assert!(ids.contains(&(Command::OpenTerminalHere as u32)));
            assert!(ids.contains(&(Command::OpenExplorerHere as u32)));
        })
        .unwrap();
}

#[gpui::test]
fn the_select_flyout_offers_whole_list_and_relative_picks(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.filtered_entries = vec![
                entry("folder", "dir"),
                entry("a.txt", "file"),
                entry("b.txt", "file"),
                entry("a.png", "file"),
            ];
            pane.open_context_menu(Some(1), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("menu ready");
            let select = submenu(menu, t!("Selecionar")).expect("the Select flyout");
            let picks = children(select);
            for command in [
                Command::SelectAllRows,
                Command::InvertSelectionRows,
                Command::ClearSelectionRows,
                Command::SelectOddFiles,
                Command::SelectEvenFiles,
                Command::SelectSameName,
                Command::SelectSameExtension,
                Command::SelectToday,
                Command::SelectLastSevenDays,
                Command::SelectEmptyFiles,
            ] {
                assert!(
                    picks.iter().any(|item| item.id == command as u32),
                    "{command:?} missing from the Select flyout"
                );
            }
            let same_name = picks
                .iter()
                .find(|item| item.id == Command::SelectSameName as u32)
                .expect("the same-name pick");
            assert!(same_name.enabled, "a right-clicked file is a reference");
            let same_extension = picks
                .iter()
                .find(|item| item.id == Command::SelectSameExtension as u32)
                .expect("the same-extension pick");
            assert!(same_extension.enabled);
            let same_type = picks
                .iter()
                .find(|item| item.label == t!("Mesmo tipo"))
                .expect("the same-type flyout");
            let kind_ids: Vec<u32> = children(same_type).iter().map(|item| item.id).collect();
            let expected: Vec<u32> = (0..SELECT_KINDS.len() as u32)
                .map(|index| FIRST_SELECT_KIND + index)
                .collect();
            assert_eq!(kind_ids, expected, "one pick per file kind");
        })
        .unwrap();
}

#[gpui::test]
fn a_folder_menu_offers_delete_empty_folders_but_a_drive_root_does_not(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.filtered_entries = vec![entry("folder", "dir")];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("folder menu ready");
            assert!(
                item(menu, Command::DeleteEmptyDirs).is_some_and(|row| row.enabled),
                "a folder offers the cleanup"
            );
            let select = submenu(menu, t!("Selecionar")).expect("the Select flyout");
            let same_name = children(select)
                .iter()
                .find(|item| item.id == Command::SelectSameName as u32)
                .expect("the same-name pick");
            assert!(
                !same_name.enabled,
                "a folder is not a file reference for the relative picks"
            );

            #[cfg(windows)]
            {
                pane.filtered_entries = vec![FileEntryDto {
                    name: "D:".into(),
                    path: "D:/".into(),
                    kind: "dir".into(),
                    size: 0,
                    modified: 0,
                }];
                pane.open_context_menu(Some(0), false, window, cx);
                let menu = pane.context_menu.as_ref().expect("drive menu ready");
                assert!(
                    item(menu, Command::DeleteEmptyDirs).is_none(),
                    "a drive root is not pruned"
                );
            }
        })
        .unwrap();
}

#[gpui::test]
fn selection_commands_pick_rows_and_keep_the_clicked_row_as_reference(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.filtered_entries = vec![
                entry("folder", "dir"),
                entry("a.txt", "file"),
                entry("b.txt", "file"),
                entry("c.txt", "file"),
                entry("a.png", "file"),
            ];
            let selected = |pane: &ExplorerPane| pane.selected_paths();

            // Right-click a.txt: same name takes a.txt and a.png (any extension).
            pane.open_context_menu(Some(1), false, window, cx);
            pane.choose_menu_item(Command::SelectSameName as u32, window, cx);
            assert_eq!(selected(pane), ["C:/menu-test/a.txt", "C:/menu-test/a.png"]);
            assert_eq!(pane.active_path.as_deref(), Some("C:/menu-test/a.txt"));

            // Right-click a.txt inside that selection: it becomes the reference
            // again, and same extension takes the .txt files.
            pane.open_context_menu(Some(1), false, window, cx);
            assert_eq!(pane.active_path.as_deref(), Some("C:/menu-test/a.txt"));
            pane.choose_menu_item(Command::SelectSameExtension as u32, window, cx);
            assert_eq!(
                selected(pane),
                [
                    "C:/menu-test/a.txt",
                    "C:/menu-test/b.txt",
                    "C:/menu-test/c.txt"
                ]
            );

            // Odd/even count files only, in displayed order: the folder is not
            // counted and never picked.
            pane.open_context_menu(Some(3), false, window, cx);
            pane.choose_menu_item(Command::SelectOddFiles as u32, window, cx);
            assert_eq!(selected(pane), ["C:/menu-test/a.txt", "C:/menu-test/c.txt"]);
            pane.open_context_menu(Some(4), false, window, cx);
            pane.choose_menu_item(Command::SelectEvenFiles as u32, window, cx);
            assert_eq!(selected(pane), ["C:/menu-test/b.txt", "C:/menu-test/a.png"]);

            // The same-type flyout picks through its own id range.
            pane.open_context_menu(Some(1), false, window, cx);
            pane.choose_menu_item(FIRST_SELECT_KIND, window, cx);
            assert_eq!(selected(pane), ["C:/menu-test/a.png"]);

            // Whole-list picks: clear, then all rows including the folder.
            pane.open_context_menu(Some(1), false, window, cx);
            pane.choose_menu_item(Command::ClearSelectionRows as u32, window, cx);
            assert!(selected(pane).is_empty());
            pane.open_context_menu(Some(1), false, window, cx);
            pane.choose_menu_item(Command::SelectAllRows as u32, window, cx);
            assert_eq!(selected(pane).len(), 5);
        })
        .unwrap();
}

#[gpui::test]
async fn delete_empty_folders_from_the_menu_is_offered_for_a_folder_and_prunes_it(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let branch = dir.path().join("branch");
    let empty_folder = dir.path().join("empty-folder");
    std::fs::create_dir_all(branch.join("empty-a")).unwrap();
    std::fs::create_dir_all(branch.join("empty-b").join("nested")).unwrap();
    std::fs::write(branch.join("keep.txt"), "keep").unwrap();
    std::fs::create_dir_all(&empty_folder).unwrap();
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dir.path().to_string_lossy().to_string();
            pane.filtered_entries = vec![
                FileEntryDto {
                    name: "branch".into(),
                    path: branch.to_string_lossy().to_string(),
                    kind: "dir".into(),
                    size: 0,
                    modified: 0,
                },
                FileEntryDto {
                    name: "empty-folder".into(),
                    path: empty_folder.to_string_lossy().to_string(),
                    kind: "dir".into(),
                    size: 0,
                    modified: 0,
                },
            ];
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("folder menu ready");
            assert!(
                item(menu, Command::DeleteEmptyDirs).is_some_and(|row| row.enabled),
                "the folder menu offers the empty-directory cleanup"
            );
            pane.choose_menu_item(Command::DeleteEmptyDirs as u32, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!branch.join("empty-a").exists());
    assert!(!branch.join("empty-b").exists());
    assert!(branch.join("keep.txt").exists(), "files are untouched");
    assert!(branch.exists(), "the folder still holds a file");

    window
        .update(cx, |pane, window, cx| {
            pane.cwd = dir.path().to_string_lossy().to_string();
            pane.filtered_entries = vec![FileEntryDto {
                name: "empty-folder".into(),
                path: empty_folder.to_string_lossy().to_string(),
                kind: "dir".into(),
                size: 0,
                modified: 0,
            }];
            pane.open_context_menu(Some(0), false, window, cx);
            pane.choose_menu_item(Command::DeleteEmptyDirs as u32, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(
        !empty_folder.exists(),
        "an empty folder is removed itself when nothing is left"
    );
}

#[test]
fn organize_row_is_offered_on_files_and_empty_space_only() {
    let menu = config::ContextMenu::default();
    assert!(
        super::menu_rows(MenuSurface::File, &menu).contains(&MenuRow::Organize),
        "a file's menu can organize the selected files"
    );
    assert!(
        super::menu_rows(MenuSurface::Background, &menu).contains(&MenuRow::Organize),
        "empty space can organize the folder's visible files"
    );
    assert!(
        !super::menu_rows(MenuSurface::Folder, &menu).contains(&MenuRow::Organize),
        "a folder's own menu is not the organize-files entry"
    );
}

#[gpui::test]
fn organize_menu_items_open_the_panel_with_their_scope(cx: &mut TestAppContext) {
    let window = explorer(cx);
    window
        .update(cx, |pane, window, cx| {
            pane.cwd = "C:/menu-test".into();
            pane.filtered_entries = vec![entry("a.png", "file"), entry("b.txt", "file")];
            pane.select_single(0);
            pane.open_context_menu(Some(0), false, window, cx);
            let menu = pane.context_menu.as_ref().expect("file menu ready");
            assert!(
                item(menu, Command::OrganizeSelectedFiles).is_some(),
                "the file menu offers 整理文件"
            );
            pane.choose_menu_item(Command::OrganizeSelectedFiles as u32, window, cx);
            assert!(pane.context_menu.is_none());
            let state = pane.organize.as_ref().expect("file menu opens the panel");
            assert_eq!(state.scheme, super::super::organize::Scheme::Kind);
            assert_eq!(state.scope, super::super::organize::Scope::Selected);
            assert_eq!(state.selected_files, 1);

            pane.close_organize(window, cx);
            pane.open_context_menu(None, false, window, cx);
            let menu = pane.context_menu.as_ref().expect("background menu ready");
            assert!(
                item(menu, Command::OrganizeFolderFiles).is_some(),
                "empty space offers 整理文件 for the folder"
            );
            pane.choose_menu_item(Command::OrganizeFolderFiles as u32, window, cx);
            assert!(pane.context_menu.is_none());
            let state = pane.organize.as_ref().expect("background opens the panel");
            assert_eq!(state.scope, super::super::organize::Scope::Folder);
            assert_eq!(state.folder_files, 2);

            pane.close_organize(window, cx);
            pane.cwd = "C:/".into();
            pane.open_context_menu(None, false, window, cx);
            let menu = pane.context_menu.as_ref().expect("root menu ready");
            assert!(
                item(menu, Command::OrganizeFolderFiles).is_none(),
                "a drive root does not offer organizing its loose files"
            );
            pane.close_menu(cx);
        })
        .unwrap();
}
