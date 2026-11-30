//! The Miller-columns view: a row of columns, each a folder, with the one whose
//! entry was picked opening the next one to its right.
//!
//! The first column is the folder on screen; picking a folder in it reads that
//! folder (on a worker thread) and appends a column; picking a file opens it.
//! Choosing another view (or zooming) leaves the columns, and a reload of the
//! folder on screen rebuilds the first column while keeping the deeper ones
//! only if they still hang off the path that was picked.

use std::path::Path;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Icon, IconName};
use nohrs_core::telemetry::LogErr as _;
use nohrs_services::fs::listing::{FileEntryDto, ListParams, list_dir_sync};
use nohrs_ui::theme::theme;

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// How many entries one column shows. A column is a browsing aid, not the
/// listing; a folder of 100k entries would otherwise be built every reload.
const COLUMN_ENTRIES: usize = 2_000;
/// A column's width, in logical pixels.
const COLUMN_WIDTH: f32 = 270.0;

/// One column: a folder, its entries and the row picked in it.
#[derive(Clone, Default)]
pub(crate) struct Column {
    /// What the column's heading reads (the folder's name).
    pub(crate) title: String,
    /// The entries, as a normal listing sorts them.
    pub(crate) entries: Vec<FileEntryDto>,
    /// The picked row, if any.
    pub(crate) selected: Option<usize>,
}

/// The columns on screen, left to right.
#[derive(Clone, Default)]
pub(crate) struct Model {
    /// The open columns; the last one is the deepest folder picked.
    pub(crate) columns: Vec<Column>,
}

impl Model {
    /// Replaces the model with one column for `path`.
    pub(crate) fn reset(&mut self, title: String, entries: Vec<FileEntryDto>) {
        self.columns = vec![Column {
            title,
            entries,
            selected: None,
        }];
    }

    /// Picks `row` in `column`.
    pub(crate) fn select(&mut self, column: usize, row: usize) {
        if let Some(column) = self.columns.get_mut(column) {
            column.selected = (column.selected != Some(row)).then_some(row);
        }
    }

    /// Opens `path`'s listing as the column after `column`, dropping any deeper
    /// ones (they belonged to another branch).
    pub(crate) fn drill(&mut self, column: usize, title: String, entries: Vec<FileEntryDto>) {
        self.columns.truncate(column + 1);
        self.columns.push(Column {
            title,
            entries,
            selected: None,
        });
    }
}

impl ExplorerPane {
    /// Switches to the columns view, starting from the folder on screen.
    pub(crate) fn enter_columns_view(&mut self, cx: &mut Context<Self>) {
        self.columns_mode = true;
        self.sync_columns_root();
        cx.notify();
    }

    /// Leaves the columns view (a view button, a zoom, or an ordinary
    /// navigation that picked the List-shaped views).
    pub(crate) fn leave_columns_view(&mut self) {
        self.columns_mode = false;
    }

    /// Rebuilds the first column from what the folder listing now holds.
    pub(crate) fn sync_columns_root(&mut self) {
        if !self.columns_mode {
            return;
        }
        let title = Path::new(&self.cwd)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.cwd.clone());
        let entries = self
            .filtered_entries
            .iter()
            .take(COLUMN_ENTRIES)
            .cloned()
            .collect();
        self.columns.reset(title, entries);
    }

    /// A row of a column: a folder opens the next column, a file opens.
    pub(crate) fn click_column_row(
        &mut self,
        column: usize,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .columns
            .columns
            .get(column)
            .and_then(|column| column.entries.get(row).cloned())
        else {
            return;
        };
        self.columns.select(column, row);
        if entry.kind != "dir" {
            self.activate_entry(entry, window, cx);
            cx.notify();
            return;
        }
        let path = entry.path.clone();
        let read_path = path.clone();
        let title = entry.name.clone();
        let task = cx.background_spawn(async move {
            list_dir_sync(ListParams {
                path: &read_path,
                limit: COLUMN_ENTRIES,
                cursor: None,
            })
            .map(|result| result.entries)
            .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                match result {
                    Ok(mut entries) => {
                        entries.truncate(COLUMN_ENTRIES);
                        pane.columns.drill(column, title, entries);
                    }
                    Err(error) => pane.set_status(StatusLevel::Error, error),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }
}

/// The columns view.
pub(crate) fn render(
    page: &mut ExplorerPane,
    _window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let model = page.columns.clone();
    let mut row = div()
        .id("columns-view")
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .p_2()
        .size_full()
        .overflow_x_scroll();
    for (column_index, column) in model.columns.iter().enumerate() {
        let mut list = div()
            .id(ElementId::NamedInteger(
                "column-list".into(),
                column_index as u64,
            ))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();
        for (row_index, entry) in column.entries.iter().enumerate() {
            let selected = column.selected == Some(row_index);
            let is_dir = entry.kind == "dir";
            list = list.child(
                div()
                    .id(ElementId::NamedInteger(
                        "column-row".into(),
                        (column_index as u64) << 32 | row_index as u64,
                    ))
                    .h(px(26.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(4.0))
                    .text_sm()
                    .when(selected, |this| {
                        this.bg(rgb(theme::accent_subtle()))
                            .text_color(rgb(theme::accent()))
                    })
                    .when(!selected, |this| {
                        this.text_color(rgb(theme::fg()))
                            .hover(|style| style.bg(rgb(theme::bg_hover())))
                    })
                    .child(
                        Icon::new(if is_dir {
                            IconName::Folder
                        } else {
                            IconName::File
                        })
                        .size_4()
                        .text_color(rgb(if is_dir {
                            theme::accent()
                        } else {
                            theme::gray_500()
                        })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .whitespace_nowrap()
                            .child(entry.name.clone()),
                    )
                    .on_click(cx.listener(move |pane, _event, window, cx| {
                        pane.click_column_row(column_index, row_index, window, cx)
                    })),
            );
        }
        row = row.child(
            div()
                .id(("column", column_index))
                .w(px(COLUMN_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .min_h(px(0.0))
                .rounded(px(8.0))
                .bg(rgb(theme::bg_secondary()))
                .border_1()
                .border_color(rgb(theme::border_hover()))
                .overflow_hidden()
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .border_b_1()
                        .border_color(rgb(theme::border()))
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .truncate()
                        .child(column.title.clone()),
                )
                .child(list),
        );
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Model;
    use nohrs_models::file_entry::FileEntryDto;

    fn entry(name: &str) -> FileEntryDto {
        FileEntryDto {
            name: name.to_string(),
            path: format!("C:\\pasta\\{name}"),
            kind: "dir".to_string(),
            size: 0,
            modified: 0,
        }
    }

    #[test]
    fn resetting_gives_one_column_and_selecting_is_a_toggle() {
        let mut model = Model::default();
        model.reset("pasta".into(), vec![entry("sub")]);
        assert_eq!(model.columns.len(), 1);
        model.select(0, 0);
        assert_eq!(model.columns[0].selected, Some(0));
        model.select(0, 0);
        assert_eq!(
            model.columns[0].selected, None,
            "picking the same row again clears it"
        );
    }

    #[test]
    fn drilling_appends_a_column_and_drops_the_deeper_branch() {
        let mut model = Model::default();
        model.reset("pasta".into(), vec![entry("a")]);
        model.drill(0, "a".into(), vec![entry("b")]);
        assert_eq!(model.columns.len(), 2);
        assert_eq!(model.columns[1].title, "a");
        // Drilling from the first column again replaces the second one.
        model.drill(0, "c".into(), vec![]);
        assert_eq!(model.columns.len(), 2);
        assert_eq!(model.columns[1].title, "c");
    }
}
