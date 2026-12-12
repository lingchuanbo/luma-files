//! Whether a node can run against the current selection (§8).
//!
//! The menu opens once and stays open while the user moves through it, so the
//! answer is computed when a level is entered and kept: a greyed-out entry and
//! the reason it is greyed out then cannot disagree, and a slow disk is asked
//! once rather than on every frame.

use std::path::{Path, PathBuf};

use crate::config::{MenuNode, MultiSelect, NodeKind, Scope};
use crate::placeholders::SelectionContext;
use crate::variables::{self, VariableContext};

/// Why a node cannot be used, in the words the menu shows under its name.
pub type Availability = Result<(), String>;

/// What the menu needs to judge one node.
pub struct Lookup<'a> {
    /// What the file manager had selected.
    pub selection: &'a SelectionContext,
    /// What the node's path variables resolve against.
    pub variables: &'a VariableContext,
}

/// Whether `node` can be used right now, and why not when it cannot.
pub fn availability(node: &MenuNode, lookup: &Lookup<'_>) -> Availability {
    if node.kind == NodeKind::Category {
        return Ok(());
    }
    if node.elevated {
        // §13.2 D4 of the quick-launch design: elevation is not part of this
        // milestone, and a menu entry that silently ran without the rights it
        // asked for would be worse than one that says so.
        return Err("暂不支持以管理员权限运行".to_string());
    }

    let program = node.program.as_deref().map(str::trim).unwrap_or_default();
    if program.is_empty() {
        return Err("该命令没有绑定程序".to_string());
    }
    if let Err(missing) = resolve_program(program, lookup.variables) {
        return Err(format!("找不到程序: {}", missing.display()));
    }

    let selection = lookup.selection;
    match node.scope {
        Scope::File => {
            if selection.is_empty() {
                return Err("请先选中文件".to_string());
            }
            if selection.selected.iter().any(|path| path.is_dir()) {
                return Err("该命令仅适用于文件".to_string());
            }
        }
        Scope::Folder => {
            if selection.is_empty() {
                return Err("请先选中文件夹".to_string());
            }
            if selection.selected.iter().any(|path| !path.is_dir()) {
                return Err("该命令仅适用于文件夹".to_string());
            }
        }
        Scope::Any => {}
    }

    if let Some(extensions) = &node.extensions {
        let wanted: Vec<String> = extensions
            .iter()
            .map(|extension| normalise_extension(extension))
            .filter(|extension| !extension.is_empty())
            .collect();
        if !wanted.is_empty() {
            if selection.is_empty() {
                return Err("请先选中文件".to_string());
            }
            let mismatch = selection.selected.iter().any(|path| {
                let extension = path
                    .extension()
                    .map(|extension| normalise_extension(&extension.to_string_lossy()))
                    .unwrap_or_default();
                !wanted.contains(&extension)
            });
            if mismatch {
                return Err(format!("仅适用于 {}", wanted.join("、")));
            }
        }
    }

    // `%P%S` is itself the request for every selected path, so it does not
    // need the item's multi-select setting to say "joined" as well.
    let wants_all = node
        .args
        .as_deref()
        .is_some_and(crate::placeholders::uses_all_selection);
    if node.multi_select == MultiSelect::Disabled && selection.selected.len() > 1 && !wants_all {
        return Err("该命令不支持多选".to_string());
    }

    let joined = node.multi_select == MultiSelect::Joined || wants_all;
    let command = crate::runner::command_line(node, selection, joined, lookup.variables);
    if command.needs_selection() && selection.is_empty() {
        return Err("该命令需要使用当前选中的文件".to_string());
    }
    if !command.text.trim().is_empty() && !command.undefined.is_empty() {
        return Err(format!("未定义的变量: {}", command.undefined.join(", ")));
    }
    Ok(())
}

/// `text` as a path, resolved against the program folder when it is relative.
#[must_use]
pub fn absolute(text: &str, variables: &VariableContext) -> PathBuf {
    let path = Path::new(text);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        variables.program_dir.join(path)
    }
}

/// The program a command names, after variables and a `PATH` lookup (§4.4).
///
/// A **bare name** (`ffmpeg.exe`, `notepad.exe`) is searched on `PATH`, the way
/// the shell means it. Joining it to the program folder instead — which is what
/// [`absolute`] does for a relative *path* — would make every command the user
/// has installed on `PATH` look missing.
///
/// On error the value is the path that was looked for, so the menu can show the
/// user what it could not find.
pub fn resolve_program(raw: &str, variables: &VariableContext) -> Result<PathBuf, PathBuf> {
    let expanded = variables::expand(raw, variables).text;
    let relative = Path::new(&expanded);
    if relative.is_absolute() {
        return if relative.is_file() {
            Ok(relative.to_path_buf())
        } else {
            Err(relative.to_path_buf())
        };
    }
    if expanded.contains(['\\', '/']) {
        let resolved = variables.program_dir.join(relative);
        return if resolved.is_file() {
            Ok(resolved)
        } else {
            Err(resolved)
        };
    }
    // A start-up task may declare the program under its own name
    // (`set_env python = C:\Python\python.exe`), which is what lets a menu
    // entry say `python` on a machine where Python is not on `PATH`. The
    // declaration is more explicit than a name found on `PATH`, so it wins.
    if let Some(value) = variables.environment.get(&expanded) {
        let value = variables::expand(value, variables).text;
        let declared = Path::new(&value);
        let candidate = if declared.is_absolute() {
            declared.to_path_buf()
        } else {
            variables.program_dir.join(declared)
        };
        if candidate.is_file() {
            return Ok(candidate);
        }
        if candidate.is_dir() {
            let pathext = variables.environment.get("PATHEXT").map(str::to_string);
            let suffixes = executable_suffixes(&expanded, pathext.as_deref());
            if let Some(found) = find_in(std::slice::from_ref(&candidate), &expanded, &suffixes) {
                return Ok(found);
            }
        }
    }
    if let Some(found) = find_on_path(&expanded, variables) {
        return Ok(found);
    }
    Err(relative.to_path_buf())
}

/// Searches `PATH` for a bare program name.
///
/// The `PATH` a start-up task set wins over the inherited one, mirroring what
/// `set_env` would have done to the process before the menu ever opened.
fn find_on_path(name: &str, variables: &VariableContext) -> Option<PathBuf> {
    let path = variables
        .environment
        .get("PATH")
        .map(str::to_string)
        .or_else(|| std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned()))?;
    let pathext = variables
        .environment
        .get("PATHEXT")
        .map(str::to_string)
        .or_else(|| std::env::var_os("PATHEXT").map(|path| path.to_string_lossy().into_owned()));
    let directories: Vec<PathBuf> = std::env::split_paths(&path).collect();
    find_in(
        &directories,
        name,
        &executable_suffixes(name, pathext.as_deref()),
    )
}

/// The first `directory/name+suffix` that is a file.
fn find_in(directories: &[PathBuf], name: &str, suffixes: &[String]) -> Option<PathBuf> {
    directories.iter().find_map(|directory| {
        suffixes.iter().find_map(|suffix| {
            let candidate = directory.join(format!("{name}{suffix}"));
            candidate.is_file().then_some(candidate)
        })
    })
}

/// The suffixes to append to a bare name, from `PATHEXT` on Windows.
///
/// A name that already carries an extension is tried as it is: `foo.cmd` is a
/// complete name, and `foo.cmd.EXE` is not a thing.
#[cfg(windows)]
fn executable_suffixes(name: &str, pathext: Option<&str>) -> Vec<String> {
    if Path::new(name).extension().is_some() {
        return vec![String::new()];
    }
    let pathext = pathext
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .to_string();
    let suffixes: Vec<String> = pathext
        .split(';')
        .map(str::trim)
        .filter(|suffix| !suffix.is_empty())
        .map(str::to_string)
        .collect();
    if suffixes.is_empty() {
        vec![".EXE".to_string()]
    } else {
        suffixes
    }
}

/// Elsewhere a program on `PATH` is a file with no special suffix.
#[cfg(not(windows))]
fn executable_suffixes(name: &str, _pathext: Option<&str>) -> Vec<String> {
    let _ = name;
    vec![String::new()]
}

/// An extension in the form the comparison uses: lower case, no dot.
fn normalise_extension(extension: &str) -> String {
    extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
}

#[cfg(test)]
// Tests build nodes and files by hand; a panic is the failure a test wants, and
// the scratch directories are fixtures rather than UI-thread I/O.
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    /// A program that exists on every platform the tests build for.
    fn existing_program() -> String {
        std::env::current_exe()
            .expect("the test has an executable")
            .to_string_lossy()
            .into_owned()
    }
    fn variables() -> VariableContext {
        variables_with(crate::variables::EnvironmentOverlay::default())
    }

    /// The same paths, with `environment` layered on top.
    fn variables_with(environment: crate::variables::EnvironmentOverlay) -> VariableContext {
        VariableContext {
            program_dir: std::env::current_dir().expect("the test has a working directory"),
            config_dir: std::env::current_dir().expect("the test has a working directory"),
            portable_root: None,
            environment,
        }
    }

    fn command(scope: Scope, multi: MultiSelect, args: &str) -> MenuNode {
        let mut node = MenuNode::command("mov 转 mp4", existing_program(), args);
        node.scope = scope;
        node.multi_select = multi;
        node
    }

    fn selection(paths: &[&str]) -> SelectionContext {
        SelectionContext {
            folder: None,
            selected: paths.iter().map(PathBuf::from).collect(),
        }
    }

    /// A file that is not there, which `is_dir` answers `false` for.
    fn file(name: &str) -> String {
        format!("D:\\not-there\\{name}")
    }

    #[test]
    fn a_command_that_fits_the_selection_is_available() {
        let node = command(Scope::File, MultiSelect::Joined, "-i %S");
        let found = selection(&[&file("a.mov")]);
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        assert_eq!(availability(&node, &lookup), Ok(()));
    }

    #[test]
    fn the_whole_selection_token_lets_a_single_item_command_take_several_files() {
        let found = selection(&[&file("a.mov"), &file("b.mov")]);
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        // A command with no multi-select support refuses several files...
        assert!(availability(&command(Scope::File, MultiSelect::Disabled, "%S"), &lookup).is_err());
        // ... unless its arguments ask for the whole selection.
        assert_eq!(
            availability(
                &command(Scope::File, MultiSelect::Disabled, "%P%S"),
                &lookup
            ),
            Ok(())
        );
    }

    #[test]
    fn the_whole_selection_token_lets_a_folder_command_take_several_folders() {
        // The folders a real entry packs: two directories of the selection,
        // with the item set to single-item and `%P%S` in its arguments.
        let temp = std::env::temp_dir();
        let current = std::env::current_dir().expect("the test has a working directory");
        let found = SelectionContext {
            folder: None,
            selected: vec![temp, current],
        };
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        assert_eq!(
            availability(
                &command(Scope::Folder, MultiSelect::Disabled, "%P%S"),
                &lookup
            ),
            Ok(())
        );
    }

    #[test]
    fn an_undefined_variable_in_the_arguments_is_refused() {
        // Same pass the preview and the runner use, so a typo in an argument
        // template is reported before it reaches a process that would only
        // echo it back.
        let node = command(
            Scope::Any,
            MultiSelect::Disabled,
            "-i %NOHRS_SURELY_UNDEFINED%\\x",
        );
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("未定义的变量: NOHRS_SURELY_UNDEFINED".to_string())
        );
    }

    #[test]
    fn a_file_scope_needs_a_file() {
        let node = command(Scope::File, MultiSelect::Joined, "%S");
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("请先选中文件".to_string())
        );

        // The current executable is a file, not a folder.
        let found = selection(&[&existing_program()]);
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        assert_eq!(
            availability(&command(Scope::Folder, MultiSelect::Joined, "%S"), &lookup),
            Err("该命令仅适用于文件夹".to_string())
        );
    }

    #[test]
    fn a_multiple_selection_is_refused_when_the_command_does_not_take_one() {
        let node = command(Scope::Any, MultiSelect::Disabled, "%S");
        let found = selection(&[&file("a.mov"), &file("b.mov")]);
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("该命令不支持多选".to_string())
        );
    }

    #[test]
    fn an_extension_filter_must_accept_every_selected_file() {
        let mut node = command(Scope::File, MultiSelect::Joined, "%S");
        node.extensions = Some(vec![".mov".to_string()]);
        let found = selection(&[&file("a.mov")]);
        let lookup = Lookup {
            selection: &found,
            variables: &variables(),
        };
        assert_eq!(availability(&node, &lookup), Ok(()));

        let mixed = selection(&[&file("a.mov"), &file("b.gif")]);
        let lookup = Lookup {
            selection: &mixed,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("仅适用于 mov".to_string())
        );
    }

    #[test]
    fn a_template_that_needs_a_selection_is_unavailable_without_one() {
        // No scope is stated, but the template asks for `%S`: the entry still
        // cannot run with nothing selected (§8).
        let node = command(Scope::Any, MultiSelect::Disabled, "open %S");
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("该命令需要使用当前选中的文件".to_string())
        );

        // `%D` alone does not need a selection.
        let folder = SelectionContext {
            folder: Some(PathBuf::from("D:\\work")),
            selected: Vec::new(),
        };
        let lookup = Lookup {
            selection: &folder,
            variables: &variables(),
        };
        assert_eq!(
            availability(&command(Scope::Any, MultiSelect::Disabled, "%D"), &lookup),
            Ok(())
        );
    }

    #[test]
    fn a_missing_program_is_reported_before_anything_is_started() {
        let mut node = command(Scope::Any, MultiSelect::Disabled, "");
        node.program = Some("D:\\not-there\\nope.exe".to_string());
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        let reason = availability(&node, &lookup).expect_err("the program is not there");
        assert!(reason.starts_with("找不到程序"), "{reason}");
    }

    #[test]
    fn an_elevated_command_says_so_instead_of_running_without_the_rights() {
        let mut node = command(Scope::Any, MultiSelect::Disabled, "");
        node.elevated = true;
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        assert_eq!(
            availability(&node, &lookup),
            Err("暂不支持以管理员权限运行".to_string())
        );
    }

    #[test]
    fn a_bare_name_resolves_through_a_start_up_variable() {
        // What a `set_env python = …` task in autorun.toml is for: a menu entry
        // can say `python` on a machine where it is not on PATH.
        let directory = scratch("startup-variable");
        let program = directory.join("python.exe");
        std::fs::write(&program, b"").expect("the probe program should be written");

        let mut environment = crate::variables::EnvironmentOverlay::default();
        environment.insert("python", program.to_string_lossy().into_owned());
        let variables = variables_with(environment);
        assert_eq!(resolve_program("python", &variables), Ok(program));
    }

    #[test]
    fn a_start_up_variable_may_name_the_programs_folder() {
        let directory = scratch("startup-variable-folder");
        let program = directory.join("python.exe");
        std::fs::write(&program, b"").expect("the probe program should be written");

        let mut environment = crate::variables::EnvironmentOverlay::default();
        environment.insert("PYTHON", directory.to_string_lossy().into_owned());
        let variables = variables_with(environment);
        let resolved = resolve_program("python", &variables).expect("the folder should answer");
        assert_eq!(resolved.parent(), Some(directory.as_path()));
        assert_eq!(
            resolved
                .file_name()
                .map(|name| name.to_string_lossy().eq_ignore_ascii_case("python.exe")),
            Some(true),
            "{resolved:?}"
        );
    }

    #[test]
    fn a_start_up_path_is_searched_for_bare_names() {
        let directory = scratch("startup-path");
        let program = directory.join("qm-probe.exe");
        std::fs::write(&program, b"").expect("the probe program should be written");

        let mut environment = crate::variables::EnvironmentOverlay::default();
        environment.insert("PATH", directory.to_string_lossy().into_owned());
        let variables = variables_with(environment);
        let resolved = resolve_program("qm-probe", &variables).expect("PATH should find it");
        // The suffix comes back as `PATHEXT` spells it; NTFS does not care.
        assert_eq!(
            resolved
                .file_name()
                .map(|name| name.to_string_lossy().eq_ignore_ascii_case("qm-probe.exe")),
            Some(true),
            "{resolved:?}"
        );
        assert_eq!(resolved.parent(), Some(directory.as_path()));
    }

    #[test]
    fn a_category_is_always_available() {
        let node = MenuNode::category("格式转换");
        let empty = SelectionContext::default();
        let lookup = Lookup {
            selection: &empty,
            variables: &variables(),
        };
        assert_eq!(availability(&node, &lookup), Ok(()));
    }

    /// A directory under the workspace's own `target` folder, which the test
    /// process can always write to.
    fn scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/quickmain-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the scratch directory should be made");
        directory
    }

    #[test]
    fn a_bare_name_is_found_in_the_directories_it_is_given() {
        let directory = scratch("path-search");
        let program = directory.join("qm-probe.exe");
        std::fs::write(&program, b"").expect("the probe program should be written");

        // What `PATH` + `PATHEXT` search does for `qm-probe`.
        assert_eq!(
            find_in(
                std::slice::from_ref(&directory),
                "qm-probe",
                &[".exe".to_string()]
            ),
            Some(program.clone())
        );
        // A name that already names its extension is tried as it is.
        assert_eq!(
            find_in(
                std::slice::from_ref(&directory),
                "qm-probe.exe",
                &[String::new()]
            ),
            Some(program.clone())
        );
        assert!(find_in(&[directory], "qm-absent", &[".exe".to_string()]).is_none());
    }

    #[test]
    fn a_bare_name_is_the_shells_not_the_program_folders() {
        // `notepad.exe` must not be looked for in the installation folder: a
        // command installed on `PATH` would otherwise always look missing.
        let error = resolve_program("qm-no-such-program", &variables())
            .expect_err("nothing by that name is on PATH");
        assert!(
            !error.is_absolute() && error == Path::new("qm-no-such-program"),
            "{} should stay as the bare name that was written",
            error.display()
        );
    }

    #[test]
    fn a_relative_path_with_a_separator_is_the_program_folders() {
        let variables = variables();
        let error =
            resolve_program("tools\\qm-absent.exe", &variables).expect_err("the file is not there");
        assert_eq!(error, variables.program_dir.join("tools\\qm-absent.exe"));
    }
}
