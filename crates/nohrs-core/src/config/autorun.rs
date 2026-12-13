//! The `autorun.toml` model: a short list of tasks run once at startup
//! (docs/LumaFiles-自动启动任务方案.md).
//!
//! Pure logic, no file I/O — same split as [`super::quick_launch`]: the
//! caller decides where the file lives and when it is read or written, which
//! is what keeps blocking filesystem work off the UI thread.
//!
//! Parsing is lenient on purpose: the file is hand-written, so a task this
//! build cannot make sense of is dropped with a [`Warning`] rather than
//! failing the whole file — one typo in task #5 must not stop tasks #1..#4
//! from running. The only hard failure is TOML that does not parse at all, or
//! a `schema_version` newer than this build understands.

use std::path::Path;

/// Version of the `autorun.toml` schema this build understands.
pub const SCHEMA_VERSION: u32 = 1;

/// Most tasks a file may hold. A hand-written startup list staying in the
/// low tens is itself a signal something grew out of scope; this is a safety
/// rail, not a design target.
pub const MAX_TASKS: usize = 256;

/// Longest task `id`, in characters.
pub const MAX_ID_CHARS: usize = 64;

/// Starter content for a fresh file: enabled, no tasks yet, and a commented
/// example so a hand edit has something to copy from.
pub const STARTER: &str = "schema_version = 1\n\n[autorun]\nenabled = true\n\n# [[task]]\n# id   = \"example\"\n# kind = \"delay\"\n# ms   = 300\n";

/// One task of the file's `[[task]]` array.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    /// Identifies the task in logs and in the settings page. Unique within
    /// the file; `^[A-Za-z0-9_-]{1,64}$`.
    pub id: String,
    /// A human label shown instead of `id` when present.
    pub name: Option<String>,
    /// Skipped, but kept in the file, when `false`.
    pub enabled: bool,
    /// Whether a failure of this task should still let the remaining tasks
    /// run. Defaults to `true`: one wrong path must not strand the rest of
    /// the list.
    pub continue_on_error: bool,
    /// What the task actually does.
    pub kind: TaskKind,
}

/// What one task does. Mirrors the handful of things Total Commander's
/// Autorun plugin offers (run a file, set an environment variable, delay,
/// write a config value), reimplemented natively rather than bridged
/// (docs/LumaFiles-自动启动任务方案.md §1, §6).
#[derive(Debug, Clone, PartialEq)]
pub enum TaskKind {
    /// Waits before the next task starts.
    Delay {
        /// How long to wait, in milliseconds.
        ms: u64,
    },
    /// Sets a process environment variable for the rest of this run.
    SetEnv {
        /// The variable's name.
        key: String,
        /// The value to set it to.
        value: String,
    },
    /// Starts a program, fire-and-forget.
    Run {
        /// Target path; may use the same `%ENV%` / `%LumaFiles%` / `{portable}`
        /// variables a quick-launch item does.
        path: String,
        /// Command-line arguments, as one string.
        args: String,
        /// Working directory; the executable's own folder when empty.
        cwd: String,
        /// Starts elevated (UAC) when `true`.
        admin: bool,
        /// Asks for a hidden window. Accepted for forward compatibility; not
        /// yet honored by the runner (recorded as a note, not an error).
        hidden: bool,
        /// Asks the task to wait for the process to exit before the next task
        /// starts. Accepted for forward compatibility; not yet honored.
        wait: bool,
        /// Upper bound on that wait, in milliseconds. Meaningless while
        /// `wait` is not honored.
        timeout_ms: u64,
    },
    /// Writes one value to `config.toml` (or whichever split file owns that
    /// key), the same way the settings page does.
    ConfigSet {
        /// `"section.key"`, e.g. `"ui.show_hidden"`.
        path: String,
        /// The value to write, already in TOML form (e.g. `"true"`,
        /// `"\"dark\""`).
        value: String,
    },
    /// Loads a plugin by id. **Not implemented**: `nohrs-plugin-host` does
    /// not exist yet (P4 in `docs/ROADMAP.md`; `[plugins]` in `config.toml`
    /// is itself only a forward-compatible draft today). Parsed and kept in
    /// the file so an author can write it ahead of time, but the runner
    /// reports it as unsupported rather than pretending to load anything
    /// (docs/LumaFiles-自动启动任务方案.md §6).
    LoadPlugin {
        /// The plugin's id, e.g. `"core/git"`.
        plugin_id: String,
    },
    /// Runs one of LumaFiles' own internal commands. **Not implemented**:
    /// those commands are bound to a window's current selection, and autorun
    /// runs with no window at all. Parsed and kept in the file for the same
    /// forward-compatibility reason as `load_plugin`.
    Action {
        /// The command's id, as LumaFiles' own command registry names it.
        command: String,
    },
}

impl TaskKind {
    /// The `kind = "..."` name this variant round-trips as.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Delay { .. } => "delay",
            Self::SetEnv { .. } => "set_env",
            Self::Run { .. } => "run",
            Self::ConfigSet { .. } => "config_set",
            Self::LoadPlugin { .. } => "load_plugin",
            Self::Action { .. } => "action",
        }
    }
}

/// Everything repaired or dropped while reading a file, in file order.
#[derive(Debug, Clone, PartialEq)]
pub enum Warning {
    /// `schema_version = 0` (or absent) was read as version 1.
    SchemaVersionZero,
    /// More tasks than [`MAX_TASKS`]; the rest were dropped.
    TooManyTasks {
        /// How many the file asked for.
        found: usize,
    },
    /// A second task used an `id` the first one already had; the later one
    /// was dropped.
    DuplicateId {
        /// The repeated id.
        id: String,
    },
    /// A task could not be understood and was dropped.
    InvalidTask {
        /// Its position in the file (0-based), for files with no usable `id`.
        index: usize,
        /// Its `id`, when it has a usable one.
        id: Option<String>,
        /// Why it was dropped.
        reason: String,
    },
}

impl Warning {
    /// One line suitable for a log or a status message.
    pub fn message(&self) -> String {
        match self {
            Self::SchemaVersionZero => "schema_version is 0 or missing; treated as 1".to_string(),
            Self::TooManyTasks { found } => {
                format!("{found} tasks found; only the first {MAX_TASKS} run")
            }
            Self::DuplicateId { id } => {
                format!("task {id:?} repeats an earlier id; the later one was dropped")
            }
            Self::InvalidTask { index, id, reason } => match id {
                Some(id) => format!("task {id:?} (#{index}) was dropped: {reason}"),
                None => format!("task #{index} was dropped: {reason}"),
            },
        }
    }
}

/// Why a file could not be read at all.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AutorunError {
    /// The file is not valid TOML.
    #[error("line {line}, column {column}: {message}")]
    Parse {
        /// 1-based line of the offending text.
        line: usize,
        /// 1-based character column of the offending text.
        column: usize,
        /// What the parser said.
        message: String,
    },
    /// The file was written by a newer build; refused rather than silently
    /// dropping fields this build cannot represent.
    #[error("the file was written by a newer version (schema {found})")]
    UnsupportedVersion {
        /// The version the file declares.
        found: u32,
    },
    /// The in-memory list could not be rendered back to TOML.
    #[error("could not write the file: {message}")]
    Serialize {
        /// What the serializer said.
        message: String,
    },
}

/// A parsed, repaired file.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// `[autorun] enabled`: the file's own pause switch, independent of the
    /// advanced-settings switch that gates whether this file is read at all.
    pub enabled: bool,
    /// The tasks that survived validation, in file order.
    pub tasks: Vec<Task>,
    /// Everything that was repaired or dropped along the way.
    pub warnings: Vec<Warning>,
}

/// Parses `text` and repairs it, reporting what was repaired.
pub fn parse(text: &str) -> Result<Parsed, AutorunError> {
    let raw: toml::Table = toml::from_str(text).map_err(|error| parse_error(text, &error))?;

    let mut warnings = Vec::new();

    let schema_version = raw
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        .unwrap_or(0);
    if schema_version == 0 {
        warnings.push(Warning::SchemaVersionZero);
    } else if schema_version as u64 > u64::from(SCHEMA_VERSION) {
        return Err(AutorunError::UnsupportedVersion {
            found: schema_version as u32,
        });
    }

    let enabled = raw
        .get("autorun")
        .and_then(toml::Value::as_table)
        .and_then(|section| section.get("enabled"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);

    let raw_tasks = raw
        .get("task")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();

    let found = raw_tasks.len();
    if found > MAX_TASKS {
        warnings.push(Warning::TooManyTasks { found });
    }

    let mut tasks = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (index, entry) in raw_tasks.into_iter().take(MAX_TASKS).enumerate() {
        let Some(table) = entry.as_table() else {
            warnings.push(Warning::InvalidTask {
                index,
                id: None,
                reason: "not a table".to_string(),
            });
            continue;
        };
        match read_task(table) {
            Ok(task) => {
                if !seen_ids.insert(task.id.clone()) {
                    warnings.push(Warning::DuplicateId { id: task.id });
                    continue;
                }
                tasks.push(task);
            }
            Err(reason) => {
                let id = table
                    .get("id")
                    .and_then(toml::Value::as_str)
                    .map(str::to_string);
                warnings.push(Warning::InvalidTask { index, id, reason });
            }
        }
    }

    Ok(Parsed {
        enabled,
        tasks,
        warnings,
    })
}

/// Reads one `[[task]]` table, or says why it could not be understood.
fn read_task(table: &toml::Table) -> Result<Task, String> {
    let id = table
        .get("id")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "missing or empty \"id\"".to_string())?;
    if id.chars().count() > MAX_ID_CHARS {
        return Err(format!("\"id\" is longer than {MAX_ID_CHARS} characters"));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("\"id\" must be letters, digits, \"_\" or \"-\"".to_string());
    }
    let id = id.to_string();

    let name = table
        .get("name")
        .and_then(toml::Value::as_str)
        .map(str::to_string);
    let enabled = table
        .get("enabled")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    let continue_on_error = table
        .get("continue_on_error")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);

    let kind_name = table
        .get("kind")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| "missing \"kind\"".to_string())?;
    let kind = read_kind(kind_name, table)?;

    Ok(Task {
        id,
        name,
        enabled,
        continue_on_error,
        kind,
    })
}

fn string_field(table: &toml::Table, key: &str) -> Option<String> {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_string)
}

fn required_string(table: &toml::Table, key: &str) -> Result<String, String> {
    string_field(table, key).ok_or_else(|| format!("missing \"{key}\""))
}

fn bool_field(table: &toml::Table, key: &str, default: bool) -> bool {
    table
        .get(key)
        .and_then(toml::Value::as_bool)
        .unwrap_or(default)
}

fn u64_field(table: &toml::Table, key: &str) -> Option<u64> {
    table
        .get(key)
        .and_then(toml::Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
}

fn read_kind(kind: &str, table: &toml::Table) -> Result<TaskKind, String> {
    match kind {
        "delay" => {
            let ms = u64_field(table, "ms").ok_or_else(|| "missing \"ms\"".to_string())?;
            Ok(TaskKind::Delay { ms })
        }
        "set_env" => Ok(TaskKind::SetEnv {
            key: required_string(table, "key")?,
            value: required_string(table, "value")?,
        }),
        "run" => Ok(TaskKind::Run {
            path: required_string(table, "path")?,
            args: string_field(table, "args").unwrap_or_default(),
            cwd: string_field(table, "cwd").unwrap_or_default(),
            admin: bool_field(table, "admin", false),
            hidden: bool_field(table, "hidden", false),
            wait: bool_field(table, "wait", false),
            timeout_ms: u64_field(table, "timeout_ms").unwrap_or(5_000),
        }),
        "config_set" => Ok(TaskKind::ConfigSet {
            path: required_string(table, "path")?,
            value: required_string(table, "value")?,
        }),
        "load_plugin" => Ok(TaskKind::LoadPlugin {
            plugin_id: required_string(table, "plugin_id")?,
        }),
        "action" => Ok(TaskKind::Action {
            command: required_string(table, "command")?,
        }),
        other => Err(format!("unknown \"kind\" {other:?}")),
    }
}

fn parse_error(text: &str, error: &toml::de::Error) -> AutorunError {
    let offset = error.span().map_or(0, |span| span.start).min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    let column = before[line_start..].chars().count() + 1;
    AutorunError::Parse {
        line,
        column,
        message: error.message().to_string(),
    }
}

/// Renders `enabled` and `tasks` back to TOML, for the settings page's task
/// editor.
///
/// Comments the author wrote by hand are not preserved: this is a full
/// rewrite of the document, the same tradeoff `quick_launch::to_toml` makes
/// for `quicklaunch.toml`. Built from [`toml::Value`] rather than a derived
/// `Serialize`, so [`Task`]/[`TaskKind`] can stay the permissive, hand-parsed
/// shape [`parse`] needs (one bad task must not fail the whole array, which a
/// derived `Vec<Task>` deserialize would) while still getting the crate's own
/// string quoting and escaping for free on the way back out.
pub fn to_toml(enabled: bool, tasks: &[Task]) -> Result<String, AutorunError> {
    let mut autorun_section = toml::Table::new();
    autorun_section.insert("enabled".to_string(), toml::Value::Boolean(enabled));

    let mut document = toml::Table::new();
    document.insert(
        "schema_version".to_string(),
        toml::Value::Integer(i64::from(SCHEMA_VERSION)),
    );
    document.insert("autorun".to_string(), toml::Value::Table(autorun_section));
    if !tasks.is_empty() {
        let values = tasks
            .iter()
            .map(task_table)
            .map(toml::Value::Table)
            .collect();
        document.insert("task".to_string(), toml::Value::Array(values));
    }

    toml::to_string(&document).map_err(|error| AutorunError::Serialize {
        message: error.to_string(),
    })
}

/// One `[[task]]` entry of [`to_toml`].
fn task_table(task: &Task) -> toml::Table {
    let mut table = toml::Table::new();
    table.insert("id".to_string(), toml::Value::String(task.id.clone()));
    if let Some(name) = &task.name {
        table.insert("name".to_string(), toml::Value::String(name.clone()));
    }
    table.insert("enabled".to_string(), toml::Value::Boolean(task.enabled));
    table.insert(
        "continue_on_error".to_string(),
        toml::Value::Boolean(task.continue_on_error),
    );
    table.insert(
        "kind".to_string(),
        toml::Value::String(task.kind.name().to_string()),
    );
    match &task.kind {
        TaskKind::Delay { ms } => {
            table.insert("ms".to_string(), toml::Value::Integer(*ms as i64));
        }
        TaskKind::SetEnv { key, value } => {
            table.insert("key".to_string(), toml::Value::String(key.clone()));
            table.insert("value".to_string(), toml::Value::String(value.clone()));
        }
        TaskKind::Run {
            path,
            args,
            cwd,
            admin,
            hidden,
            wait,
            timeout_ms,
        } => {
            table.insert("path".to_string(), toml::Value::String(path.clone()));
            if !args.is_empty() {
                table.insert("args".to_string(), toml::Value::String(args.clone()));
            }
            if !cwd.is_empty() {
                table.insert("cwd".to_string(), toml::Value::String(cwd.clone()));
            }
            if *admin {
                table.insert("admin".to_string(), toml::Value::Boolean(true));
            }
            if *hidden {
                table.insert("hidden".to_string(), toml::Value::Boolean(true));
            }
            if *wait {
                table.insert("wait".to_string(), toml::Value::Boolean(true));
                table.insert(
                    "timeout_ms".to_string(),
                    toml::Value::Integer(*timeout_ms as i64),
                );
            }
        }
        TaskKind::ConfigSet { path, value } => {
            table.insert("path".to_string(), toml::Value::String(path.clone()));
            table.insert("value".to_string(), toml::Value::String(value.clone()));
        }
        TaskKind::LoadPlugin { plugin_id } => {
            table.insert(
                "plugin_id".to_string(),
                toml::Value::String(plugin_id.clone()),
            );
        }
        TaskKind::Action { command } => {
            table.insert("command".to_string(), toml::Value::String(command.clone()));
        }
    }
    table
}

/// Create `autorun.toml` with [`STARTER`]'s content only if it does not
/// already exist. Returns `true` if a new file was written.
pub fn ensure_exists(path: &Path) -> std::io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Triggered by one explicit button click or the background startup
    // check, never per-frame.
    #[allow(clippy::disallowed_methods)]
    std::fs::write(path, STARTER)?;
    Ok(true)
}

/// One line of a Total Commander "Autorun" plugin `autorun.cfg` that [`import_tc_cfg`]
/// did not turn into a task, kept verbatim so nothing is silently dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct TcImportWarning {
    /// 1-based line number in the source file.
    pub line: usize,
    /// The line's own text, trimmed.
    pub text: String,
    /// Why it was not converted.
    pub reason: String,
}

/// What [`import_tc_cfg`] made of a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TcImportOutcome {
    /// The tasks it could build, in file order, each with a generated
    /// `id` (`tc-import-N`): the source format has no concept of one.
    pub tasks: Vec<Task>,
    /// The lines it could not turn into a task.
    pub warnings: Vec<TcImportWarning>,
}

/// Converts a Total Commander "Autorun" plugin `autorun.cfg` into the
/// [`Task`] list this file's own model understands
/// (docs/LumaFiles-自动启动任务方案.md §1, §6).
///
/// **This is a best-effort reading, not a verified 1:1 translation of an
/// official grammar.** The Autorun plugin's own page
/// (<https://totalcmd.net/plugins/autorun>) only describes what it can do in
/// prose — "run a file, execute TC's command (both cm_ and em_), set
/// environment variable, set delay between commands, write value to ini
/// file, load library or plugin" — and does not publish the exact keyword
/// syntax of its configuration file. The commands below follow the common
/// `Keyword=value` / `Keyword value` line shape most such plugin config
/// files use, built from that description; a real-world `autorun.cfg` with
/// different exact keywords is read line by line regardless, and any line
/// this importer does not recognize becomes a [`TcImportWarning`] instead of
/// being silently dropped or guessed into the wrong task.
///
/// Recognized, case-insensitive, one command per line, either
/// `Keyword=value` or `Keyword value`:
///
/// | TC command | Task produced |
/// |---|---|
/// | `RunFile=<path>[,<args>]` | `run` |
/// | `Command=<cm_… or em_…>` | `action` (§6: parsed, not yet executable) |
/// | `SetEnv=<name>,<value>` | `set_env` |
/// | `Delay=<ms>` | `delay` |
/// | `LoadLibrary=<path>` / `LoadPlugin=<path>` | `load_plugin` (§6: parsed, not yet executable) |
///
/// Deliberately **not** converted: `WriteIni=<file>,<section>,<key>,<value>`
/// targets an arbitrary ini file chosen by the line itself, while this
/// file's own `config_set` only ever writes LumaFiles' own configuration
/// files. Treating the two as equivalent could silently write to the wrong
/// file under a name that only looks familiar; a `WriteIni` line is reported
/// as a warning instead, so the author can decide by hand.
///
/// Comment lines (`;` or `#` prefix), blank lines, and `[section]` headers
/// are skipped without a warning: they carry nothing to convert.
pub fn import_tc_cfg(text: &str) -> TcImportOutcome {
    let mut tasks = Vec::new();
    let mut warnings = Vec::new();
    let mut counter = 0usize;

    for (index, raw_line) in text.lines().enumerate() {
        let line_number = index + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with(';')
            || trimmed.starts_with('#')
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            continue;
        }

        let (keyword, rest) = split_tc_line(trimmed);
        let lower = keyword.to_ascii_lowercase();
        let kind = match lower.as_str() {
            "runfile" => {
                let (path, args) = split_tc_arg(rest);
                if path.is_empty() {
                    warnings.push(tc_warning(line_number, trimmed, "missing a path"));
                    continue;
                }
                Some(TaskKind::Run {
                    path: path.to_string(),
                    args: args.to_string(),
                    cwd: String::new(),
                    admin: false,
                    hidden: false,
                    wait: false,
                    timeout_ms: 5_000,
                })
            }
            "command" => {
                if rest.is_empty() {
                    warnings.push(tc_warning(line_number, trimmed, "missing a command id"));
                    continue;
                }
                Some(TaskKind::Action {
                    command: rest.to_string(),
                })
            }
            "setenv" => {
                let (name, value) = split_tc_arg(rest);
                if name.is_empty() {
                    warnings.push(tc_warning(line_number, trimmed, "missing a variable name"));
                    continue;
                }
                Some(TaskKind::SetEnv {
                    key: name.to_string(),
                    value: value.to_string(),
                })
            }
            "delay" => match rest.trim().parse::<u64>() {
                Ok(ms) => Some(TaskKind::Delay { ms }),
                Err(_) => {
                    warnings.push(tc_warning(
                        line_number,
                        trimmed,
                        "\"Delay\" needs a number of milliseconds",
                    ));
                    continue;
                }
            },
            "loadlibrary" | "loadplugin" => {
                if rest.is_empty() {
                    warnings.push(tc_warning(line_number, trimmed, "missing a path"));
                    continue;
                }
                Some(TaskKind::LoadPlugin {
                    plugin_id: rest.to_string(),
                })
            }
            "writeini" => {
                warnings.push(tc_warning(
                    line_number,
                    trimmed,
                    "\"WriteIni\" targets an arbitrary ini file; LumaFiles' own \
                     \"config_set\" only writes its own configuration, so this line \
                     was left for you to convert by hand",
                ));
                continue;
            }
            _ => {
                warnings.push(tc_warning(line_number, trimmed, "unrecognized command"));
                continue;
            }
        };
        if let Some(kind) = kind {
            counter += 1;
            tasks.push(Task {
                id: format!("tc-import-{counter}"),
                name: None,
                enabled: true,
                continue_on_error: true,
                kind,
            });
        }
    }

    TcImportOutcome { tasks, warnings }
}

fn tc_warning(line: usize, text: &str, reason: &str) -> TcImportWarning {
    TcImportWarning {
        line,
        text: text.to_string(),
        reason: reason.to_string(),
    }
}

/// Splits a trimmed line into its keyword and the rest, on `=` if the line
/// has one before any whitespace, otherwise on the first run of whitespace.
/// Covers both `Keyword=value` and `Keyword value` without needing to know
/// which one a given real-world file uses.
fn split_tc_line(line: &str) -> (&str, &str) {
    let equals_at = line.find('=');
    let space_at = line.find(char::is_whitespace);
    match (equals_at, space_at) {
        (Some(equals), Some(space)) if equals < space => {
            (&line[..equals], line[equals + 1..].trim())
        }
        (Some(equals), None) => (&line[..equals], line[equals + 1..].trim()),
        (_, Some(space)) => (&line[..space], line[space + 1..].trim()),
        (None, None) => (line, ""),
    }
}

/// Splits a two-part argument on the first `,`, or on the first run of
/// whitespace if there is no comma — `SetEnv=NAME,VALUE` and
/// `SetEnv NAME VALUE` both work.
fn split_tc_arg(rest: &str) -> (&str, &str) {
    if let Some(comma) = rest.find(',') {
        (rest[..comma].trim(), rest[comma + 1..].trim())
    } else if let Some(space) = rest.find(char::is_whitespace) {
        (rest[..space].trim(), rest[space + 1..].trim())
    } else {
        (rest.trim(), "")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_has_no_tasks_and_is_enabled() {
        let parsed = parse("").unwrap();
        assert!(parsed.enabled);
        assert!(parsed.tasks.is_empty());
        assert_eq!(parsed.warnings, vec![Warning::SchemaVersionZero]);
    }

    #[test]
    fn the_four_task_kinds_round_trip() {
        let text = r#"
            schema_version = 1

            [autorun]
            enabled = true

            [[task]]
            id = "wait-a-bit"
            kind = "delay"
            ms = 300

            [[task]]
            id = "mark-env"
            kind = "set_env"
            key = "LUMA_STARTED_FROM"
            value = "autorun"

            [[task]]
            id = "run-sidecar"
            kind = "run"
            path = "%LumaFiles%\\tools\\warmup.exe"
            hidden = true

            [[task]]
            id = "apply-setting"
            kind = "config_set"
            path = "ui.show_hidden"
            value = "true"
        "#;
        let parsed = parse(text).unwrap();
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.tasks.len(), 4);
        assert_eq!(parsed.tasks[0].kind, TaskKind::Delay { ms: 300 });
        assert_eq!(
            parsed.tasks[1].kind,
            TaskKind::SetEnv {
                key: "LUMA_STARTED_FROM".to_string(),
                value: "autorun".to_string(),
            }
        );
        assert_eq!(
            parsed.tasks[2].kind,
            TaskKind::Run {
                path: "%LumaFiles%\\tools\\warmup.exe".to_string(),
                args: String::new(),
                cwd: String::new(),
                admin: false,
                hidden: true,
                wait: false,
                timeout_ms: 5_000,
            }
        );
        assert_eq!(
            parsed.tasks[3].kind,
            TaskKind::ConfigSet {
                path: "ui.show_hidden".to_string(),
                value: "true".to_string(),
            }
        );
    }

    #[test]
    fn a_task_missing_its_required_field_is_dropped_not_fatal() {
        let text = r#"
            [[task]]
            id = "broken"
            kind = "delay"

            [[task]]
            id = "fine"
            kind = "delay"
            ms = 10
        "#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].id, "fine");
        assert!(parsed.warnings.iter().any(
            |warning| matches!(warning, Warning::InvalidTask { id: Some(id), .. } if id == "broken")
        ));
    }

    #[test]
    fn a_duplicate_id_drops_the_later_task() {
        let text = r#"
            [[task]]
            id = "same"
            kind = "delay"
            ms = 1

            [[task]]
            id = "same"
            kind = "delay"
            ms = 2
        "#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].kind, TaskKind::Delay { ms: 1 });
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| matches!(warning, Warning::DuplicateId { id } if id == "same"))
        );
    }

    #[test]
    fn an_unknown_kind_is_dropped_not_fatal() {
        let text = r#"
            [[task]]
            id = "mystery"
            kind = "frobnicate"
        "#;
        let parsed = parse(text).unwrap();
        assert!(parsed.tasks.is_empty());
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| matches!(warning, Warning::InvalidTask { id: Some(id), .. } if id == "mystery"))
        );
    }

    #[test]
    fn a_newer_schema_version_is_refused() {
        let error = parse("schema_version = 99").unwrap_err();
        assert!(matches!(
            error,
            AutorunError::UnsupportedVersion { found: 99 }
        ));
    }

    #[test]
    fn the_local_switch_can_disable_without_removing_tasks() {
        let text = r#"
            [autorun]
            enabled = false

            [[task]]
            id = "still-here"
            kind = "delay"
            ms = 1
        "#;
        let parsed = parse(text).unwrap();
        assert!(!parsed.enabled);
        assert_eq!(parsed.tasks.len(), 1);
    }

    #[test]
    fn the_two_placeholder_kinds_parse() {
        let text = r#"
            schema_version = 1

            [[task]]
            id = "preload"
            kind = "load_plugin"
            plugin_id = "core/git"

            [[task]]
            id = "copy"
            kind = "action"
            command = "cm_CopyToClipboard"
        "#;
        let parsed = parse(text).unwrap();
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.tasks.len(), 2);
        assert_eq!(
            parsed.tasks[0].kind,
            TaskKind::LoadPlugin {
                plugin_id: "core/git".to_string(),
            }
        );
        assert_eq!(
            parsed.tasks[1].kind,
            TaskKind::Action {
                command: "cm_CopyToClipboard".to_string(),
            }
        );
    }

    #[test]
    fn to_toml_round_trips_through_parse() {
        let tasks = vec![
            task_fixture("wait", TaskKind::Delay { ms: 300 }),
            task_fixture(
                "mark",
                TaskKind::SetEnv {
                    key: "A".to_string(),
                    value: "B".to_string(),
                },
            ),
        ];
        let text = to_toml(true, &tasks).unwrap();
        let parsed = parse(&text).unwrap();
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert!(parsed.enabled);
        assert_eq!(parsed.tasks, tasks);
    }

    #[test]
    fn to_toml_of_no_tasks_omits_the_task_array() {
        let text = to_toml(false, &[]).unwrap();
        assert!(!text.contains("[[task]]"));
        let parsed = parse(&text).unwrap();
        assert!(!parsed.enabled);
        assert!(parsed.tasks.is_empty());
    }

    fn task_fixture(id: &str, kind: TaskKind) -> Task {
        Task {
            id: id.to_string(),
            name: None,
            enabled: true,
            continue_on_error: true,
            kind,
        }
    }

    // Three worked examples of `import_tc_cfg`, each a plausible
    // `autorun.cfg` an author migrating from the TC Autorun plugin might
    // actually have (docs/LumaFiles-自动启动任务方案.md §7).

    /// Example 1: a plain, well-formed file using every command that maps to
    /// a real task, in the `Keyword=value` style.
    #[test]
    fn tc_import_example_1_a_well_formed_file() {
        let text = "\
; Comentário do autor, deve ser ignorado
[autorun]
RunFile=%COMMANDER_PATH%\\tools\\warmup.exe,--quiet
SetEnv=LUMA_STARTED_FROM,autorun
Delay=300
Command=cm_RefreshView
";
        let outcome = import_tc_cfg(text);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(outcome.tasks.len(), 4);
        assert_eq!(
            outcome.tasks[0].kind,
            TaskKind::Run {
                path: "%COMMANDER_PATH%\\tools\\warmup.exe".to_string(),
                args: "--quiet".to_string(),
                cwd: String::new(),
                admin: false,
                hidden: false,
                wait: false,
                timeout_ms: 5_000,
            }
        );
        assert_eq!(
            outcome.tasks[1].kind,
            TaskKind::SetEnv {
                key: "LUMA_STARTED_FROM".to_string(),
                value: "autorun".to_string(),
            }
        );
        assert_eq!(outcome.tasks[2].kind, TaskKind::Delay { ms: 300 });
        assert_eq!(
            outcome.tasks[3].kind,
            TaskKind::Action {
                command: "cm_RefreshView".to_string(),
            }
        );
    }

    /// Example 2: the space-separated style instead of `Keyword=value`, a
    /// `LoadLibrary` line, and a `WriteIni` line that must come back as a
    /// warning rather than a guessed `config_set`.
    #[test]
    fn tc_import_example_2_space_separated_and_write_ini() {
        let text = "\
# Outro estilo, com espaço em vez de =
RunFile C:\\Tools\\sync.exe --once
LoadLibrary C:\\TC\\plugins\\mytool.dll
WriteIni wincmd.ini,Configuration,ShowHiddenSystem,1
";
        let outcome = import_tc_cfg(text);
        assert_eq!(outcome.tasks.len(), 2);
        assert_eq!(
            outcome.tasks[0].kind,
            TaskKind::Run {
                path: "C:\\Tools\\sync.exe".to_string(),
                args: "--once".to_string(),
                cwd: String::new(),
                admin: false,
                hidden: false,
                wait: false,
                timeout_ms: 5_000,
            }
        );
        assert_eq!(
            outcome.tasks[1].kind,
            TaskKind::LoadPlugin {
                plugin_id: "C:\\TC\\plugins\\mytool.dll".to_string(),
            }
        );
        assert_eq!(outcome.warnings.len(), 1);
        assert_eq!(outcome.warnings[0].line, 4);
        assert!(outcome.warnings[0].reason.contains("WriteIni"));
    }

    /// Example 3: a messy, partly hand-edited file — a typo'd command, a
    /// `Delay` with no number, and a blank line — none of which should stop
    /// the lines around them from converting.
    #[test]
    fn tc_import_example_3_a_messy_file_keeps_going() {
        let text = "\
RunFile=notepad.exe

Delay=soon
Deley=100
SetEnv=OK,yes
";
        let outcome = import_tc_cfg(text);
        assert_eq!(outcome.tasks.len(), 2);
        assert_eq!(
            outcome.tasks[0].kind,
            TaskKind::Run {
                path: "notepad.exe".to_string(),
                args: String::new(),
                cwd: String::new(),
                admin: false,
                hidden: false,
                wait: false,
                timeout_ms: 5_000,
            }
        );
        assert_eq!(
            outcome.tasks[1].kind,
            TaskKind::SetEnv {
                key: "OK".to_string(),
                value: "yes".to_string(),
            }
        );
        assert_eq!(outcome.warnings.len(), 2);
        assert_eq!(outcome.warnings[0].line, 3);
        assert_eq!(outcome.warnings[1].line, 4);
        assert!(outcome.warnings[1].reason.contains("unrecognized"));
    }
}
