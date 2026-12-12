//! Turning a menu node plus a selection into processes, and starting them.
//!
//! The planning half is pure and testable; the starting half is Windows-only,
//! as §1.3 says this milestone is.

use std::path::PathBuf;

use crate::config::{MenuNode, MultiSelect, RunMode};
use crate::menu;
use crate::placeholders::{self, SelectionContext};
use crate::variables::{self, VariableContext};

/// One process to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The program, with its variables expanded and resolved.
    pub program: PathBuf,
    /// The command line, already expanded and quoted where needed.
    pub arguments: String,
    /// The working directory, when the node names one.
    pub working_dir: Option<PathBuf>,
    /// How much of a window the process gets.
    pub run_mode: RunMode,
}

/// Why a node could not be turned into processes or started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    /// The node has no program configured.
    #[error("该命令没有绑定程序")]
    NoProgram,
    /// The program does not exist, or is a folder.
    #[error("找不到程序: {0}")]
    ProgramMissing(PathBuf),
    /// A feature this build does not implement, named so the menu can say so.
    #[error("{0}")]
    Unsupported(String),
    /// The system refused to start the process.
    #[error("无法启动: {0}")]
    Spawn(String),
}

/// The processes `node` asks for, given what is selected (§4.2).
///
/// `joined` keeps one process and puts every path in its arguments; `foreach`
/// starts one process per selected item; anything else starts one process with
/// the first item's placeholders.
pub fn plan(
    node: &MenuNode,
    selection: &SelectionContext,
    variables: &VariableContext,
) -> Result<Vec<Invocation>, RunError> {
    if node.elevated {
        return Err(RunError::Unsupported(
            "暂不支持以管理员权限运行".to_string(),
        ));
    }
    let program_text = node
        .program
        .as_deref()
        .map(str::trim)
        .filter(|program| !program.is_empty())
        .ok_or(RunError::NoProgram)?;
    let program =
        menu::resolve_program(program_text, variables).map_err(RunError::ProgramMissing)?;

    let working_dir = node
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|directory| !directory.is_empty())
        .map(|directory| menu::absolute(&variables::expand(directory, variables).text, variables));

    let mut invocations = Vec::new();
    // `%P%S` asks for every selected path in one command line. The item's
    // multi-select setting cannot say less than that, so it runs joined.
    let wants_all = node
        .args
        .as_deref()
        .is_some_and(placeholders::uses_all_selection);
    let joined = node.multi_select == MultiSelect::Joined
        || (wants_all && node.multi_select != MultiSelect::Foreach);
    match node.multi_select {
        MultiSelect::Foreach if selection.selected.len() > 1 => {
            for path in &selection.selected {
                let single = selection.only(path);
                invocations.push(Invocation {
                    program: program.clone(),
                    arguments: command_line(node, &single, false, variables).text,
                    working_dir: working_dir.clone(),
                    run_mode: node.run_mode,
                });
            }
        }
        _ if joined => invocations.push(Invocation {
            program,
            arguments: command_line(node, selection, true, variables).text,
            working_dir,
            run_mode: node.run_mode,
        }),
        _ => invocations.push(Invocation {
            program,
            arguments: command_line(node, selection, false, variables).text,
            working_dir,
            run_mode: node.run_mode,
        }),
    }
    Ok(invocations)
}

/// The argument text one selection produces for `node`: the selection
/// placeholders of §4.1 and the `%VAR%` variables of §4.4, resolved in one pass
/// by [`placeholders::expand_command`].
///
/// One function for the menu's availability check, the editor's preview and the
/// runner itself, because building this in three places is exactly how the
/// preview came to show `%LumaFiles%` expanded while the process received the
/// text as written.
#[must_use]
pub fn command_line(
    node: &MenuNode,
    selection: &SelectionContext,
    joined: bool,
    variables: &VariableContext,
) -> placeholders::CommandLine {
    let template = node.args.as_deref().unwrap_or_default();
    placeholders::expand_command(template, selection, joined, variables)
}

/// The creation flags a console program is started with.
///
/// `CREATE_NO_WINDOW` (0x0800_0000) is what `hidden` means: no console at all.
/// Everything else gets a console of its own (`CREATE_NEW_CONSOLE`,
/// 0x0000_0010) rather than attaching to a parent that may not have one — the
/// program is a GUI application, so a console child would otherwise decide for
/// itself where to draw.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

/// Starts one process, without waiting for it.
///
/// The command line is handed over as one string (`raw_arg`): the user wrote it
/// with their own quoting, and re-splitting it here would give a path with a
/// space in it a second layer of quotes the program does not expect.
#[cfg(windows)]
pub fn run(invocation: &Invocation) -> Result<(), RunError> {
    use std::os::windows::process::CommandExt as _;

    let mut command = std::process::Command::new(&invocation.program);
    if !invocation.arguments.trim().is_empty() {
        command.raw_arg(&invocation.arguments);
    }
    if let Some(directory) = &invocation.working_dir {
        command.current_dir(directory);
    }
    let flags = match invocation.run_mode {
        RunMode::Hidden => CREATE_NO_WINDOW,
        RunMode::Normal | RunMode::Minimized => CREATE_NEW_CONSOLE,
    };
    command.creation_flags(flags);
    command
        .spawn()
        // Dropping the handle neither waits for nor stops the process: the
        // command runs on its own after the menu closes.
        .map(|_process| ())
        .map_err(|error| RunError::Spawn(error.to_string()))
}

/// A menu that runs commands is a Windows feature (§1.3); elsewhere the menu can
/// be opened and edited but nothing is started, and the reason is explicit.
#[cfg(not(windows))]
pub fn run(_invocation: &Invocation) -> Result<(), RunError> {
    Err(RunError::Unsupported(
        "QuickMain 只支持在 Windows 上运行命令".to_string(),
    ))
}

/// What a finished run produced, for the menu's feedback and for the editor's
/// test-run pane (§7 ⑨, §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// Whether the timeout ran out and the process was stopped.
    pub timed_out: bool,
    /// The exit code, when the process ended on its own.
    pub code: Option<i32>,
    /// Standard output, as UTF-8 with lossy replacement.
    pub stdout: String,
    /// Standard error, as UTF-8 with lossy replacement.
    pub stderr: String,
}

impl Captured {
    /// Whether the command finished the way a command is expected to.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        !self.timed_out && self.code == Some(0)
    }

    /// A one-line report for a failure, since stderr can be long.
    #[must_use]
    pub fn summary(&self, limit: usize) -> String {
        let mut text = if self.timed_out {
            "命令超时,已强制结束".to_string()
        } else {
            format!(
                "退出码 {}",
                self.code
                    .map_or("未知".to_string(), |code| code.to_string())
            )
        };
        let detail = if self.stderr.trim().is_empty() {
            self.stdout.trim()
        } else {
            self.stderr.trim()
        };
        if !detail.is_empty() {
            text.push('\n');
            text.push_str(&truncate(detail, limit));
        }
        text
    }
}

/// Cuts `text` to at most `limit` characters, marking that it was cut.
#[must_use]
pub fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(limit).collect();
    cut.push('…');
    cut
}

/// The default timeout for one command (§8): 30 seconds.
pub const RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Runs one command to completion, capturing its output (§8).
///
/// The wait loop only polls, so the caller can put this on a background thread;
/// the pipes are drained by two reader threads so a chatty command cannot block
/// on a full pipe. On timeout the process tree is killed, not just the process:
/// a shell that started something else would otherwise leave it behind.
#[cfg(windows)]
pub fn run_capture(
    invocation: &Invocation,
    timeout: std::time::Duration,
) -> Result<Captured, RunError> {
    capture(invocation, Some(timeout))
}

/// Runs one command and waits for it with no deadline, capturing its output.
///
/// What the menu itself uses: a conversion can legitimately run for minutes, so
/// a deadline there would kill work the user asked for. The failure report
/// simply arrives when the command ends.
#[cfg(windows)]
pub fn run_and_wait(invocation: &Invocation) -> Result<Captured, RunError> {
    capture(invocation, None)
}

#[cfg(windows)]
fn capture(
    invocation: &Invocation,
    timeout: Option<std::time::Duration>,
) -> Result<Captured, RunError> {
    use std::io::Read as _;
    use std::os::windows::process::CommandExt as _;

    let mut command = std::process::Command::new(&invocation.program);
    if !invocation.arguments.trim().is_empty() {
        command.raw_arg(&invocation.arguments);
    }
    if let Some(directory) = &invocation.working_dir {
        command.current_dir(directory);
    }
    // Capturing output and giving the process a console of its own are not in
    // conflict: only the standard handles are redirected, so the run mode still
    // decides whether a window appears.
    let flags = match invocation.run_mode {
        RunMode::Hidden => CREATE_NO_WINDOW,
        RunMode::Normal | RunMode::Minimized => CREATE_NEW_CONSOLE,
    };
    command.creation_flags(flags);
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| RunError::Spawn(error.to_string()))?;
    let process_id = child.id();

    let stdout = child.stdout.take().map(|stream| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let mut stream = stream;
            if let Err(error) = stream.read_to_end(&mut buffer) {
                tracing::debug!("reading a command's stdout: {error}");
            }
            buffer
        })
    });
    let stderr = child.stderr.take().map(|stream| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let mut stream = stream;
            if let Err(error) = stream.read_to_end(&mut buffer) {
                tracing::debug!("reading a command's stderr: {error}");
            }
            buffer
        })
    });

    let start = std::time::Instant::now();
    let mut timed_out = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if timeout.is_some_and(|timeout| start.elapsed() >= timeout) {
                    timed_out = true;
                    kill_tree(process_id);
                    if let Err(error) = child.kill() {
                        tracing::debug!("stopping a timed-out command: {error}");
                    }
                    match child.wait() {
                        Ok(status) => break status.code(),
                        Err(error) => {
                            tracing::debug!("waiting for a stopped command: {error}");
                            break None;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => return Err(RunError::Spawn(error.to_string())),
        }
    };
    // The child is gone (or killed), so both pipes reach end-of-file and the
    // readers finish.
    let stdout = stdout
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();

    Ok(Captured {
        timed_out,
        code,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Stops a process and everything it started, since §8 asks for the tree.
#[cfg(windows)]
fn kill_tree(process_id: u32) {
    use std::os::windows::process::CommandExt as _;
    let outcome = std::process::Command::new("taskkill")
        .args(["/PID", &process_id.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Err(error) = outcome {
        tracing::warn!("could not stop process tree {process_id}: {error}");
    }
}

/// A menu that runs commands is a Windows feature (§1.3).
#[cfg(not(windows))]
pub fn run_capture(
    _invocation: &Invocation,
    _timeout: std::time::Duration,
) -> Result<Captured, RunError> {
    Err(RunError::Unsupported(
        "QuickMain 只支持在 Windows 上运行命令".to_string(),
    ))
}

/// A menu that runs commands is a Windows feature (§1.3).
#[cfg(not(windows))]
pub fn run_and_wait(_invocation: &Invocation) -> Result<Captured, RunError> {
    Err(RunError::Unsupported(
        "QuickMain 只支持在 Windows 上运行命令".to_string(),
    ))
}

#[cfg(test)]
// Tests build nodes by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::config::Scope;

    fn existing_program() -> String {
        std::env::current_exe()
            .expect("the test has an executable")
            .to_string_lossy()
            .into_owned()
    }

    fn variables() -> VariableContext {
        VariableContext {
            program_dir: std::env::current_dir().expect("the test has a working directory"),
            config_dir: std::env::current_dir().expect("the test has a working directory"),
            portable_root: None,
            environment: crate::variables::EnvironmentOverlay::default(),
        }
    }

    fn node(args: &str, multi: MultiSelect) -> MenuNode {
        let mut node = MenuNode::command("命令", existing_program(), args);
        node.scope = Scope::Any;
        node.multi_select = multi;
        node
    }

    fn selection(paths: &[&str]) -> SelectionContext {
        SelectionContext {
            folder: Some(PathBuf::from("D:\\work")),
            selected: paths.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn a_foreached_command_gets_one_invocation_per_item() {
        let planned = plan(
            &node("-i %S -o %N.mp4", MultiSelect::Foreach),
            &selection(&["D:\\work\\a.mov", "D:\\work\\b.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned.len(), 2);
        assert_eq!(planned[0].arguments, "-i D:\\work\\a.mov -o a.mp4");
        assert_eq!(planned[1].arguments, "-i D:\\work\\b.mov -o b.mp4");
        assert_eq!(planned[0].program, planned[1].program);
    }

    #[test]
    fn a_joined_command_gets_one_invocation_with_every_path() {
        let planned = plan(
            &node("%S", MultiSelect::Joined),
            &selection(&["D:\\work\\a.mov", "D:\\work\\b.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].arguments, "D:\\work\\a.mov D:\\work\\b.mov");
    }

    #[test]
    fn the_whole_selection_token_joins_a_single_item_command() {
        // `%P%S` is the request for every path, so the item's multi-select
        // setting cannot stop it from being one command line.
        let planned = plan(
            &node("%P%S", MultiSelect::Disabled),
            &selection(&["D:\\work\\a.mov", "D:\\work\\b 2.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned.len(), 1);
        assert_eq!(
            planned[0].arguments,
            "D:\\work\\a.mov \"D:\\work\\b 2.mov\""
        );
    }

    #[test]
    fn a_foreached_command_keeps_the_token_to_one_item_per_process() {
        let planned = plan(
            &node("cp %P%S .", MultiSelect::Foreach),
            &selection(&["D:\\work\\a.mov", "D:\\work\\b 2.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned.len(), 2);
        assert_eq!(planned[0].arguments, "cp D:\\work\\a.mov .");
        assert_eq!(planned[1].arguments, "cp \"D:\\work\\b 2.mov\" .");
    }

    #[test]
    fn a_single_item_foreached_command_is_still_one_invocation() {
        let planned = plan(
            &node("%S", MultiSelect::Foreach),
            &selection(&["D:\\work\\a.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned.len(), 1);
    }

    #[test]
    fn an_empty_arguments_template_becomes_no_arguments() {
        let planned = plan(
            &node("", MultiSelect::Disabled),
            &selection(&[]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned[0].arguments, "");
    }

    #[test]
    fn a_working_directory_is_expanded_like_a_path() {
        let mut node = node("%S", MultiSelect::Disabled);
        node.cwd = Some("{luma}\\tools".to_string());
        let planned = plan(&node, &selection(&["D:\\work\\a.mov"]), &variables())
            .expect("the plan should hold");
        assert_eq!(
            planned[0].working_dir,
            Some(variables().program_dir.join("tools")),
            "{{luma}} resolves to the program folder"
        );
    }

    #[test]
    fn a_variable_in_the_arguments_reaches_the_program_expanded() {
        // Regression: the editor preview expanded `%NAME%` in the arguments but
        // the process was handed the template as written, so a working preview
        // ran a command that could not find its own script.
        let mut variables = variables();
        variables.program_dir = PathBuf::from("C:\\Apps\\Luma");
        let planned = plan(
            &node("-i %LumaFiles%\\spine_pack.py %S", MultiSelect::Disabled),
            &selection(&["D:\\work\\a.mov"]),
            &variables,
        )
        .expect("the plan should hold");
        assert_eq!(
            planned[0].arguments,
            "-i C:\\Apps\\Luma\\spine_pack.py D:\\work\\a.mov"
        );
    }

    #[test]
    fn an_undeclared_variable_in_the_arguments_is_left_as_written() {
        let planned = plan(
            &node("-i %NOHRS_SURELY_UNDEFINED%\\x", MultiSelect::Disabled),
            &selection(&["D:\\work\\a.mov"]),
            &variables(),
        )
        .expect("the plan should hold");
        assert_eq!(planned[0].arguments, "-i %NOHRS_SURELY_UNDEFINED%\\x");
    }

    #[test]
    fn a_missing_program_is_refused_before_spawning() {
        let mut node = node("", MultiSelect::Disabled);
        node.program = Some("D:\\not-there\\nope.exe".to_string());
        assert!(matches!(
            plan(&node, &selection(&[]), &variables()),
            Err(RunError::ProgramMissing(_))
        ));
    }

    #[test]
    fn an_elevated_command_is_refused_with_a_reason() {
        let mut node = node("", MultiSelect::Disabled);
        node.elevated = true;
        assert_eq!(
            plan(&node, &selection(&[]), &variables()),
            Err(RunError::Unsupported(
                "暂不支持以管理员权限运行".to_string()
            ))
        );
    }

    #[test]
    fn truncation_counts_characters_not_bytes() {
        assert_eq!(truncate("abcdef", 3), "abc…");
        assert_eq!(truncate("中文测试", 2), "中文…");
        assert_eq!(truncate("abc", 3), "abc");
    }

    /// §8: the exit code and the streams are what a failure report is made of.
    #[cfg(windows)]
    #[test]
    fn a_command_runs_and_its_output_is_captured() {
        let mut node = node("", MultiSelect::Disabled);
        node.program = Some("%SystemRoot%\\System32\\cmd.exe".to_string());
        node.args = Some("/c echo quickmain".to_string());
        let planned = plan(&node, &selection(&[]), &variables()).expect("the plan should hold");
        let captured = run_capture(&planned[0], std::time::Duration::from_secs(20))
            .expect("the command should start");
        assert!(captured.succeeded(), "{captured:?}");
        assert!(captured.stdout.contains("quickmain"), "{captured:?}");
    }
}
