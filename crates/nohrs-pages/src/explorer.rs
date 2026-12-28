mod address_command;
mod archive;
mod archive_ops;
mod batch_rename;
mod breadcrumb_nav;
pub(crate) mod columns_view;
pub(crate) mod command_palette;
pub(crate) mod commands;
pub(crate) mod context_menu;
mod creative;
mod documents;
pub(crate) mod drag;
pub(crate) mod drives;
pub(crate) mod embedded_preview;
mod entries;
pub(crate) mod everything;
pub(crate) mod favorites;
#[cfg(windows)]
#[allow(unsafe_code)]
mod file_clipboard;
pub(crate) mod file_ops;
mod filter;
mod folder_views;
pub(crate) mod folder_watch;
mod grouping;
pub(crate) mod hash;
pub(crate) mod hover_audio;
mod list_setup;
/// F3: the Lister — a viewer plugin's window, or the built-in preview.
mod lister;
mod marquee;
/// The split-view container that owns one or more panes (`docs/explorer-essentials.md` §3).
mod media;
mod model3d;
mod navigation;
pub(crate) mod network;
/// 内链/外链打开方式：双击时用哪个程序 (docs/内链外链程序打开方式-设计文档.md).
pub(crate) mod open_with;
/// One configurable column fed by the Windows Shell property system.
pub(crate) mod organize;
mod page;
mod path_edit;
mod pdf;
mod picture;
pub(crate) mod pinyin;
pub(crate) mod place_menu;
mod places;
/// Extra columns fed by content plugins (`[ui] plugin_columns`).
pub(crate) mod plugin_column;
/// Viewer-plugin previews in the preview panel (WLX, `plugin_preview`).
pub(crate) mod plugin_preview;
/// Where a viewer-plugin popup is placed over the preview panel.
pub(crate) mod plugin_slot;
mod preview;
pub(crate) mod preview_listing;
pub(crate) mod property_column;
mod quick_search;
mod recent;
pub(crate) mod recycle_bin;
mod search;
mod selection;
/// The shelf panel and its data layer glue.
pub(crate) mod shelf;
mod smooth_scroll;
pub(crate) mod space_map;
mod state;
/// Git/SVN and cloud-sync state shown beside the file names.
pub(crate) mod status;
pub(crate) mod tags;
/// The taskbar's progress bar; test windows have no platform window to draw on.
#[cfg_attr(test, allow(dead_code))]
pub(crate) mod taskbar;
pub(crate) mod thumbnails;
mod tree;
pub(crate) mod type_style;
mod types;
pub(crate) mod undo;
/// Rendering of a single explorer pane: header, sidebar, listing, and preview.
pub mod view;
/// Viewer-plugin thumbnails (`ListGetPreviewBitmapW`) for the slow
/// thumbnail workers; see the module's own docs.
pub(crate) mod viewer_thumb;
pub(crate) mod wasm_content;
pub(crate) mod wasm_viewer;
pub(crate) mod waveforms;
/// The plugin file system (`\\\Root\…`): WFX roots in the sidebar and listing
/// plugin directories read through the bridge (P3-b).
pub(crate) mod wfx;
mod workspace_icons;
mod zoom;

#[cfg(test)]
mod tests;

pub(crate) use context_menu::note_theme_mode;
pub use page::{ExplorerPage, rebind_shortcuts};
pub use state::ExplorerPane;
// Part of `status_for_footer`'s signature, so it has to travel with it. The rest
// of `types` stays internal.
pub use types::StatusLevel;
/// The footer zoom menu's views.
pub use zoom::PRESETS as ZOOM_PRESETS;
/// The name the footer shows for a listing zoom value.
pub use zoom::label as zoom_label;

/// One result returned by the resident filename index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedSearchHit {
    /// Full path of the matching file or folder.
    pub path: String,
    /// Whether the match is a folder.
    pub is_dir: bool,
    /// File size in bytes, or the indexed aggregate size for a folder.
    pub size: u64,
    /// Modification time as Unix seconds.
    pub modified: u32,
}

use gpui::prelude::*;
use gpui::{ClickEvent, Context, Div, IntoElement, Render, Stateful, Window, div, px, rgb};
use nohrs_ui::theme::theme;

/// Whether two paths name the same place. Windows paths are compared without
/// case and with either separator, since a path handed over by another program
/// rarely matches the listing's spelling byte for byte.
pub(crate) fn same_path(left: &str, right: &str) -> bool {
    let normalize = |path: &str| {
        path.trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    };
    normalize(left) == normalize(right)
}

/// What the address bar shows for a place that is not a folder of any drive:
/// the Recycle Bin, the shelf. Two leading backslashes, as Total Commander
/// writes its virtual folders.
pub(crate) fn virtual_address(name: &str) -> String {
    format!("\\\\{name}")
}

/// Whether `typed` names the virtual place `name`, as the address bar writes it
/// (`\\Lixeira`, with either number of leading backslashes), or as one of
/// `aliases` — the Shell's parsing name, the `shell:` form Explorer's own
/// address bar takes.
pub(crate) fn typed_virtual_place(typed: &str, name: &str, aliases: &[&str]) -> bool {
    let text = typed.trim();
    if text.is_empty() {
        return false;
    }
    if aliases.iter().any(|alias| text.eq_ignore_ascii_case(alias)) {
        return true;
    }
    let bare = text.trim_start_matches('\\');
    !bare.is_empty() && bare.eq_ignore_ascii_case(name)
}

impl Render for ExplorerPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        view::render(self, window, cx)
    }
}

/// A button of a virtual place's bars — the Recycle Bin's, the shelf's; inert
/// when `enabled` is false.
pub(crate) fn action_button(
    id: &'static str,
    label: String,
    danger: bool,
    enabled: bool,
    on_click: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>) + 'static,
    cx: &mut Context<ExplorerPane>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .text_sm()
        .whitespace_nowrap()
        .map(|this| {
            if danger {
                this.border_color(rgb(theme::danger()))
                    .text_color(rgb(theme::danger()))
            } else {
                this.border_color(rgb(theme::border_hover()))
                    .text_color(rgb(theme::fg()))
            }
        })
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(on_click))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label)
}

#[cfg(test)]
mod virtual_place_tests {
    use super::{typed_virtual_place, virtual_address};

    const SHELL_NAME: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";
    const SHELL_ADDRESS: &str = "shell:RecycleBinFolder";

    #[test]
    fn the_bar_writes_a_place_with_two_backslashes() {
        assert_eq!(virtual_address("Lixeira"), r"\\Lixeira");
    }

    #[test]
    fn a_place_is_named_with_or_without_backslashes() {
        for typed in [r"\\Lixeira", r"\Lixeira", "Lixeira", "  lixeira  "] {
            assert!(typed_virtual_place(typed, "Lixeira", &[]), "{typed}");
        }
    }

    #[test]
    fn the_aliases_name_the_same_place() {
        assert!(typed_virtual_place(
            SHELL_NAME,
            "Lixeira",
            &[SHELL_NAME, SHELL_ADDRESS]
        ));
        assert!(typed_virtual_place(
            SHELL_ADDRESS,
            "Lixeira",
            &[SHELL_NAME, SHELL_ADDRESS]
        ));
    }

    #[test]
    fn a_name_that_only_looks_like_it_is_not_the_place() {
        assert!(!typed_virtual_place("Lixeira2", "Lixeira", &[]));
        assert!(!typed_virtual_place("", "Lixeira", &[]));
        assert!(!typed_virtual_place(r"\\", "Lixeira", &[]));
        assert!(!typed_virtual_place(r"C:\Lixeira", "Lixeira", &[]));
    }
}
