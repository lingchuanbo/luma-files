//! Dragging files: out of the listing to anywhere Windows accepts files
//! (Explorer, the desktop, Premiere, a browser upload), and into the listing
//! or onto one of its folders.
//!
//! One mechanism serves both directions. A drag out is a real Windows (OLE)
//! drag, so dropping it back on Nohrs arrives through the same door as a drag
//! from Explorer: gpui's drop target, as `ExternalPaths`. The drop side then
//! only has to handle that.
//!
//! An archive's rows are the exception: they address entries inside a file,
//! which the shell cannot carry (its drag data has no file list for such an
//! address). Dragging one is therefore an in-app drag — gpui holds the `arc:`
//! addresses as [`ArchiveDrag`] and the drop side unpacks them into the folder
//! they land on.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, ExternalPaths, InteractiveElement, IntoElement, MouseMoveEvent,
    ParentElement, Pixels, Point, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px, rgb,
};
use nohrs_core::{t, tf};
use nohrs_services::fs::listing::FileEntryDto;
use nohrs_ui::theme::theme;
use std::path::{Path, PathBuf};

use super::ExplorerPane;
use super::file_ops::ClipMode;
use super::types::StatusLevel;

/// How far the pointer travels with the button held before a press becomes a
/// drag, as Windows' default drag rectangle (`SM_CXDRAG`, 4 px each way)
/// rounded up for high-DPI screens.
const DRAG_THRESHOLD: f32 = 6.0;

/// Hands `paths` to the Shell's OLE drag, as the listing does when a row is
/// dragged out. Callers outside the listing (the standalone search window) use
/// the same drag so every program that takes files from Explorer takes these.
pub(crate) fn drag_paths(hwnd: i64, paths: &[PathBuf]) -> Result<(), String> {
    platform::drag(hwnd, paths).map_err(|error| error.to_string())
}

/// Where a drag out started, for what has to be read again once it ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DragFrom {
    Listing,
    Preview,
}

/// A left press on an entry that may turn into a drag.
pub(crate) struct DragCandidate {
    ix: usize,
    origin: Point<Pixels>,
    // The press landed on an entry of a multiple selection without modifiers:
    // the selection is narrowed to it on release, unless the press became a
    // drag of the whole selection, as Explorer does.
    narrow_on_release: bool,
}

/// A left press on an item listed in the preview — a file inside the folder the
/// preview shows — that may turn into a drag. Kept apart from
/// [`DragCandidate`], which addresses the listing by row: the preview's items
/// are not rows of the listing, and there is no selection to drag with them.
pub(crate) struct PreviewDragCandidate {
    path: PathBuf,
    origin: Point<Pixels>,
}

impl PreviewDragCandidate {
    /// What the drag would carry.
    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// What a drag out of an archive carries: the `arc:` addresses of the entries
/// picked, which the drop side unpacks into the folder it lands on.
#[derive(Clone)]
pub(crate) struct ArchiveDrag {
    pub entries: Vec<String>,
}

/// What follows the pointer while archive entries are dragged.
struct ArchiveDragPreview {
    label: SharedString,
    count: usize,
}

impl Render for ArchiveDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .bg(rgb(theme::accent()))
            .text_color(rgb(theme::accent_fg()))
            .text_size(px(11.0))
            .child(self.label.clone())
            .when(self.count > 1, |this| {
                this.child(SharedString::from(format!("+{}", self.count - 1)))
            })
    }
}

/// Attaches the in-app drag to a row of an archive listing.
///
/// What it carries is the whole selection when the pressed row is part of it,
/// just that entry otherwise — the same rule the OLE drag follows for files on
/// disk. Rows of an ordinary folder are left alone: they drag like files.
pub(crate) fn archive_drag<E: StatefulInteractiveElement + Styled + Sized>(
    element: E,
    page: &ExplorerPane,
    item: &FileEntryDto,
) -> E {
    if !item.path.starts_with(super::archive::PREFIX) {
        return element;
    }
    let entries = if page.selection.contains(&item.path) {
        page.selected_paths()
    } else {
        vec![item.path.clone()]
    };
    if entries.is_empty() {
        return element;
    }
    let count = entries.len();
    let label: SharedString = if count == 1 {
        item.name.clone().into()
    } else {
        format!("{count} 项").into()
    };
    element.on_drag(ArchiveDrag { entries }, move |_, _, _, cx| {
        cx.new(|_cx| ArchiveDragPreview {
            label: label.clone(),
            count,
        })
    })
}

/// Makes `element` take archive entries dragged out of a listing into `folder`:
/// unpacked there when it is a folder on disk.
pub(crate) fn drop_archive_into<E: InteractiveElement + Styled>(
    element: E,
    folder: &str,
    cx: &mut Context<ExplorerPane>,
) -> E {
    let dest = folder.to_string();
    element
        .drag_over::<ArchiveDrag>(|style, _, _, _| {
            style
                .bg(rgb(theme::accent_subtle()))
                .border_2()
                .border_color(rgb(theme::accent()))
        })
        .on_drop(cx.listener(move |this, drag: &ArchiveDrag, _window, cx| {
            this.drop_archive_entries(&drag.entries, dest.clone(), cx);
        }))
}

/// Lets archive entries be dropped anywhere on this pane, not only on its
/// listing or a folder row: they unpack into the folder the pane shows. Inner
/// targets are painted after this one, so their listeners fire first and a
/// folder row still takes its own drop.
pub(crate) fn accept_archive_drop<E: InteractiveElement + Styled>(
    element: E,
    cx: &mut Context<ExplorerPane>,
) -> E {
    element
        .drag_over::<ArchiveDrag>(|style, _, _, _| {
            style
                .bg(rgb(theme::accent_subtle()))
                .border_2()
                .border_color(rgb(theme::accent()))
        })
        .on_drop(cx.listener(|this, drag: &ArchiveDrag, _window, cx| {
            let folder = this.cwd.clone();
            this.drop_archive_entries(&drag.entries, folder, cx);
        }))
}

impl ExplorerPane {
    /// Records a left press on `path`, listed in the preview. A release
    /// without moving stays the click it was: the item opens in the preview.
    pub(crate) fn press_preview_item(&mut self, path: &str, position: Point<Pixels>) {
        self.preview_drag = Some(PreviewDragCandidate {
            path: PathBuf::from(path),
            origin: position,
        });
    }

    /// Ends a press on a preview item that did not become a drag.
    pub(crate) fn release_preview_item(&mut self) {
        self.preview_drag = None;
    }

    /// Starts dragging the pressed preview item out once the pointer has
    /// moved far enough, the same Windows drag the listing starts: dropped on
    /// Premiere it imports, on Explorer it copies or moves, on Nohrs it lands
    /// like any drop.
    pub(crate) fn preview_drag_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(candidate) = self.preview_drag_ready(event) else {
            return;
        };
        self.start_drag_out(vec![candidate.path], DragFrom::Preview, window, cx);
    }

    // The pressed preview item, once the press has moved past the threshold
    // with the button held; a press whose button came up is forgotten.
    pub(crate) fn preview_drag_ready(
        &mut self,
        event: &MouseMoveEvent,
    ) -> Option<PreviewDragCandidate> {
        let candidate = self.preview_drag.as_ref()?;
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.preview_drag = None;
            return None;
        }
        let moved = event.position - candidate.origin;
        if f32::from(moved.x).abs() < DRAG_THRESHOLD && f32::from(moved.y).abs() < DRAG_THRESHOLD {
            return None;
        }
        self.preview_drag.take()
    }

    /// Records a left press on row `ix`. Returns whether the selection should
    /// be left as it is for now (the entry is part of a multiple selection).
    pub(crate) fn press_entry(&mut self, ix: usize, position: Point<Pixels>, plain: bool) -> bool {
        self.end_hover_audio();
        let narrow_on_release = plain && self.is_selected(ix) && self.selection.len() > 1;
        self.drag_candidate = Some(DragCandidate {
            ix,
            origin: position,
            narrow_on_release,
        });
        narrow_on_release
    }

    /// Ends a press that did not become a drag.
    pub(crate) fn release_entry(&mut self, cx: &mut Context<Self>) {
        if let Some(candidate) = self.drag_candidate.take()
            && candidate.narrow_on_release
        {
            self.select_single(candidate.ix);
            cx.notify();
        }
    }

    /// Starts a drag once a press has moved far enough.
    pub(crate) fn drag_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(candidate) = &self.drag_candidate else {
            return;
        };
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.drag_candidate = None;
            return;
        }
        let moved = event.position - candidate.origin;
        if f32::from(moved.x).abs() < DRAG_THRESHOLD && f32::from(moved.y).abs() < DRAG_THRESHOLD {
            return;
        }
        let Some(candidate) = self.drag_candidate.take() else {
            return;
        };
        if self.renaming.is_some() {
            return;
        }
        let Some(entry) = self.filtered_entries.get(candidate.ix) else {
            return;
        };
        // An archive's rows are dragged in-app (see [`ArchiveDrag`]): the shell
        // has no path to hand over, so asking it would start a drag with no
        // files in it at all.
        if entry.path.starts_with(super::archive::PREFIX) {
            return;
        }
        // A plugin path is not something the Windows shell can drag out
        // (`SHParseDisplayName` would only fail); in-app drops work through
        // `drop_paths` instead.
        if super::wfx::is_location(&entry.path) {
            return;
        }
        // The selection if the press was on part of it, else just that entry.
        let paths: Vec<PathBuf> = if self.selection.contains(&entry.path) {
            self.selected_paths()
                .into_iter()
                .map(PathBuf::from)
                .collect()
        } else {
            vec![PathBuf::from(&entry.path)]
        };
        self.start_drag_out(paths, DragFrom::Listing, window, cx);
    }

    fn start_drag_out(
        &mut self,
        paths: Vec<PathBuf>,
        from: DragFrom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = crate::ipc::window_hwnd(window) else {
            return;
        };
        // From a task rather than from this handler: the drag runs its own
        // message loop until the drop, during which gpui keeps painting and
        // receives the drop itself when it lands on this window. Here the app
        // is borrowed for the handler; in a task, between polls, it is not.
        cx.spawn_in(window, async move |this, cx| {
            let outcome = platform::drag(hwnd, &paths);
            this.update(cx, |pane, cx| {
                if let Err(error) = outcome {
                    pane.set_status(
                        StatusLevel::Error,
                        tf!("Não foi possível arrastar: {error}", error = error),
                    );
                }
                // A move to another program takes the files out of this folder.
                pane.reload(cx);
                if from == DragFrom::Preview {
                    // And out of the folder the preview lists.
                    pane.refresh_preview_listing(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Copies or moves files dropped on the window into `dest`. A plain drop
    /// copies, including between the two panes; Shift makes it a move (cut),
    /// and Ctrl copies too. With `ui.drag_copies` turned off, the old Explorer
    /// rule comes back: a drop on the same drive moves and one from another
    /// drive copies, while Shift still moves and Ctrl still copies.
    pub(crate) fn drop_paths(
        &mut self,
        paths: &[PathBuf],
        dest: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Dropping onto an archive address adds the files to the zip being
        // browsed; it is not a folder on disk to move into.
        match archive_drop(&dest.to_string_lossy(), paths) {
            ArchiveDrop::NotArchive => {}
            ArchiveDrop::ReadOnly => {
                self.set_status(
                    StatusLevel::Warning,
                    t!("Este formato ainda não aceita edição dentro do arquivo."),
                );
                cx.notify();
                return;
            }
            ArchiveDrop::Files {
                archive,
                folder,
                files,
            } => {
                if files.is_empty() {
                    return;
                }
                use nohrs_core::telemetry::LogErr as _;
                let count = files.len();
                let task = cx.background_spawn(async move {
                    super::archive::add_files(&archive, &folder, &files)
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |pane, cx| {
                        match result {
                            Ok(()) => pane.set_status(
                                StatusLevel::Info,
                                tf!("Editado: {name}", name = format!("{count}")),
                            ),
                            Err(error) => pane.set_status(
                                StatusLevel::Error,
                                tf!("Não foi possível editar o arquivo: {error}", error = error),
                            ),
                        }
                        pane.reload(cx);
                        cx.notify();
                    })
                    .log_err();
                })
                .detach();
                cx.notify();
                return;
            }
        }
        let modifiers = window.modifiers();
        let same_volume = paths.iter().all(|path| same_volume(path, &dest));
        let mode = drop_mode(
            modifiers.shift,
            modifiers.control,
            self.drag_copies,
            same_volume,
        );
        let mut into_itself = false;
        let sources: Vec<PathBuf> = paths
            .iter()
            .filter(|source| {
                // A folder dropped into itself or one of its own subfolders.
                let nested = dest.starts_with(source);
                into_itself |= nested;
                // A move to where the file already is does nothing.
                let in_place = mode == ClipMode::Cut && source.parent() == Some(dest.as_path());
                !nested && !in_place
            })
            .cloned()
            .collect();
        if into_itself {
            self.set_status(
                StatusLevel::Warning,
                t!("Uma pasta não pode ir para dentro dela mesma."),
            );
            cx.notify();
        }
        if sources.is_empty() {
            return;
        }
        // A drop where either side is a plugin file system goes through the
        // plugin transfer functions (upload, download or within-plugin copy).
        let dest_is_plugin = super::wfx::is_location(&dest.to_string_lossy());
        let source_is_plugin = sources
            .iter()
            .any(|source| super::wfx::is_location(&source.to_string_lossy()));
        if dest_is_plugin || source_is_plugin {
            self.start_wfx_transfer(mode == ClipMode::Cut, sources, dest, false, cx);
            return;
        }
        if self.prepare_transfer(mode, sources, dest, false) {
            self.open_conflict_dialog(window, cx);
        } else {
            self.execute_paste_plan(cx);
        }
    }

    /// Unpacks archive entries dragged out of another listing into `dest`.
    ///
    /// `dest` is normally the other pane's folder: an entry inside an archive
    /// has no file on disk for a copy to read, so the only way out is to write
    /// it there. A drop back onto an archive (or onto a place that is not a
    /// folder, such as This PC) has nothing to unpack into and says so.
    pub(crate) fn drop_archive_entries(
        &mut self,
        entries: &[String],
        dest: String,
        cx: &mut Context<Self>,
    ) {
        use nohrs_core::telemetry::LogErr as _;
        if entries.is_empty() {
            return;
        }
        if super::archive::split(&dest).is_some() {
            self.set_status(
                StatusLevel::Warning,
                "暂不支持把压缩包里的条目拖进另一个压缩包",
            );
            cx.notify();
            return;
        }
        // A pane can show a place with no folder behind it (This PC, the shelf,
        // a tag, a search), addressed by a virtual name rather than a path;
        // unpacking there would create a directory with that name. A drop onto
        // the pane's own folder is the usual case, never a reason to refuse:
        // the listener passes the target pane's `cwd` as `dest`.
        if !Path::new(&dest).is_absolute() {
            self.set_status(StatusLevel::Warning, "请把压缩包里的条目拖到文件夹上");
            cx.notify();
            return;
        }
        let target = PathBuf::from(&dest);
        let sources: Vec<String> = entries.to_vec();
        let task =
            cx.background_spawn(async move { super::archive::extract_into(&sources, &target) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                match result {
                    Ok(written) => pane.set_status(
                        StatusLevel::Info,
                        format!("已解压 {written} 个文件到 {}", dest),
                    ),
                    Err(error) => pane.set_status(StatusLevel::Error, format!("解压失败: {error}")),
                }
                pane.reload(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// Makes `element` take files dropped on it into `folder`, tinted while a
/// drag is over it.
pub(crate) fn drop_into<E: InteractiveElement + Styled>(
    element: E,
    folder: &str,
    cx: &mut Context<ExplorerPane>,
) -> E {
    let dest = PathBuf::from(folder);
    let archive_dest = folder.to_string();
    let element = element
        .drag_over::<ExternalPaths>(|style, _, _, _| {
            style
                .bg(rgb(theme::accent_subtle()))
                .border_2()
                .border_color(rgb(theme::accent()))
        })
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            this.drop_paths(paths.paths(), dest.clone(), window, cx);
        }));
    drop_archive_into(element, &archive_dest, cx)
}

// What a drop onto `dest` means when `dest` is an archive address.
#[derive(Debug, PartialEq, Eq)]
enum ArchiveDrop {
    /// An ordinary folder: the usual copy/move.
    NotArchive,
    /// An archive address whose format this build cannot write into.
    ReadOnly,
    /// A zip, with the files that exist on disk and would go into `folder`.
    Files {
        archive: PathBuf,
        folder: String,
        files: Vec<(PathBuf, String)>,
    },
}

fn archive_drop(dest: &str, paths: &[PathBuf]) -> ArchiveDrop {
    let Some((archive, inner)) = super::archive::split(dest) else {
        return ArchiveDrop::NotArchive;
    };
    let lower = archive.to_ascii_lowercase();
    if !(lower.ends_with(".zip") || lower.ends_with(".7z")) {
        return ArchiveDrop::ReadOnly;
    }
    let files = paths
        .iter()
        .filter(|path| path.is_file())
        .filter_map(|path| {
            path.file_name()
                .map(|name| (path.clone(), name.to_string_lossy().into_owned()))
        })
        .collect();
    ArchiveDrop::Files {
        archive: PathBuf::from(archive),
        folder: inner.trim_matches('/').to_string(),
        files,
    }
}

// Whether `a` and `b` are on the same drive, by their prefix (`C:`, or a UNC
// share); compared without case, as Windows does.
fn same_volume(a: &Path, b: &Path) -> bool {
    let prefix = |path: &Path| match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => {
            Some(prefix.as_os_str().to_string_lossy().to_ascii_lowercase())
        }
        _ => None,
    };
    prefix(a).is_some() && prefix(a) == prefix(b)
}

/// What a drop does, from the keys held and the `ui.drag_copies` preference.
/// With copying on (the default) a plain drop copies and only Shift moves;
/// with it off, same-drive drops move and cross-drive drops copy, as Explorer
/// does, while Shift still moves and Ctrl still copies.
fn drop_mode(shift: bool, control: bool, drag_copies: bool, same_volume: bool) -> ClipMode {
    if shift {
        ClipMode::Cut
    } else if control || drag_copies {
        ClipMode::Copy
    } else if same_volume {
        ClipMode::Cut
    } else {
        ClipMode::Copy
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    //! The OLE drag. `unsafe` is confined to this module: the Shell's drag
    //! calls have no safe binding. The data object is the one Explorer itself builds for a
    //! set of files (`BHID_DataObject` on a shell item array), so every target
    //! that takes a drag from Explorer takes this one, with the same formats.

    use std::path::PathBuf;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{
        DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
        SHParseDisplayName,
    };
    use windows::core::HSTRING;

    pub fn drag(hwnd: i64, paths: &[PathBuf]) -> windows::core::Result<()> {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
        let result = (|| {
            for path in paths {
                let mut pidl = std::ptr::null_mut();
                unsafe {
                    SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut pidl, 0, None)?
                };
                pidls.push(pidl);
            }
            let items: Vec<*const ITEMIDLIST> =
                pidls.iter().map(|pidl| pidl.cast_const()).collect();
            unsafe {
                let array = SHCreateShellItemArrayFromIDLists(&items)?;
                let data: IDataObject = array.BindToHandler(None, &BHID_DataObject)?;
                // With no drop source of our own the Shell supplies its own,
                // with the drag image and the cursor Explorer shows.
                SHDoDragDrop(
                    Some(HWND(hwnd as *mut _)),
                    &data,
                    None::<&IDropSource>,
                    DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                )?;
            }
            Ok(())
        })();
        for pidl in pidls {
            unsafe { ILFree(Some(pidl.cast_const())) };
        }
        result
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::PathBuf;

    pub fn drag(_hwnd: i64, _paths: &[PathBuf]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // The fixture writes a file; there is no worker thread here.
    #![allow(clippy::disallowed_methods)]

    use super::{ArchiveDrop, ClipMode, archive_drop, drop_mode, same_volume};
    use std::path::Path;

    #[test]
    fn volumes_compare_by_drive_without_case() {
        assert!(same_volume(Path::new(r"C:\a\b.txt"), Path::new(r"c:\x")));
        assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\a")));
        assert!(!same_volume(
            Path::new(r"I:\Meu Drive\a.mp4"),
            Path::new(r"C:\Users")
        ));
    }

    #[test]
    fn a_plain_drop_copies_and_shift_makes_it_a_move() {
        // Default preference: copying on. A plain drop copies even between
        // folders on the same drive; Shift is the one that cuts.
        assert_eq!(drop_mode(false, false, true, true), ClipMode::Copy);
        assert_eq!(drop_mode(false, false, true, false), ClipMode::Copy);
        assert_eq!(drop_mode(true, false, true, true), ClipMode::Cut);
        assert_eq!(drop_mode(true, false, true, false), ClipMode::Cut);
        assert_eq!(drop_mode(false, true, true, true), ClipMode::Copy);

        // Copying switched off: the old Explorer rule, same drive moves and a
        // cross-drive drop copies; Shift and Ctrl keep their meanings.
        assert_eq!(drop_mode(false, false, false, true), ClipMode::Cut);
        assert_eq!(drop_mode(false, false, false, false), ClipMode::Copy);
        assert_eq!(drop_mode(true, false, false, false), ClipMode::Cut);
        assert_eq!(drop_mode(false, true, false, true), ClipMode::Copy);
    }

    #[test]
    fn a_drop_onto_a_zip_lists_its_files_and_other_archives_are_read_only() {
        let directory = tempfile::tempdir().expect("temp folder");
        let source = directory.path().join("nota.txt");
        std::fs::write(&source, b"x").expect("write");
        let archive = directory.path().join("pacote.zip");
        let dest = format!("arc:{}|docs", archive.display());
        match archive_drop(&dest, &[source, directory.path().join("sumiu.txt")]) {
            ArchiveDrop::Files { folder, files, .. } => {
                assert_eq!(folder, "docs");
                assert_eq!(files.len(), 1, "only the file that exists goes in");
                assert_eq!(files[0].1, "nota.txt");
            }
            other => panic!("{other:?}"),
        }
        let rar = format!("arc:{}|", directory.path().join("a.rar").display());
        assert_eq!(archive_drop(&rar, &[]), ArchiveDrop::ReadOnly);
        // 7z is writable too; its real edit path is covered by the archive tests.
        let seven = format!("arc:{}|", directory.path().join("a.7z").display());
        assert!(matches!(
            archive_drop(&seven, &[]),
            ArchiveDrop::Files { .. }
        ));
        assert_eq!(archive_drop(r"C:\pasta", &[]), ArchiveDrop::NotArchive);
    }
}
