//! What the explorer's shortcuts run, and the "open this folder in another
//! program" commands of the header's menu.
//!
//! The key handler in `view.rs` asks `nohrs_core::shortcuts` which command a
//! key press means and hands it here; the keys themselves live in the
//! shortcut table and `[keybindings]`, never in this file.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, Window};
use nohrs_core::shortcuts::Action;
use nohrs_core::telemetry::LogErr;
use nohrs_core::tf;
use nohrs_services::fs::listing::FileEntryDto;

use super::ExplorerPane;
use super::filter::KindFilter;
use super::types::StatusLevel;

/// A program the header's menu opens the folder in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenIn {
    CommandPrompt,
    PowerShell,
    WindowsTerminal,
    FileExplorer,
}

impl ExplorerPane {
    /// Runs the command a shortcut stands for. Returns false for the ones
    /// the page answers through gpui's actions (tabs, panes), so the key
    /// goes on to them.
    pub(crate) fn run_shortcut(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            Action::Copy => self.copy_selection(cx),
            Action::Cut => self.cut_selection(cx),
            Action::Paste => self.paste_into_cwd(window, cx),
            Action::Rename => {
                if let Some(index) = self.active_row() {
                    self.begin_rename(index, window, cx);
                }
            }
            Action::Undo => self.undo(cx),
            Action::Redo => self.redo(cx),
            Action::CommandPalette => self.open_command_palette(window, cx),
            Action::ShelfAdd => self.add_selection_to_shelf(cx),
            Action::OpenShelf => self.open_shelf(window, cx),
            Action::OrganizeFolder => self.open_organize(window, cx),
            Action::PreviewInProcess => {
                if let Some(path) = self.selected_paths().first()
                    && let Err(error) = crate::preview_process::open_in_new_process(path)
                {
                    self.set_status(
                        StatusLevel::Error,
                        tf!(
                            "Não foi possível abrir a pré-visualização: {error}",
                            error = error
                        ),
                    );
                    cx.notify();
                }
            }
            Action::PreviewEmbedded => self.open_embedded_preview(window, cx),
            Action::ViewInViewer => self.view_in_viewer(window, cx),
            Action::Refresh => self.reload(cx),
            Action::Trash => {
                if super::wfx::is_location(&self.cwd) {
                    self.request_wfx_delete(window, cx);
                } else {
                    self.trash_selection(cx);
                }
            }
            Action::DeletePermanently => self.request_permanent_delete(window, cx),
            Action::NewFolder => self.create_new_folder(window, cx),
            Action::GoUp => self.go_up(window, cx),
            // The header's recent-folders menu, on the keyboard: the same
            // list its arrow shows.
            Action::RecentFolders => {
                self.recent_menu = !self.recent_menu;
                cx.notify();
            }
            Action::DirectoryMenu => self.open_favorites_menu(window, cx),
            // The preview pane, on the side of the listing: the same key
            // shows it and hides it again, and the choice is kept for the
            // next start (the header's button does the same). In a split, the
            // preview goes to the other pane instead, as Total Commander does.
            Action::TogglePreview => {
                if self.multi_pane {
                    self.toggle_preview_in_other_pane(window, cx);
                } else {
                    self.preview_visible = !self.preview_visible;
                    if self.preview_visible {
                        // A plugin preview was closed with the panel, or the
                        // selection moved while it was hidden (without reading
                        // anything, unlike when it is on screen): show the
                        // current row's preview now.
                        if let Some(path) = self.active_path.clone()
                            && (self.preview_plugin_stale
                                || self.preview_path.as_deref() != Some(path.as_str()))
                        {
                            self.open_preview(path, window, cx);
                        }
                    } else {
                        self.hide_plugin_preview();
                    }
                    super::view::panels::save_layout(
                        "preview_visible",
                        self.preview_visible.to_string(),
                        cx,
                    );
                    cx.notify();
                }
            }
            Action::SelectAll => {
                self.select_all();
                cx.notify();
            }
            Action::SearchSubfolders => self.set_quick_recursive(true, window, cx),
            Action::SearchEverything => {
                let on = !self.everything_on();
                self.set_everything(on, cx);
                self.focus_quick_input(None, window, cx);
            }
            Action::SearchIndex => self.toggle_search(window, cx),
            Action::FilterBar => self.toggle_filter_bar(cx),
            Action::ZoomIn => {
                self.zoom_to(super::zoom::step(self.zoom_target, super::zoom::STEP), cx);
                self.flash_zoom_menu(cx);
            }
            Action::ZoomOut => {
                self.zoom_to(super::zoom::step(self.zoom_target, -super::zoom::STEP), cx);
                self.flash_zoom_menu(cx);
            }
            Action::ZoomReset => {
                self.zoom_to(super::zoom::DEFAULT_GRID, cx);
                self.flash_zoom_menu(cx);
            }
            Action::OpenCommandPrompt => self.open_in(OpenIn::CommandPrompt, cx),
            Action::OpenPowerShell => self.open_in(OpenIn::PowerShell, cx),
            Action::OpenFileExplorer => self.open_in(OpenIn::FileExplorer, cx),
            Action::Compress7z => self.compress_active(super::archive_ops::Format::SevenZip, cx),
            Action::CompressZipFast => {
                self.compress_active(super::archive_ops::Format::ZipFast, cx)
            }
            Action::CompressZipMax => self.compress_active(super::archive_ops::Format::ZipMax, cx),
            Action::CompressSelection7z => {
                self.compress_selection(super::archive_ops::Format::SevenZip, cx)
            }
            Action::ExtractArchive => self.extract_active_and_navigate(window, cx),
            Action::DeselectAll => self.clear_selection_and_notify(cx),
            Action::InvertSelection => self.invert_selection(cx),
            Action::SelectSameExtension => self.select_same_extension(cx),
            Action::TypeFilter => self.open_type_filter(window, cx),
            Action::ToggleHiddenFiles => self.toggle_hidden_files(cx),
            Action::SortByName => self.sort_by(super::types::SortKey::Name, cx),
            Action::SortByExtension => self.sort_by(super::types::SortKey::Type, cx),
            Action::SortBySize => self.sort_by(super::types::SortKey::Size, cx),
            Action::SortByModified => self.sort_by(super::types::SortKey::Modified, cx),
            Action::CopyToOtherPane => self.transfer_selection_to_other_pane(true, window, cx),
            Action::MoveToOtherPane => self.transfer_selection_to_other_pane(false, window, cx),
            Action::CopyNameAndPath => self.copy_selected_text(CopyText::NameAndPath, cx),
            Action::CopyName => self.copy_selected_text(CopyText::Name, cx),
            Action::CopyNameWithoutExtension => {
                self.copy_selected_text(CopyText::NameWithoutExtension, cx)
            }
            Action::CopyPath => self.copy_selected_text(CopyText::Path, cx),
            Action::CopyCustomColumns => self.copy_custom_columns(cx),
            Action::FocusAddressBar => self.focus_address_bar(window, cx),
            Action::OpenDesktop => self.open_desktop(cx),
            Action::ColumnMenu => self.open_column_menu(None, window, cx),
            Action::NewTab
            | Action::CloseTab
            | Action::SplitVertical
            | Action::SplitHorizontal
            | Action::FocusPane1
            | Action::FocusPane2
            | Action::NextPane
            | Action::PreviousPane
            | Action::ToggleSidebar
            | Action::MoveTabToRightPane
            | Action::MoveTabToLeftPane
            | Action::OpenFolderInRightPane
            | Action::OpenFolderInLeftPane
            | Action::SwapPanes
            | Action::NextTab
            | Action::PreviousTab
            | Action::TabMenu
            | Action::ShowShortcuts
            | Action::SearchHere
            | Action::ToggleTerminal => return false,
        }
        true
    }

    /// Shows the zoom menu for a moment after the zoom changed by wheel or
    /// key, so the slider says where it went, as File Pilot does. A menu
    /// opened by a click stays until a click elsewhere; one shown this way
    /// goes away by itself unless the mouse is on it.
    pub(crate) fn flash_zoom_menu(&mut self, cx: &mut Context<Self>) {
        if self.zoom_menu_open && self.zoom_menu_flash.is_none() {
            return;
        }
        self.zoom_menu_open = true;
        // Replacing the task drops the previous timer: the menu stays while
        // the wheel keeps turning.
        self.zoom_menu_flash = Some(cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1300))
                .await;
            this.update(cx, |pane, cx| {
                if pane.zoom_menu_hovered || pane.zoom_dragging {
                    // Taken over by the mouse: it closes like a clicked menu.
                    pane.zoom_menu_flash = None;
                    return;
                }
                pane.zoom_menu_open = false;
                pane.zoom_menu_flash = None;
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    /// The folder on screen as a place a program can start in: This PC has
    /// none, so programs other than Explorer start in the home folder.
    fn folder_for_programs(&self) -> PathBuf {
        let cwd = PathBuf::from(&self.cwd);
        if cwd.is_dir() {
            cwd
        } else {
            std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("C:\\"), PathBuf::from)
        }
    }

    /// Opens the folder on screen in `program`, in a window of its own.
    pub(crate) fn open_in(&mut self, program: OpenIn, cx: &mut Context<Self>) {
        self.open_in_menu = false;
        let folder = self.folder_for_programs();
        self.open_program_at(program, &folder, cx);
    }

    /// Opens `folder` in `program`, in a window of its own.
    pub(crate) fn open_program_at(
        &mut self,
        program: OpenIn,
        folder: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        let outcome = match program {
            OpenIn::FileExplorer => {
                // Explorer takes This PC by its shell name too.
                let target = if self.cwd.starts_with("::") {
                    std::ffi::OsString::from(&self.cwd)
                } else {
                    folder.as_os_str().to_owned()
                };
                std::process::Command::new("explorer.exe")
                    .arg(target)
                    .spawn()
                    .map(drop)
            }
            OpenIn::CommandPrompt => {
                console(std::process::Command::new("cmd.exe").arg("/K"), folder)
            }
            OpenIn::PowerShell => {
                let mut command = std::process::Command::new(powershell());
                command.args(["-NoExit", "-NoLogo"]);
                console(&mut command, folder)
            }
            OpenIn::WindowsTerminal => std::process::Command::new("wt.exe")
                .arg("-d")
                .arg(folder)
                .spawn()
                .map(drop),
        };
        if let Err(error) = outcome {
            self.set_status(
                StatusLevel::Error,
                tf!("Não foi possível abrir o programa: {error}", error = error),
            );
        }
        cx.notify();
    }

    /// The folder a listing menu's open actions work on: the one selected
    /// folder, the folder holding the one selected file, or the folder on
    /// screen. Several items at once use the folder on screen, since they need
    /// not share a parent.
    pub(crate) fn menu_open_folder(&self) -> PathBuf {
        let selected = self.selected_paths();
        if let [path] = selected.as_slice() {
            let is_folder = self
                .filtered_entries
                .iter()
                .any(|entry| &entry.path == path && entry.kind == "dir");
            if is_folder {
                return PathBuf::from(path);
            }
            if let Some(parent) = std::path::Path::new(path).parent() {
                return parent.to_path_buf();
            }
        }
        self.folder_for_programs()
    }

    /// The one selected file, for the Shell dialogs that take a single path.
    pub(crate) fn menu_single_file(&self) -> Option<String> {
        let selected = self.selected_paths();
        let [path] = selected.as_slice() else {
            return None;
        };
        self.filtered_entries
            .iter()
            .any(|entry| &entry.path == path && entry.kind == "file")
            .then(|| path.clone())
    }

    /// The selected folders of a menu action, for "open in new tab".
    pub(crate) fn menu_selected_folders(&self) -> Vec<FileEntryDto> {
        let selected = self.selected_paths();
        self.filtered_entries
            .iter()
            .filter(|entry| selected.contains(&entry.path) && entry.kind == "dir")
            .cloned()
            .collect()
    }

    /// Opens each selected folder in a tab of its own, leaving the tab on
    /// screen where it is: the middle click on a row does it for one.
    pub(crate) fn open_selection_in_new_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for folder in self.menu_selected_folders() {
            self.open_entry_in_new_tab(&folder, window, cx);
        }
    }

    /// Opens each selected folder in a new tab of the other pane, as "open in
    /// the other pane's tab" asks. A split is what makes the row appear; the
    /// page is the one that knows which pane is the other one.
    pub(crate) fn open_selection_in_other_pane_tabs(&mut self, cx: &mut Context<Self>) {
        for folder in self.menu_selected_folders() {
            self.open_entry_in_other_pane_tab(&folder, cx);
        }
    }

    /// "Open terminal here": Windows Terminal when installed, PowerShell
    /// otherwise, started in `folder`.
    pub(crate) fn open_terminal_here(&mut self, folder: &std::path::Path, cx: &mut Context<Self>) {
        if has_windows_terminal() {
            self.open_program_at(OpenIn::WindowsTerminal, folder, cx);
        } else {
            self.open_program_at(OpenIn::PowerShell, folder, cx);
        }
    }

    /// "Open with Total Commander": `folder` in a new tab of the configured
    /// program, reusing a running window (`/O /T`).
    pub(crate) fn open_total_commander(
        &mut self,
        folder: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        let Some(executable) = total_commander_path(&self.total_commander) else {
            // The menu leaves the row out when there is nothing to start; this
            // is the configured path going away between the menu and the click.
            tracing::warn!("Total Commander is not at the configured path");
            return;
        };
        let outcome = std::process::Command::new(&executable)
            .arg("/O")
            .arg("/T")
            .arg(folder)
            .spawn()
            .map(drop);
        if let Err(error) = outcome {
            self.set_status(
                StatusLevel::Error,
                tf!("Não foi possível abrir o programa: {error}", error = error),
            );
        }
        cx.notify();
    }

    /// "Configure how to open": the Shell's own "How do you want to open this
    /// file?" dialog, started as its own process (`rundll32`). The dialog is
    /// modal and, started on a thread of ours, the Shell's Open With server
    /// would not start at all (CO_E_SERVER_EXEC_FAILURE), so it is left to a
    /// process of its own — one that also cannot hold the window's loop.
    pub(crate) fn open_with_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.menu_single_file() else {
            return;
        };
        if let Err(error) = shell_open_with_dialog(&file) {
            self.set_status(
                StatusLevel::Error,
                tf!("Não foi possível abrir o programa: {error}", error = error),
            );
        }
        cx.notify();
    }

    /// The Shell's Properties dialog for `path`, on its own thread for the same
    /// reason: it stays open until the person closes it.
    pub(crate) fn show_properties(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = path.to_string();
        let owner = crate::ipc::window_hwnd(window);
        let failure = |error: String| {
            tf!(
                "Não foi possível abrir as propriedades: {error}",
                error = error
            )
        };
        self.shell_dialog_off_thread(move || shell_properties(&path, owner), failure, cx);
    }

    // Runs `dialog` on a thread of its own and reports its failure on the status
    // bar: a Shell dialog answers the click at once and must not hold the
    // window's loop while it is open.
    fn shell_dialog_off_thread(
        &mut self,
        dialog: impl FnOnce() -> Result<(), String> + Send + 'static,
        failure: impl Fn(String) -> String + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || {
            if sender.send_blocking(dialog()).is_err() {
                tracing::debug!("a Shell dialog finished with no one to tell");
            }
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = receiver.recv().await {
                let message = failure(error);
                this.update(cx, |pane, cx| {
                    pane.set_status(StatusLevel::Error, message);
                    cx.notify();
                })
                .log_err();
            }
        })
        .detach();
        cx.notify();
    }

    /// "Copy path": the selected entries' full paths, one per line.
    pub(crate) fn copy_path(&mut self, cx: &mut Context<Self>) {
        self.copy_selected_text(CopyText::Path, cx);
    }
}

// Starts a console program in a console window of its own: Prime Files has
// none to lend it.
fn console(command: &mut std::process::Command, folder: &std::path::Path) -> std::io::Result<()> {
    command.current_dir(folder);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    command.spawn().map(drop)
}

/// PowerShell 7 when installed, Windows PowerShell otherwise, as the
/// terminal panel picks.
fn powershell() -> PathBuf {
    let installed = std::env::var_os("ProgramFiles")
        .map(|folder| {
            PathBuf::from(folder)
                .join("PowerShell")
                .join("7")
                .join("pwsh.exe")
        })
        .filter(|path| path.is_file());
    installed.unwrap_or_else(|| PathBuf::from("powershell.exe"))
}

/// A `&'static str` for text built at run time, for the menus whose
/// entries hold static text. Each distinct text is kept once: a handful of
/// labels and key names, however often the menus open.
pub(crate) fn interned(text: String) -> &'static str {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(kept) = seen.iter().find(|kept| **kept == text) {
        return kept;
    }
    let kept: &'static str = Box::leak(text.into_boxed_str());
    seen.push(kept);
    kept
}

/// The keys of `action`, as a menu entry shows them; empty when it has none.
pub(crate) fn keys_of(action: Action) -> &'static str {
    nohrs_core::shortcuts::display(action).map_or("", interned)
}

/// Whether Windows Terminal is there to offer.
pub(crate) fn has_windows_terminal() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(|folder| {
                PathBuf::from(folder)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("wt.exe")
            })
            .is_some_and(|path| path.exists())
    })
}

/// Where Total Commander is: the path from `[explorer]` when it names one,
/// else the usual install places, else the path its installer leaves in the
/// registry. `None` when it cannot be found, and the menu then leaves its row
/// out rather than offering a row that cannot work.
pub(crate) fn total_commander_path(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        return path.is_file().then_some(path);
    }
    #[cfg(windows)]
    if let Some(installed) = registry_total_commander() {
        return Some(installed);
    }
    let mut roots = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(folder) = std::env::var_os(variable) {
            roots.push(PathBuf::from(folder));
        }
    }
    for root in roots {
        for folder in ["totalcmd", "Total Commander", "TOTALCMD"] {
            for executable in ["TOTALCMD64.EXE", "TOTALCMD.EXE"] {
                let candidate = root.join(folder).join(executable);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// The folder Total Commander's installer records under `Ghisler\Total
/// Commander` in the registry (per user first, then machine wide), with its
/// executable when that folder holds one.
#[cfg(windows)]
#[allow(unsafe_code)]
fn registry_total_commander() -> Option<PathBuf> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::PCWSTR;
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for key in [
            "Software\\Ghisler\\Total Commander",
            "Software\\WOW6432Node\\Ghisler\\Total Commander",
        ] {
            let key = wide(key);
            let value = wide("InstallDir");
            let mut buffer = [0u16; 512];
            let mut size = (buffer.len() * std::mem::size_of::<u16>()) as u32;
            let result = unsafe {
                RegGetValueW(
                    hive,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(value.as_ptr()),
                    RRF_RT_REG_SZ,
                    None,
                    Some(buffer.as_mut_ptr().cast::<core::ffi::c_void>()),
                    Some(&mut size as *mut u32),
                )
            };
            if result != ERROR_SUCCESS {
                continue;
            }
            let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
            let folder = PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
            for executable in ["TOTALCMD64.EXE", "TOTALCMD.EXE"] {
                let candidate = folder.join(executable);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// A UTF-16, NUL-terminated copy of `text` for the Win32 calls.
#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The Shell's own Properties dialog for `path`, owned by our window when
/// `owner` is known. OLE is started on the calling thread: the Shell's dialogs
/// need it.
#[cfg(windows)]
#[allow(unsafe_code)]
fn shell_properties(path: &str, owner: Option<i64>) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let file = wide(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: HWND(owner.unwrap_or_default() as *mut core::ffi::c_void),
        lpVerb: windows::core::w!("properties"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    if !com {
        // Another apartment was already chosen on this thread; the Shell's
        // dialog still runs its own message loop.
        tracing::debug!("COM was already started on the properties thread");
    }
    let result = unsafe { ShellExecuteExW(&mut info) }.map_err(|error| error.to_string());
    if com {
        unsafe { CoUninitialize() };
    }
    result
}

#[cfg(not(windows))]
fn shell_properties(_path: &str, _owner: Option<i64>) -> Result<(), String> {
    Err("properties dialogs are a Windows feature".to_string())
}

/// The Shell's Open With dialog, in a process of its own: `rundll32` shows
/// the same "How do you want to open this file?" dialog Explorer does, without
/// our process having to host its modal loop.
#[cfg(windows)]
fn shell_open_with_dialog(file: &str) -> std::io::Result<()> {
    std::process::Command::new("rundll32.exe")
        .arg("shell32.dll,OpenAs_RunDLL")
        .arg(file)
        .spawn()
        .map(drop)
}

#[cfg(not(windows))]
fn shell_open_with_dialog(_file: &str) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "the Open With dialog is a Windows feature",
    ))
}

/// How long a revealed file glows.
const GLOW: std::time::Duration = std::time::Duration::from_millis(3000);

impl ExplorerPane {
    /// Whether a revealed file is still glowing, so the listing keeps drawing
    /// frames; forgets it once the glow is over.
    pub(crate) fn tick_reveal_glow(&mut self) -> bool {
        match &self.reveal_highlight {
            Some((_, since)) if since.elapsed() < GLOW => true,
            Some(_) => {
                self.reveal_highlight = None;
                false
            }
            None => false,
        }
    }

    /// A glow over the entry for `path` when it is the file just revealed:
    /// an outline and a wash in the accent colour that pulse twice and fade.
    /// Drawn over the entry without taking its clicks.
    pub(crate) fn reveal_glow(&self, path: &str) -> Option<gpui::AnyElement> {
        use gpui::{Hsla, IntoElement as _, Styled as _, div, px, rgb};
        let (revealed, since) = self.reveal_highlight.as_ref()?;
        if !super::same_path(revealed, path) {
            return None;
        }
        let t = since.elapsed().as_secs_f32() / GLOW.as_secs_f32();
        if t >= 1.0 {
            return None;
        }
        // Three pulses on a fade: bright at once, gone by the end. Strong
        // enough to read over the selection, which is the accent already.
        let pulse = 0.5 + 0.5 * (t * std::f32::consts::TAU * 3.0).cos();
        let strength = (1.0 - t).powf(1.2) * pulse;
        let mut wash: Hsla = rgb(nohrs_ui::theme::theme::accent()).into();
        let mut outline: Hsla = rgb(nohrs_ui::theme::theme::accent_hover()).into();
        wash.a = 0.5 * strength;
        outline.a = strength.min(1.0);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(px(6.0))
                .bg(wash)
                .border_3()
                .border_color(outline)
                .into_any_element(),
        )
    }
}

/// What a copy-name shortcut puts on the clipboard.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyText {
    NameAndPath,
    Name,
    NameWithoutExtension,
    Path,
}

impl ExplorerPane {
    pub(crate) fn clear_selection_and_notify(&mut self, cx: &mut Context<Self>) {
        self.clear_selection();
        cx.notify();
    }

    pub(crate) fn invert_selection(&mut self, cx: &mut Context<Self>) {
        let all: Vec<String> = self
            .filtered_entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        self.selection = all
            .into_iter()
            .filter(|path| !self.selection.contains(path))
            .collect();
        self.selection_anchor = None;
        cx.notify();
    }

    /// The row a relative selection rule (the same name, the same extension)
    /// reads from: the active row, which a right click puts on the row it hit.
    fn selection_reference(&self) -> Option<FileEntryDto> {
        let active = self.active_path.as_deref()?;
        self.filtered_entries
            .iter()
            .find(|entry| entry.path == active)
            .cloned()
    }

    /// Replaces the selection with `paths`. `reference` stays the anchor and
    /// active row when it is among them; otherwise the first pick takes that
    /// place so the keyboard continues inside the new selection.
    fn apply_selection_paths(&mut self, paths: Vec<String>, reference: Option<String>) {
        let reference = reference.filter(|path| paths.iter().any(|candidate| candidate == path));
        self.selection = paths.iter().cloned().collect();
        self.selection_anchor = reference.clone().or_else(|| paths.first().cloned());
        if reference.is_some() {
            self.active_path = reference;
        } else if let Some(first) = paths.first() {
            self.active_path = Some(first.clone());
        }
    }

    /// Picks the 1st, 3rd, 5th… files (`odd`) or the 2nd, 4th, 6th… in
    /// displayed order, counting files only.
    pub(crate) fn select_odd_or_even(&mut self, odd: bool, cx: &mut Context<Self>) {
        let paths = super::selection::odd_even_files(&self.filtered_entries, odd);
        let reference = self.active_path.clone();
        self.apply_selection_paths(paths, reference);
        cx.notify();
    }

    /// Picks the files whose stem matches the clicked file's, any extension.
    pub(crate) fn select_same_name(&mut self, cx: &mut Context<Self>) {
        let Some(reference) = self
            .selection_reference()
            .filter(|entry| entry.kind != "dir")
        else {
            return;
        };
        let paths = super::selection::same_name_files(&self.filtered_entries, &reference);
        self.apply_selection_paths(paths, Some(reference.path));
        cx.notify();
    }

    /// Picks the files sharing the clicked file's extension, ignoring case.
    pub(crate) fn select_same_extension(&mut self, cx: &mut Context<Self>) {
        let Some(reference) = self
            .selection_reference()
            .filter(|entry| entry.kind != "dir")
        else {
            return;
        };
        let paths = super::selection::same_extension_files(&self.filtered_entries, &reference);
        self.apply_selection_paths(paths, Some(reference.path));
        cx.notify();
    }

    /// Picks the files that belong to `kind` (images, videos, documents…).
    pub(crate) fn select_kind(&mut self, kind: KindFilter, cx: &mut Context<Self>) {
        let paths = super::selection::files_of_kind(&self.filtered_entries, kind);
        let reference = self.active_path.clone();
        self.apply_selection_paths(paths, reference);
        cx.notify();
    }

    /// Picks the files last modified today, in local time.
    pub(crate) fn select_today(&mut self, cx: &mut Context<Self>) {
        let now = super::selection::local_now();
        let paths = super::selection::files_modified_today(&self.filtered_entries, now);
        let reference = self.active_path.clone();
        self.apply_selection_paths(paths, reference);
        cx.notify();
    }

    /// Picks the files last modified within the last seven days.
    pub(crate) fn select_last_seven_days(&mut self, cx: &mut Context<Self>) {
        let now = super::selection::local_now();
        let paths = super::selection::files_modified_in_last_days(
            &self.filtered_entries,
            now,
            super::selection::RECENT_DAYS,
        );
        let reference = self.active_path.clone();
        self.apply_selection_paths(paths, reference);
        cx.notify();
    }

    /// Picks the regular files of zero bytes.
    pub(crate) fn select_empty_files(&mut self, cx: &mut Context<Self>) {
        let paths = super::selection::empty_files(&self.filtered_entries);
        let reference = self.active_path.clone();
        self.apply_selection_paths(paths, reference);
        cx.notify();
    }

    fn toggle_hidden_files(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        let value = self.show_hidden.to_string();
        self.write_config("ui", "show_hidden", value, cx);
        self.apply_filter();
        cx.notify();
    }

    fn open_type_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_quick_input(Some("*."), window, cx);
    }

    fn sort_by(&mut self, key: super::types::SortKey, cx: &mut Context<Self>) {
        self.set_sort_key(key, cx);
        cx.notify();
    }

    fn copy_selected_text(&mut self, kind: CopyText, cx: &mut Context<Self>) {
        let mut paths = self.selected_paths();
        if paths.is_empty()
            && let Some(active) = self.active_path.clone()
        {
            paths.push(active);
        }
        // Nothing picked, as after a click on empty space: the path copied is
        // the folder on screen, so the shortcut always has something to give.
        if paths.is_empty() && kind == CopyText::Path {
            paths.push(self.cwd.clone());
        }
        if paths.is_empty() {
            return;
        }
        let text = paths
            .iter()
            .map(|path| {
                let path_buf = std::path::Path::new(path);
                let name = path_buf
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                match kind {
                    CopyText::NameAndPath => format!("{name}\t{path}"),
                    CopyText::Name => name,
                    CopyText::NameWithoutExtension => path_buf
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().to_string())
                        .unwrap_or(name),
                    CopyText::Path => path.clone(),
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn copy_custom_columns(&mut self, cx: &mut Context<Self>) {
        let mut paths = self.selected_paths();
        if paths.is_empty()
            && let Some(active) = self.active_path.clone()
        {
            paths.push(active);
        }
        if paths.is_empty() {
            return;
        }
        let text = paths
            .iter()
            .map(|path| {
                match self
                    .filtered_entries
                    .iter()
                    .find(|entry| &entry.path == path)
                {
                    Some(entry) => format!(
                        "{}\t{}\t{}\t{}",
                        entry.name, entry.kind, entry.size, entry.modified
                    ),
                    None => path.clone(),
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn transfer_selection_to_other_pane(
        &mut self,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sibling) = self.sibling_pane.clone() else {
            return;
        };
        let dest = sibling.read(cx).cwd.clone();
        let selected = self.selected_paths();
        if selected.is_empty() {
            return;
        }
        // Entries inside an archive have nothing on disk to move: they leave
        // the same way a drag does, by being unpacked into the other folder.
        if selected
            .iter()
            .any(|path| path.starts_with(super::archive::PREFIX))
        {
            if !copy {
                self.set_status(StatusLevel::Warning, "从压缩包移出暂不支持（只支持复制）");
                cx.notify();
                return;
            }
            self.drop_archive_entries(&selected, dest, cx);
            return;
        }
        let sources: Vec<PathBuf> = selected.into_iter().map(PathBuf::from).collect();
        let dest = PathBuf::from(dest);
        let mode = if copy {
            super::file_ops::ClipMode::Copy
        } else {
            super::file_ops::ClipMode::Cut
        };
        // F5/F6 with a plugin file system on either side: upload, download or
        // copy/move within the plugin, on a worker thread.
        let dest_is_plugin = super::wfx::is_location(&dest.to_string_lossy());
        let source_is_plugin = sources
            .iter()
            .any(|source| super::wfx::is_location(&source.to_string_lossy()));
        if dest_is_plugin || source_is_plugin {
            self.start_wfx_transfer(!copy, sources, dest, false, cx);
            return;
        }
        // A name already taken in the other pane is the person's call, not
        // something to number automatically: keep the plan pending and ask,
        // exactly as paste and a drop between the panes do.
        if self.prepare_transfer(mode, sources, dest, false) {
            self.open_conflict_dialog(window, cx);
        } else {
            self.execute_paste_plan(cx);
        }
        cx.notify();
    }

    fn focus_address_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_edit.is_none() {
            self.begin_path_edit(window, cx);
        }
    }

    fn open_desktop(&mut self, cx: &mut Context<Self>) {
        let desktop = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|home| home.join("Desktop"))
            .filter(|desktop| desktop.is_dir());
        let Some(desktop) = desktop else {
            return;
        };
        self.navigate_to_synced(desktop.to_string_lossy().to_string(), cx);
    }

    /// Shift+D and the like: opens that drive, or says why it cannot.
    pub(crate) fn open_drive(&mut self, letter: char, cx: &mut Context<Self>) {
        let letter = letter.to_ascii_uppercase();
        let root = format!("{letter}:\\");
        if std::path::Path::new(&root).exists() {
            self.navigate_to_synced(root, cx);
        } else {
            self.set_status(
                StatusLevel::Error,
                tf!("Não foi possível abrir o drive {letter}:", letter = letter),
            );
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    // Test fixtures write a stand-in executable directly; the synchronous-fs
    // ban targets app code.
    #![allow(clippy::disallowed_methods)]

    use super::total_commander_path;

    #[test]
    fn a_configured_total_commander_is_used_only_where_it_lives() {
        let directory = tempfile::tempdir().expect("a temp folder");
        let executable = directory.path().join("TOTALCMD64.EXE");
        std::fs::write(&executable, b"MZ").expect("a stand-in executable");
        let configured = executable.to_string_lossy().into_owned();
        assert_eq!(Some(executable), total_commander_path(&configured));

        // A configured path that is not there leaves the row out instead of
        // falling back to some other copy on the machine.
        let missing = directory.path().join("nope.exe");
        assert_eq!(
            None,
            total_commander_path(missing.to_string_lossy().as_ref())
        );
    }
}
