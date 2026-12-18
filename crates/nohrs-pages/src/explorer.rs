mod address_command;
mod archive;
mod archive_ops;
mod batch_rename;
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
pub(crate) mod waveforms;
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

/// Search the resident index used by Explorer's whole-computer search.
///
/// The service returns at most `limit` hits. `truncated` is conservative: a
/// result set exactly at the limit may have more matches beyond it.
pub fn search_indexed(query: &str, limit: u32) -> Result<(Vec<IndexedSearchHit>, bool), String> {
    let terms = query_terms(query);
    if terms.is_empty() {
        return Ok((Vec::new(), false));
    }
    // Do not gate on `searchable()`: it caches a negative result for the whole
    // process, so an app started before the service becomes ready would keep
    // reporting it unavailable even after the service starts. The query itself
    // is the authoritative availability check.
    let hits = everything::mft::search(&terms, limit)
        .map_err(|error| format!("轻寻文件 索引服务暂不可用：{error}"))?;
    let truncated = hits.len() >= limit as usize;
    Ok((
        hits.into_iter()
            .map(|hit| IndexedSearchHit {
                path: hit.path,
                is_dir: hit.dir,
                size: hit.size,
                modified: hit.modified,
            })
            .collect(),
        truncated,
    ))
}

fn query_terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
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
mod indexed_search_tests {
    use super::query_terms;

    #[test]
    fn query_terms_ignore_extra_spaces_and_fold_case() {
        assert_eq!(query_terms("  Project   README "), ["project", "readme"]);
    }

    #[test]
    fn whitespace_only_query_has_no_terms() {
        assert!(query_terms(" \t\n ").is_empty());
    }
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
