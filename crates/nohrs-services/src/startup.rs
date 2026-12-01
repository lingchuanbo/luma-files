//! Runs the tasks listed in `autorun.toml` once, after the window that opens
//! it is ready (docs/LumaFiles-自动启动任务方案.md).
//!
//! [`run_file`] is the entry point the app binary calls, off the UI thread
//! (`cx.background_spawn`): it reads and parses the file, then runs every
//! enabled task through [`run`]. A task's own failure never stops the rest
//! unless that task's `continue_on_error` says otherwise — the list is
//! hand-written, and one wrong path must not strand the tasks after it.

use std::path::Path;
use std::time::{Duration, Instant};

use nohrs_core::config::autorun::{Parsed, Task, TaskKind, Warning};
use nohrs_core::config::quick_launch::{Item, OnRunning};

use crate::launch::{ExpandContext, KIND_APP, LaunchMode, LaunchRegistry, LaunchRequest};

/// What running one task did.
#[derive(Debug, Clone)]
pub struct TaskReport {
    /// The task's own `id`.
    pub id: String,
    /// Its `name`, when it has one.
    pub name: Option<String>,
    /// `Ok` on success; `Err` carries a message suitable for a log line.
    pub outcome: Result<(), String>,
    /// A non-fatal advisory alongside a success or a failure — e.g. a field
    /// the runner accepts but does not yet honor.
    pub note: Option<String>,
    /// How long the task took.
    pub elapsed: Duration,
}

impl TaskReport {
    /// The task's `name`, or its `id` when it has none — what a log line
    /// should call it.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// What running a whole file did.
#[derive(Debug, Clone, Default)]
pub struct StartupReport {
    /// One entry per task that was actually attempted, in run order. A task
    /// left `enabled = false` in the file has no entry here.
    pub results: Vec<TaskReport>,
}

impl StartupReport {
    /// The reports of the tasks that failed.
    pub fn failures(&self) -> impl Iterator<Item = &TaskReport> {
        self.results.iter().filter(|report| report.outcome.is_err())
    }
}

/// Reads `path`, parses it, and runs its enabled tasks if both the file's own
/// `[autorun] enabled` and the caller's switch (the advanced-settings one)
/// agree it should.
///
/// Logs everything through `tracing` rather than returning it: this runs on a
/// background task nothing is waiting on, so a log line is the only thing
/// that can tell the author their file did what they wrote.
pub fn run_file(path: &Path) {
    // Off the UI thread by construction: the only caller is the background
    // task the app binary spawns before it opens a window
    // (docs/LumaFiles-自动启动任务方案.md §3).
    #[allow(clippy::disallowed_methods)]
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!("no autorun.toml at {}; nothing to run", path.display());
            return;
        }
        Err(error) => {
            tracing::warn!("could not read {}: {error}", path.display());
            return;
        }
    };
    let Parsed {
        enabled,
        tasks,
        warnings,
    } = match nohrs_core::config::autorun::parse(&text) {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::warn!("could not parse {}: {error}", path.display());
            return;
        }
    };
    log_warnings(path, &warnings);
    if !enabled {
        tracing::debug!(
            "autorun is disabled in {}; skipping its tasks",
            path.display()
        );
        return;
    }
    let report = run(&tasks);
    log_report(&report);
}

fn log_warnings(path: &Path, warnings: &[Warning]) {
    for warning in warnings {
        tracing::warn!("{}: {}", path.display(), warning.message());
    }
}

fn log_report(report: &StartupReport) {
    for result in &report.results {
        match &result.outcome {
            Ok(()) => tracing::info!(
                "autorun task {:?} finished in {:?}",
                result.label(),
                result.elapsed
            ),
            Err(error) => tracing::warn!(
                "autorun task {:?} failed after {:?}: {error}",
                result.label(),
                result.elapsed
            ),
        }
        if let Some(note) = &result.note {
            tracing::warn!("autorun task {:?}: {note}", result.label());
        }
    }
}

/// Runs every enabled task in order. Stops early only when a task fails and
/// that task's own `continue_on_error` is `false`.
pub fn run(tasks: &[Task]) -> StartupReport {
    let mut results = Vec::with_capacity(tasks.len());
    for task in tasks {
        if !task.enabled {
            continue;
        }
        let start = Instant::now();
        let (outcome, note) = run_one(&task.kind);
        let stop_here = outcome.is_err() && !task.continue_on_error;
        results.push(TaskReport {
            id: task.id.clone(),
            name: task.name.clone(),
            outcome,
            note,
            elapsed: start.elapsed(),
        });
        if stop_here {
            break;
        }
    }
    StartupReport { results }
}

fn run_one(kind: &TaskKind) -> (Result<(), String>, Option<String>) {
    match kind {
        TaskKind::Delay { ms } => {
            // Already on a dedicated background task of its own (`run_file`'s
            // caller), not the GPUI foreground loop, so a blocking sleep here
            // costs nothing else running.
            std::thread::sleep(Duration::from_millis(*ms));
            (Ok(()), None)
        }
        TaskKind::SetEnv { key, value } => (set_env(key, value), None),
        TaskKind::ConfigSet { path, value } => (config_set(path, value), None),
        TaskKind::Run {
            path,
            args,
            cwd,
            admin,
            hidden,
            wait,
            timeout_ms: _,
        } => run_program(path, args, cwd, *admin, *hidden, *wait),
        TaskKind::LoadPlugin { plugin_id } => (
            Err(format!(
                "\"load_plugin\" is not implemented yet (nohrs-plugin-host does not exist, \
                 docs/ROADMAP.md P4); plugin {plugin_id:?} was not loaded"
            )),
            None,
        ),
        TaskKind::Action { command } => (
            Err(format!(
                "\"action\" is not implemented yet: autorun runs with no window, so a \
                 selection-bound command like {command:?} cannot be dispatched"
            )),
            None,
        ),
    }
}

/// Sets a process environment variable for the rest of this run.
#[allow(unsafe_code)]
fn set_env(key: &str, value: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err("empty environment variable name".to_string());
    }
    // SAFETY: `std::env::set_var` is unsafe because a concurrent reader on
    // another thread could observe a half-written value. This call happens
    // once per task, sequentially with every other autorun task, on its own
    // background task; it does not eliminate every theoretical race with
    // unrelated code on other threads reading the environment at the same
    // moment, but autorun is an opt-in, early-startup feature and the window
    // is the same one `std::env::set_var` always has outside a fully
    // single-threaded program. Accepted here the same way `attach_parent_console`
    // in `nohrs/src/main.rs` accepts a narrow, documented exception to the
    // workspace's `unsafe_code = "deny"`.
    unsafe {
        std::env::set_var(key, value);
    }
    Ok(())
}

/// Writes one value to whichever config file owns `section.key`, the same
/// way the settings page does (`SettingsPage::write`).
fn config_set(path: &str, value: &str) -> Result<(), String> {
    let (section, key) = path
        .split_once('.')
        .ok_or_else(|| format!("invalid \"path\" {path:?}: expected \"section.key\""))?;
    let file = nohrs_core::config::paths::config_file_for(section, key);
    let sparse = file != nohrs_core::config::paths::config_file();
    let result = if sparse {
        nohrs_core::config::set_value_sparse(&file, section, key, value)
    } else {
        nohrs_core::config::set_value(&file, section, key, value)
    };
    result.map_err(|error| error.to_string())
}

/// Starts a program, fire-and-forget, reusing the same path expansion,
/// elevation and process-launch code a quick-launch `app` item uses
/// (`nohrs_services::launch`).
fn run_program(
    path: &str,
    args: &str,
    cwd: &str,
    admin: bool,
    hidden: bool,
    wait: bool,
) -> (Result<(), String>, Option<String>) {
    let mut item = Item::new(0, KIND_APP, path);
    item.path = Some(path.to_string());
    if !args.trim().is_empty() {
        item.args = Some(args.to_string());
    }
    if !cwd.trim().is_empty() {
        item.cwd = Some(cwd.to_string());
    }
    item.admin = admin;
    let request = LaunchRequest {
        mode: LaunchMode::Normal,
        on_running: OnRunning::New,
        expand: ExpandContext::current(),
    };
    let outcome = LaunchRegistry::with_builtins()
        .launch(&item, &request)
        .map(|_| ())
        .map_err(|error| error.to_string());
    // M2 always fires and forgets: waiting for the process to exit, and
    // hiding its window, need more than this milestone's launch path offers.
    // Accepted, not silently dropped (docs/LumaFiles-自动启动任务方案.md §3).
    let note = (hidden || wait).then(|| {
        "\"hidden\" and \"wait\" are accepted but not honored yet for \"run\" tasks".to_string()
    });
    (outcome, note)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn task(id: &str, kind: TaskKind) -> Task {
        Task {
            id: id.to_string(),
            name: None,
            enabled: true,
            continue_on_error: true,
            kind,
        }
    }

    #[test]
    fn a_disabled_task_produces_no_report() {
        let mut only = task("skipped", TaskKind::Delay { ms: 0 });
        only.enabled = false;
        let report = run(&[only]);
        assert!(report.results.is_empty());
    }

    #[test]
    fn a_delay_task_succeeds() {
        let report = run(&[task("wait", TaskKind::Delay { ms: 1 })]);
        assert_eq!(report.results.len(), 1);
        assert!(report.results[0].outcome.is_ok());
    }

    #[test]
    fn a_failing_task_with_continue_on_error_does_not_stop_the_rest() {
        let mut broken = task(
            "broken",
            TaskKind::ConfigSet {
                path: "no-dot-here".to_string(),
                value: "true".to_string(),
            },
        );
        broken.continue_on_error = true;
        let fine = task("fine", TaskKind::Delay { ms: 1 });
        let report = run(&[broken, fine]);
        assert_eq!(report.results.len(), 2);
        assert!(report.results[0].outcome.is_err());
        assert!(report.results[1].outcome.is_ok());
    }

    #[test]
    fn a_failing_task_without_continue_on_error_stops_the_rest() {
        let mut broken = task(
            "broken",
            TaskKind::ConfigSet {
                path: "no-dot-here".to_string(),
                value: "true".to_string(),
            },
        );
        broken.continue_on_error = false;
        let never_run = task("never-run", TaskKind::Delay { ms: 1 });
        let report = run(&[broken, never_run]);
        assert_eq!(report.results.len(), 1);
        assert!(report.results[0].outcome.is_err());
    }

    #[test]
    fn a_run_task_asking_for_hidden_or_wait_notes_the_limitation() {
        let (outcome, note) = run_one(&TaskKind::Run {
            path: String::new(),
            args: String::new(),
            cwd: String::new(),
            admin: false,
            hidden: true,
            wait: false,
            timeout_ms: 0,
        });
        assert!(outcome.is_err(), "an empty path cannot launch");
        assert!(note.is_some());
    }

    #[test]
    fn a_load_plugin_task_reports_unsupported_rather_than_silently_succeeding() {
        let (outcome, note) = run_one(&TaskKind::LoadPlugin {
            plugin_id: "core/git".to_string(),
        });
        assert!(outcome.is_err());
        assert!(note.is_none());
    }

    #[test]
    fn an_action_task_reports_unsupported_rather_than_silently_succeeding() {
        let (outcome, note) = run_one(&TaskKind::Action {
            command: "cm_CopyToClipboard".to_string(),
        });
        assert!(outcome.is_err());
        assert!(note.is_none());
    }
}
