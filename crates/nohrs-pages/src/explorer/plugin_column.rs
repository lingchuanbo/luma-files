//! Extra listing columns fed by content plugins (design document §12, P1).
//!
//! A column is named `"<plugin-id>:<field name>"` in `[ui] plugin_columns` and
//! matches one field an enabled content plugin offers in `plugins.toml`. The
//! values come from the shared [`ContentHost`] on background threads — never
//! on the UI thread (design §3): the rows on screen are asked for first,
//! quickly, and a field that answers [`FieldResult::Delayed`] (a folder's
//! total size, say) is asked again with time allowed. Sorting by a plugin
//! column reads every row of the folder before it is in that order.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AppContext as _, Context, WeakEntity};
use nohrs_core::config::paths;
use nohrs_core::telemetry::LogErr;
use nohrs_plugins::config as plugins_file;
use nohrs_plugins::content::{FieldDef, FieldResult, FieldValue};
use nohrs_plugins::host::ContentHost;
use nohrs_plugins::tc::{TcFsPlugin, TcOptions, Timeouts};
use nohrs_services::fs::listing::FileEntryDto;

use super::entries::FolderOrder;
use super::state::ExplorerPane;

/// Width of one plugin column, in logical pixels.
pub(crate) const WIDTH: f32 = 170.0;

/// One extra column: a field of a content plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginColumn {
    /// Id of the plugin in `plugins.toml`.
    pub plugin_id: String,
    /// Name of the field, as the plugin gives it.
    pub field: String,
}

impl PluginColumn {
    /// The column's heading: the field's name, as the plugin spells it.
    pub(crate) fn label(&self) -> &str {
        &self.field
    }
}

/// The columns `[ui] plugin_columns` names, in order. A entry without both a
/// plugin id and a field name is skipped, and so is a repeat of one already
/// listed.
pub(crate) fn parse(specs: &[String]) -> Vec<PluginColumn> {
    let mut columns: Vec<PluginColumn> = Vec::new();
    for spec in specs {
        let Some((plugin_id, field)) = spec.trim().split_once(':') else {
            continue;
        };
        let (plugin_id, field) = (plugin_id.trim(), field.trim());
        if plugin_id.is_empty() || field.is_empty() {
            continue;
        }
        let column = PluginColumn {
            plugin_id: plugin_id.to_string(),
            field: field.to_string(),
        };
        if !columns.contains(&column) {
            columns.push(column);
        }
    }
    columns
}

/// What one cell shows, and how it takes part in sorting.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PluginCell {
    /// A value: its text, and its number when the plugin gave one (so a size
    /// or a count sorts as a number, not as a string).
    Value {
        /// How the cell is spelled.
        text: String,
        /// The number for sorting, when the value has one.
        number: Option<f64>,
    },
    /// The field answered, but this file has nothing in it.
    Empty,
    /// The value could not be read: plugin missing or disabled, no such
    /// field, or the call failed.
    Failed,
}

impl PluginCell {
    /// The text the cell shows: the value, nothing for a field this file has
    /// no value in, and a dash for one that could not be read.
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Value { text, .. } => text,
            Self::Empty => "",
            Self::Failed => "-",
        }
    }
}

/// What asking for one value came to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    /// The cell's value.
    Cell(PluginCell),
    /// The plugin asked to be asked again with time allowed.
    Slow,
}

/// Turns one answer of the bridge into what the cell keeps. A second, slower
/// round turns a remaining `Delayed` into an empty cell.
pub(crate) fn outcome(result: &FieldResult, slow_allowed: bool) -> Outcome {
    match result {
        FieldResult::Value(FieldValue::Int32(value)) => number(*value as f64, value.to_string()),
        FieldResult::Value(FieldValue::Int64(value)) => number(*value as f64, value.to_string()),
        FieldResult::Value(FieldValue::Float { value, text }) => Outcome::Cell(PluginCell::Value {
            text: text.clone().unwrap_or_else(|| value.to_string()),
            number: Some(*value),
        }),
        FieldResult::Value(FieldValue::Bool(value)) => number(
            if *value { 1.0 } else { 0.0 },
            if *value { "Yes" } else { "No" }.to_string(),
        ),
        FieldResult::Value(FieldValue::Date { year, month, day }) => number(
            f64::from(*year) * 10_000.0 + f64::from(*month) * 100.0 + f64::from(*day),
            format!("{year:04}-{month:02}-{day:02}"),
        ),
        FieldResult::Value(FieldValue::Time {
            hour,
            minute,
            second,
        }) => number(
            f64::from(*hour) * 3600.0 + f64::from(*minute) * 60.0 + f64::from(*second),
            format!("{hour:02}:{minute:02}:{second:02}"),
        ),
        FieldResult::Value(FieldValue::DateTime(ticks)) => {
            number(*ticks as f64, format_utc(*ticks))
        }
        FieldResult::Value(FieldValue::Text(text) | FieldValue::FullText(text)) => {
            if text.trim().is_empty() {
                Outcome::Cell(PluginCell::Empty)
            } else {
                Outcome::Cell(PluginCell::Value {
                    text: text.clone(),
                    number: None,
                })
            }
        }
        FieldResult::Empty | FieldResult::FileError => Outcome::Cell(PluginCell::Empty),
        FieldResult::Delayed if !slow_allowed => Outcome::Slow,
        FieldResult::Delayed | FieldResult::OnDemand => Outcome::Cell(PluginCell::Empty),
        FieldResult::NoSuchField | FieldResult::NotSupported | FieldResult::Err(_) => {
            Outcome::Cell(PluginCell::Failed)
        }
    }
}

fn number(value: f64, text: String) -> Outcome {
    Outcome::Cell(PluginCell::Value {
        text,
        number: Some(value),
    })
}

/// A Windows file time — 100-nanosecond ticks since 1601-01-01 — as a UTC
/// date and time, the way the CLI's probe writes it.
fn format_utc(ticks: u64) -> String {
    const TO_UNIX: u64 = 11_644_473_600;
    let Some(seconds) = (ticks / 10_000_000).checked_sub(TO_UNIX) else {
        return format!("{ticks} ticks");
    };
    let (year, month, day) = civil_from_days(i64::try_from(seconds / 86_400).unwrap_or(i64::MAX));
    let clock = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        clock / 3600,
        (clock % 3600) / 60,
        clock % 60
    )
}

/// The date of a day counted from 1970-01-01, as year, month and day.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let counted = days + 719_468;
    let era = counted.div_euclid(146_097);
    let day_of_era = counted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_pointer = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_pointer + 2) / 5 + 1).unwrap_or(u32::MAX);
    let month = if month_pointer < 10 {
        month_pointer + 3
    } else {
        month_pointer - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        u32::try_from(month).unwrap_or(u32::MAX),
        day,
    )
}

/// One resolved column: which plugin file to ask and which field of it.
#[derive(Clone)]
enum Target {
    /// A content plugin (WDX) field, asked through the shared content host.
    Wdx {
        plugin_id: String,
        dll: PathBuf,
        ini: PathBuf,
        field: u16,
    },
    /// A file system plugin's (WFX) content field (`FsContent*`).
    Wfx { plugin_id: String, field: i32 },
    /// A native WASM content plugin's field (`lumafiles:plugin/content`).
    Wasm {
        plugin_id: String,
        path: PathBuf,
        field: u32,
    },
}

/// What one background batch came back with.
pub(crate) struct Fetched {
    /// Ready cells, by (column, path).
    pub cells: Vec<((usize, String), PluginCell)>,
    /// Cells whose plugin asked for a second round with time allowed.
    pub slow: Vec<(usize, String)>,
}

/// Reads `wanted` cells, by (column, path), from the plugins `columns` name,
/// using `plugins.toml` at `file_path`. Only the fields of enabled content
/// plugins give values; a column whose plugin is missing, disabled or has no
/// such field is [`PluginCell::Failed`]. Synchronous: runs on a background
/// thread.
pub(crate) fn fetch(
    columns: &[PluginColumn],
    wanted: &[(usize, String)],
    file_path: &Path,
    slow_allowed: bool,
) -> Fetched {
    let inni_dir = paths::tc_ini_dir();
    let file = plugins_file::load(file_path).unwrap_or_default();
    let base = file_path.parent().map(Path::to_path_buf);
    let host = ContentHost::shared();
    let mut targets: HashMap<usize, Option<Target>> = HashMap::new();
    let mut fetched = Fetched {
        cells: Vec::new(),
        slow: Vec::new(),
    };
    for (column, path) in wanted {
        let target = targets.entry(*column).or_insert_with(|| {
            columns
                .get(*column)
                .and_then(|spec| resolve(spec, &file, base.as_deref(), &inni_dir, host))
        });
        let Some(target) = target.as_ref() else {
            fetched
                .cells
                .push(((*column, path.clone()), PluginCell::Failed));
            continue;
        };
        match target {
            Target::Wdx {
                plugin_id,
                dll,
                ini,
                field,
            } => {
                // A WDX plugin reads local files; a plugin file system path is
                // not a local path, so its cell stays empty.
                if super::wfx::is_location(path) {
                    fetched
                        .cells
                        .push(((*column, path.clone()), PluginCell::Empty));
                    continue;
                }
                let result = host.value(plugin_id, dll, ini, Path::new(path), *field, slow_allowed);
                match outcome(&result, slow_allowed) {
                    Outcome::Cell(cell) => fetched.cells.push(((*column, path.clone()), cell)),
                    Outcome::Slow => fetched.slow.push((*column, path.clone())),
                }
            }
            Target::Wfx { plugin_id, field } => {
                // `FsContentGetValueW` takes the plugin-internal path, and
                // only the rows of that very plugin answer it.
                let cell = if super::wfx::is_location(path) {
                    match super::wfx::content_value(path, plugin_id, *field, 0) {
                        Some(value) => PluginCell::Value {
                            text: value.text,
                            number: value.numeric,
                        },
                        None => PluginCell::Empty,
                    }
                } else {
                    PluginCell::Empty
                };
                fetched.cells.push(((*column, path.clone()), cell));
            }
            Target::Wasm {
                plugin_id,
                path: plugin_path,
                field,
            } => {
                // A WASM content plugin is handed one local file through a
                // read-only blob; a plugin file system row has no local path.
                if super::wfx::is_location(path) {
                    fetched
                        .cells
                        .push(((*column, path.clone()), PluginCell::Empty));
                    continue;
                }
                let result = super::wasm_content::value(
                    plugin_id,
                    plugin_path,
                    Path::new(path),
                    *field,
                    0,
                    slow_allowed,
                );
                match outcome(&result, slow_allowed) {
                    Outcome::Cell(cell) => fetched.cells.push(((*column, path.clone()), cell)),
                    Outcome::Slow => fetched.slow.push((*column, path.clone())),
                }
            }
        }
    }
    fetched
}

/// Resolves one configured column against `plugins.toml` and the plugin's
/// field list.
fn resolve(
    spec: &PluginColumn,
    file: &plugins_file::PluginsFile,
    base: Option<&Path>,
    ini_dir: &Path,
    host: &ContentHost,
) -> Option<Target> {
    if let Some(plugin) = file.content_plugin(&spec.plugin_id) {
        if !plugin.enabled {
            return None;
        }
        // Relative plugin paths are relative to `plugins.toml`, as in the
        // settings page.
        let dll = if plugin.path.is_absolute() {
            plugin.path.clone()
        } else {
            base?.join(&plugin.path)
        };
        let ini = ini_dir.join(format!("{}.ini", plugin.id));
        let fields: Arc<[FieldDef]> = host.fields(&plugin.id, &dll, &ini).ok()?;
        let index = fields
            .iter()
            .position(|field| field.name.trim() == spec.field.as_str())?;
        return Some(Target::Wdx {
            plugin_id: plugin.id.clone(),
            dll,
            ini,
            field: u16::try_from(index).ok()?,
        });
    }
    // Not a content plugin: a file system plugin (WFX) may offer the column
    // through `FsContentGetSupportedField` / `FsContentGetValueW`.
    if let Some(plugin) = file.wasm_plugin(&spec.plugin_id) {
        if !plugin.enabled {
            return None;
        }
        let path = super::wasm_content::resolve_path(base, &plugin.path);
        let fields = super::wasm_content::fields(&plugin.id, &path).ok()?;
        let index = fields
            .iter()
            .position(|field| field.name.trim() == spec.field.as_str())?;
        return Some(Target::Wasm {
            plugin_id: plugin.id.clone(),
            path,
            field: u32::try_from(index).ok()?,
        });
    }
    let plugin = file.fs_plugin(&spec.plugin_id)?;
    if !plugin.enabled {
        return None;
    }
    let dll = if plugin.path.is_absolute() {
        plugin.path.clone()
    } else {
        base?.join(&plugin.path)
    };
    let ini = ini_dir.join(format!("{}.ini", plugin.id));
    let opened = TcFsPlugin::open(
        &dll,
        TcOptions {
            ini_name: ini,
            bridge: None,
            timeouts: Timeouts::default(),
        },
    )
    .ok()?;
    let fields = opened.content_fields().ok()?;
    let found = fields
        .iter()
        .find(|field| field.name.trim() == spec.field.as_str())?;
    Some(Target::Wfx {
        plugin_id: plugin.id.clone(),
        field: found.index,
    })
}

/// Orders the rows by one plugin column. Values that were not read yet (or
/// did not come) go last in either direction; folders stay where the listing's
/// folder order puts them. The rows were sorted by the listing's own column
/// before this, and the sort is stable, so ties keep that order.
pub(crate) fn sort_entries(
    entries: &mut [FileEntryDto],
    column: usize,
    ascending: bool,
    folders: FolderOrder,
    values: &HashMap<(usize, String), PluginCell>,
) {
    let key_of = |entry: &FileEntryDto| -> Option<SortValue> {
        match values.get(&(column, entry.path.clone())) {
            Some(PluginCell::Value { text, number }) => Some(match number {
                Some(number) => SortValue::Number(*number),
                None => SortValue::Text(text.to_lowercase()),
            }),
            _ => None,
        }
    };
    let is_dir = |entry: &FileEntryDto| entry.kind == "dir";
    entries.sort_by(|a, b| {
        let grouping = match folders {
            FolderOrder::First => is_dir(b).cmp(&is_dir(a)),
            FolderOrder::Last => is_dir(a).cmp(&is_dir(b)),
            FolderOrder::Mixed => Ordering::Equal,
        };
        grouping.then_with(|| match (key_of(a), key_of(b)) {
            (Some(left), Some(right)) => {
                let order = left.compare(&right);
                if ascending { order } else { order.reverse() }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        })
    });
}

/// A value as sorting sees it.
#[derive(Clone, Debug, PartialEq)]
enum SortValue {
    Number(f64),
    Text(String),
}

impl SortValue {
    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(left), Self::Number(right)) => left.total_cmp(right),
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

/// What a cell shows while it is being read: nothing for the quick round, an
/// ellipsis while the slow one is on its way.
pub(crate) fn pending_text(
    key: &(usize, String),
    slow: &std::collections::HashSet<(usize, String)>,
) -> &'static str {
    if slow.contains(key) { "…" } else { "" }
}

impl ExplorerPane {
    /// Starts reading `wanted` cells (by column and path) on background
    /// threads. When the answers arrive they are cached, `Delayed` cells are
    /// asked again with time allowed, and rows re-sort when a plugin column
    /// is the listing's sort key.
    pub(crate) fn request_plugin_values(
        &mut self,
        wanted: Vec<(usize, String)>,
        slow: bool,
        cx: &mut Context<Self>,
    ) {
        if wanted.is_empty() || self.plugin_columns.is_empty() {
            return;
        }
        let mut asked = Vec::with_capacity(wanted.len());
        for key in wanted {
            if self.plugin_values.contains_key(&key)
                || self.plugin_pending.contains(&key)
                || self.plugin_slow_pending.contains(&key)
            {
                continue;
            }
            if slow {
                self.plugin_slow_pending.insert(key.clone());
            } else {
                self.plugin_pending.insert(key.clone());
            }
            asked.push(key);
        }
        if asked.is_empty() {
            return;
        }
        let columns = self.plugin_columns.clone();
        let file_path = paths::plugins_file();
        let task = cx.background_spawn(async move { fetch(&columns, &asked, &file_path, slow) });
        cx.spawn(async move |this: WeakEntity<ExplorerPane>, cx| {
            let fetched = task.await;
            this.update(cx, |page, cx| page.plugin_values_arrived(fetched, slow, cx))
                .log_err();
        })
        .detach();
    }

    fn plugin_values_arrived(&mut self, fetched: Fetched, slow: bool, cx: &mut Context<Self>) {
        let mut arrived = false;
        for (key, cell) in fetched.cells {
            if slow {
                self.plugin_slow_pending.remove(&key);
            } else {
                self.plugin_pending.remove(&key);
            }
            self.plugin_values.insert(key, cell);
            arrived = true;
        }
        let mut slow_wanted: Vec<(usize, String)> = Vec::new();
        for key in fetched.slow {
            if slow {
                // Asked again with time allowed and still not ready: leave it
                // with nothing in it rather than asking round in circles.
                self.plugin_slow_pending.remove(&key);
                self.plugin_values.insert(key, PluginCell::Empty);
                arrived = true;
            } else if self.plugin_pending.remove(&key) {
                // `request_plugin_values` below marks it pending-slow as it
                // starts the second, slower round.
                slow_wanted.push(key);
            }
        }
        // A session visits many folders; the cache is for the rows being
        // looked at, not a second index. Nothing is in flight while it is
        // cleared, or an answer for a cleared request would never land.
        if self.plugin_values.len() > 20_000
            && self.plugin_pending.is_empty()
            && self.plugin_slow_pending.is_empty()
        {
            self.plugin_values.clear();
        }
        if self.plugin_sort.is_some() && arrived {
            self.resort_by_plugin_column(cx);
        } else if arrived {
            cx.notify();
        }
        if !slow_wanted.is_empty() {
            self.request_plugin_values(slow_wanted, true, cx);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &str) -> FileEntryDto {
        FileEntryDto {
            name: name.to_string(),
            path: format!(r"C:\folder\{name}"),
            kind: kind.to_string(),
            size: 0,
            modified: 0,
        }
    }

    fn value(text: &str, number: Option<f64>) -> PluginCell {
        PluginCell::Value {
            text: text.to_string(),
            number,
        }
    }

    #[test]
    fn columns_are_parsed_from_plugin_id_and_field_name() {
        let parsed = parse(&[
            "dirsizecalc:Size".to_string(),
            " dirsizecalc : File Count ".to_string(),
            "missing-colon".to_string(),
            ":Size".to_string(),
            "dirsizecalc:".to_string(),
            "dirsizecalc:Size".to_string(),
        ]);
        assert_eq!(
            parsed,
            [
                PluginColumn {
                    plugin_id: "dirsizecalc".into(),
                    field: "Size".into()
                },
                PluginColumn {
                    plugin_id: "dirsizecalc".into(),
                    field: "File Count".into()
                }
            ]
        );
        assert_eq!(parsed[0].label(), "Size");
        assert!(parse(&[]).is_empty());
    }

    #[test]
    fn field_values_become_cells_with_text_and_a_sort_number() {
        assert_eq!(
            outcome(&FieldResult::Value(FieldValue::Int64(67)), false),
            Outcome::Cell(value("67", Some(67.0)))
        );
        assert_eq!(
            outcome(
                &FieldResult::Value(FieldValue::Float {
                    value: 1235532.0,
                    text: Some("1,235,532".into()),
                }),
                false
            ),
            Outcome::Cell(value("1,235,532", Some(1235532.0)))
        );
        assert_eq!(
            outcome(&FieldResult::Value(FieldValue::Text("No".into())), false),
            Outcome::Cell(value("No", None))
        );
        assert_eq!(
            outcome(&FieldResult::Value(FieldValue::Text("  ".into())), false),
            Outcome::Cell(PluginCell::Empty)
        );
        assert_eq!(
            outcome(&FieldResult::Empty, false),
            Outcome::Cell(PluginCell::Empty)
        );
        assert_eq!(outcome(&FieldResult::Delayed, false), Outcome::Slow);
        assert_eq!(
            outcome(&FieldResult::Delayed, true),
            Outcome::Cell(PluginCell::Empty)
        );
        assert_eq!(
            outcome(&FieldResult::OnDemand, false),
            Outcome::Cell(PluginCell::Empty)
        );
        assert_eq!(
            outcome(
                &FieldResult::Err(nohrs_plugins::PluginError::Crashed),
                false
            ),
            Outcome::Cell(PluginCell::Failed)
        );
        assert_eq!(
            outcome(&FieldResult::NoSuchField, false),
            Outcome::Cell(PluginCell::Failed)
        );
    }

    #[test]
    fn a_file_time_is_spelled_as_a_utc_date_and_time() {
        // 2026-12-19T12:00:00Z in Windows file time ticks.
        assert_eq!(
            format_utc(134_421_552_000_000_000),
            "2026-12-19 12:00:00 UTC"
        );
        assert_eq!(format_utc(0), "0 ticks");
    }

    #[test]
    fn a_plugin_column_sorts_numbers_numerically_and_ignores_the_case_of_text() {
        let mut rows = vec![
            entry("big.bin", "file"),
            entry("small.bin", "file"),
            entry("middle.bin", "file"),
            entry("folder", "dir"),
            entry("unknown.bin", "file"),
        ];
        let key = |name: &str| (0, format!(r"C:\folder\{name}"));
        let mut values: HashMap<(usize, String), PluginCell> = HashMap::new();
        // Values are deliberately not in name order: "9" < "10" < "100".
        values.insert(key("big.bin"), value("100", Some(100.0)));
        values.insert(key("small.bin"), value("9", Some(9.0)));
        values.insert(key("middle.bin"), value("10", Some(10.0)));
        values.insert(key("folder"), value("50", Some(50.0)));

        sort_entries(&mut rows, 0, true, FolderOrder::First, &values);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "folder",
                "small.bin",
                "middle.bin",
                "big.bin",
                "unknown.bin"
            ]
        );

        // Descending: numbers the other way, but what has no value stays last.
        sort_entries(&mut rows, 0, false, FolderOrder::First, &values);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "folder",
                "big.bin",
                "middle.bin",
                "small.bin",
                "unknown.bin"
            ]
        );

        // Folders last puts the folder after every file, whatever its value.
        sort_entries(&mut rows, 0, true, FolderOrder::Last, &values);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "small.bin",
                "middle.bin",
                "big.bin",
                "unknown.bin",
                "folder"
            ]
        );

        // Text compares without case and stays stable for equal values.
        let mut text_rows = vec![entry("b.txt", "file"), entry("A.txt", "file")];
        let mut text_values: HashMap<(usize, String), PluginCell> = HashMap::new();
        text_values.insert((0, r"C:\folder\b.txt".into()), value("beta", None));
        text_values.insert((0, r"C:\folder\A.txt".into()), value("Alpha", None));
        sort_entries(&mut text_rows, 0, true, FolderOrder::Mixed, &text_values);
        let names: Vec<&str> = text_rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["A.txt", "b.txt"]);
    }
}
