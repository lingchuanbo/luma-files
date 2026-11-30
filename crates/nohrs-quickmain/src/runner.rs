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
    let program = menu::absolute(&variables::expand(program_text, variables).text, variables);
    if !program.is_file() {
        return Err(RunError::ProgramMissing(program));
    }

    let working_dir = node
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|directory| !directory.is_empty())
        .map(|directory| menu::absolute(&variables::expand(directory, variables).text, variables));

    let template = node.args.as_deref().unwrap_or_default();
    let mut invocations = Vec::new();
    match node.multi_select {
        MultiSelect::Foreach if selection.selected.len() > 1 => {
            for path in &selection.selected {
                let single = selection.only(path);
                invocations.push(Invocation {
                    program: program.clone(),
                    arguments: placeholders::expand(template, &single, false).text,
                    working_dir: working_dir.clone(),
                    run_mode: node.run_mode,
                });
            }
        }
        MultiSelect::Joined => invocations.push(Invocation {
            program,
            arguments: placeholders::expand(template, selection, true).text,
            working_dir,
            run_mode: node.run_mode,
        }),
        _ => invocations.push(Invocation {
            program,
            arguments: placeholders::expand(template, selection, false).text,
            working_dir,
            run_mode: node.run_mode,
        }),
    }
    Ok(invocations)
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
}
