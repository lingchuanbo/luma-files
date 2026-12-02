//! 内链/外链打开方式：双击一个文件时，用哪个程序打开它。
//!
//! docs/内链外链程序打开方式-设计文档.md: an extension with an enabled rule in
//! `explorer.open_with` opens with that rule's program (内链); everything else,
//! and anything opened while the configured modifier is held, goes to the
//! Shell's own association (外链). The model is
//! [`nohrs_core::config::open_with`]; this module decides and starts.
//!
//! The internal half is QuickMain's engine: the same variable expansion, the
//! same `%P`/`%N`/`%S`/`%E` placeholders and the same process start, so a path
//! written in `config.toml` means the same thing in a menu entry and in an
//! association rule (the design document's §10).

use std::path::{Path, PathBuf};

use nohrs_core::config::{self, AssociationRule, OpenWith};

use nohrs_quickmain::menu;
use nohrs_quickmain::placeholders::{self, SelectionContext};
use nohrs_quickmain::variables::{self, VariableContext};

/// What a double click on `path` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Launch<'a> {
    /// The system's own association for the extension.
    External,
    /// The rule's program.
    Internal(&'a AssociationRule),
}

/// The decision of §2.1, as data so it can be tested without opening anything.
///
/// `control`, `shift` and `alt` are the modifier keys held at the moment the
/// double click was recognized, not at the first click (§2.3).
#[must_use]
pub(crate) fn choose<'a>(
    path: &str,
    control: bool,
    shift: bool,
    alt: bool,
    open_with: &'a OpenWith,
) -> Launch<'a> {
    let extension = config::open_with::extension_of(path);
    let Some(rule) = open_with.rule_for(&extension) else {
        // Nothing configured: the modifier has nothing to override, so both
        // gestures do the same thing.
        return Launch::External;
    };
    if open_with
        .force_external_modifier
        .is_held(control, shift, alt)
    {
        return Launch::External;
    }
    Launch::Internal(rule)
}

/// Opens `file` with the system's association, as a double click in Explorer
/// would. A file no program claims gets Windows' own "How do you want to open
/// this file?" dialog, which is what Explorer shows too (§5).
pub(crate) fn open_external(file: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        let _ = file;
        Ok(())
    }
    #[cfg(not(test))]
    {
        shell_open(file)
    }
}

/// Starts `rule`'s program on `file`, with the rule's arguments and variables.
pub(crate) fn start_internal(rule: &AssociationRule, file: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        STARTED_INTERNAL.with(|started| {
            started
                .borrow_mut()
                .push((rule.id.clone(), file.to_owned()));
        });
        // The one thing the tests cannot produce by themselves: a rule whose
        // program really fails to start (§7's dialog and status report).
        if FAIL_NEXT_START.with(|fail| fail.replace(false)) {
            return Err("o programa da regra não abriu".to_string());
        }
        Ok(())
    }
    #[cfg(not(test))]
    {
        start_process(rule, file)
    }
}

/// Makes the next internal start fail, for the tests of the failure path.
#[cfg(test)]
pub(crate) fn fail_next_start() {
    FAIL_NEXT_START.with(|fail| fail.set(true));
}

#[cfg(test)]
thread_local! {
    /// Set by [`fail_next_start`] to make the next [`start_internal`] fail.
    static FAIL_NEXT_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The program `raw` resolves to, for the settings page's save check (§9.8).
///
/// `Err` carries the expanded path that does not exist, which is what the
/// message names: a variable that stayed unexpanded is a typo the user can see.
pub(crate) fn program_path(raw: &str) -> Result<PathBuf, PathBuf> {
    menu::resolve_program(raw, &variable_context())
}

/// The command line `rule` would start for `file`, for the settings page's
/// preview (§9.6). Nothing is started: the program is resolved with the same
/// parser the runner uses, so the preview cannot disagree with the launch.
#[must_use]
pub(crate) fn preview(rule: &AssociationRule, file: &str) -> String {
    let variables = variable_context();
    let program = menu::resolve_program(&rule.program, &variables)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|expanded| expanded.to_string_lossy().into_owned());
    let arguments = command_line(rule, file, &variables);
    match working_directory(rule, &variables) {
        Some(directory) => format!("{program} {arguments}\ncwd: {}", directory.display()),
        None => format!("{program} {arguments}"),
    }
}

/// The VariableContext every rule resolves against: the program folder, the
/// configuration folder and the start-up tasks' declarations, exactly as
/// QuickMain resolves them.
///
/// The paths are resolved once per run (probing portable mode reads
/// `config.toml` twice and cannot change without a restart, the same reasoning
/// as QuickMain's own cache); the start-up tasks' declarations are layered on
/// every time, since that file can be re-read while the program runs.
fn variable_context() -> VariableContext {
    static PATHS: std::sync::OnceLock<VariableContext> = std::sync::OnceLock::new();
    PATHS
        .get_or_init(VariableContext::current)
        .clone()
        .with_environment(nohrs_core::config::environment::startup().as_ref().clone())
}

/// The command line `rule` produces for `file`: its arguments template with the
/// single-item placeholders (§6), or `%S` when it names no arguments.
fn command_line(rule: &AssociationRule, file: &str, variables: &VariableContext) -> String {
    let path = Path::new(file);
    let selection = SelectionContext {
        folder: path.parent().map(Path::to_path_buf),
        selected: vec![path.to_path_buf()],
    };
    let template = rule
        .args
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty())
        .unwrap_or("%S");
    // A double click is always one file, so the `joined` form of §4.2 cannot
    // apply here (§6).
    placeholders::expand_command(template, &selection, false, variables).text
}

/// The working directory a rule names, or `None` for the program's own folder.
fn working_directory(rule: &AssociationRule, variables: &VariableContext) -> Option<PathBuf> {
    rule.cwd
        .as_deref()
        .map(str::trim)
        .filter(|directory| !directory.is_empty())
        .map(|directory| menu::absolute(&variables::expand(directory, variables).text, variables))
}

#[cfg(not(test))]
fn start_process(rule: &AssociationRule, file: &str) -> Result<(), String> {
    let variables = variable_context();
    let program = menu::resolve_program(&rule.program, &variables)
        .map_err(|expanded| format!("找不到程序: {}", expanded.display()))?;
    let invocation = nohrs_quickmain::runner::Invocation {
        program,
        arguments: command_line(rule, file, &variables),
        working_dir: working_directory(rule, &variables),
        run_mode: match rule.run_mode {
            config::OpenWithRunMode::Normal => nohrs_quickmain::config::RunMode::Normal,
            config::OpenWithRunMode::Hidden => nohrs_quickmain::config::RunMode::Hidden,
            config::OpenWithRunMode::Minimized => nohrs_quickmain::config::RunMode::Minimized,
        },
    };
    if rule.elevated {
        run_elevated(&invocation)
    } else {
        nohrs_quickmain::runner::run(&invocation).map_err(|error| error.to_string())
    }
}

/// Starts the invocation through the Shell with the `runas` verb, which is what
/// asks Windows for elevation (QuickMain refuses elevated commands outright;
/// this feature's rules carry the flag, so it has to mean something here).
#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
fn run_elevated(invocation: &nohrs_quickmain::runner::Invocation) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};

    let verb = HSTRING::from("runas");
    let program = HSTRING::from(invocation.program.to_string_lossy().as_ref());
    let parameters = (!invocation.arguments.trim().is_empty())
        .then(|| HSTRING::from(invocation.arguments.as_str()));
    let directory = invocation
        .working_dir
        .as_deref()
        .map(|directory| HSTRING::from(directory.to_string_lossy().as_ref()));
    let mut information = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        // No UI: a program that cannot be started is reported in the status
        // bar, and the elevation prompt is the Shell's own.
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: parameters
            .as_ref()
            .map_or(PCWSTR::null(), |parameters| PCWSTR(parameters.as_ptr())),
        lpDirectory: directory
            .as_ref()
            .map_or(PCWSTR::null(), |directory| PCWSTR(directory.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string the structure points at outlives the call, and
    // `cbSize` matches the structure it describes.
    match unsafe { ShellExecuteExW(&raw mut information) } {
        Ok(()) => {
            if !information.hProcess.is_invalid() {
                // SAFETY: a live handle this call owns, closed exactly once.
                unsafe { CloseHandle(information.hProcess) }.ok();
            }
            Ok(())
        }
        // The user answering "no" to the elevation prompt is a decision, not a
        // failure.
        Err(error) if win32_code(&error) == windows::Win32::Foundation::ERROR_CANCELLED.0 => Ok(()),
        Err(error) => Err(error.message().to_string()),
    }
}

#[cfg(all(not(windows), not(test)))]
fn run_elevated(_invocation: &nohrs_quickmain::runner::Invocation) -> Result<(), String> {
    Err("以管理员权限启动只支持 Windows".to_string())
}

/// Hands `file` to the Shell's default handler for its extension.
#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
fn shell_open(file: &str) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};

    let target = HSTRING::from(file);
    let verb = HSTRING::from("open");
    let mut information = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(target.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string the structure points at outlives the call, and
    // `cbSize` matches the structure it describes.
    match unsafe { ShellExecuteExW(&raw mut information) } {
        Ok(()) => {
            if !information.hProcess.is_invalid() {
                // SAFETY: a live handle this call owns, closed exactly once.
                unsafe { CloseHandle(information.hProcess) }.ok();
            }
            Ok(())
        }
        // No program is associated with the extension: show the dialog Explorer
        // shows instead of an error, so the file is still reachable (§5).
        // `ERROR_NO_ASSOCIATION` is what `ShellExecuteExW` reports; 31 is the
        // older `SE_ERR_NOASSOC` some Shell paths still return.
        Err(error) => {
            let code = win32_code(&error);
            if code == windows::Win32::Foundation::ERROR_NO_ASSOCIATION.0 || code == 31 {
                open_with_dialog(file)
            } else {
                Err(error.message().to_string())
            }
        }
    }
}

#[cfg(all(not(windows), not(test)))]
fn shell_open(_file: &str) -> Result<(), String> {
    Err("用系统默认程序打开只在 Windows 上实现".to_string())
}

/// Windows' "How do you want to open this file?" dialog, in a process of its
/// own: `rundll32` shows the same dialog Explorer does without this process
/// hosting its modal loop.
#[cfg(all(windows, not(test)))]
fn open_with_dialog(file: &str) -> Result<(), String> {
    std::process::Command::new("rundll32.exe")
        .arg("shell32.dll,OpenAs_RunDLL")
        .arg(file)
        .spawn()
        .map(drop)
        .map_err(|error| error.to_string())
}

#[cfg(all(not(windows), not(test)))]
fn open_with_dialog(_file: &str) -> Result<(), String> {
    Err("选择打开方式对话框是 Windows 的功能".to_string())
}

/// The Win32 code inside a `windows` error: the crate wraps Win32 failures in
/// an `HRESULT` (`0x8007xxxx`), which read as a plain integer is never 1155.
#[cfg(all(windows, not(test)))]
fn win32_code(error: &windows::core::Error) -> u32 {
    let hresult = error.code().0 as u32;
    if hresult & 0xFFFF_0000 == 0x8007_0000 {
        hresult & 0xFFFF
    } else {
        hresult
    }
}

#[cfg(test)]
thread_local! {
    /// `(rule id, file)` pairs `start_internal` was asked to launch.
    pub(crate) static STARTED_INTERNAL: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
// Tests build rules by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn rule(id: &str, extensions: &[&str], program: &str) -> AssociationRule {
        AssociationRule {
            id: id.to_string(),
            extensions: extensions
                .iter()
                .map(|extension| (*extension).to_string())
                .collect(),
            program: program.to_string(),
            ..AssociationRule::default()
        }
    }

    fn open_with(rules: Vec<AssociationRule>) -> OpenWith {
        OpenWith {
            rule: rules,
            ..OpenWith::default()
        }
    }

    #[test]
    fn a_configured_extension_opens_with_its_rule() {
        let config = open_with(vec![rule("txt", &["txt"], "editor.exe")]);
        let launch = choose("D:\\notes\\a.txt", false, false, false, &config);
        assert!(matches!(launch, Launch::Internal(rule) if rule.id == "txt"));
    }

    #[test]
    fn an_unconfigured_extension_opens_with_the_system() {
        let config = open_with(vec![rule("txt", &["txt"], "editor.exe")]);
        assert_eq!(
            choose("D:\\video\\clip.mp4", false, false, false, &config),
            Launch::External
        );
    }

    #[test]
    fn the_modifier_forces_the_system_default() {
        let config = open_with(vec![rule("txt", &["txt"], "editor.exe")]);
        assert_eq!(
            choose("D:\\a.txt", true, false, false, &config),
            Launch::External,
            "Ctrl is the default force-external key"
        );
        // The other keys do nothing while Ctrl is the configured one.
        assert!(matches!(
            choose("D:\\a.txt", false, true, true, &config),
            Launch::Internal(_)
        ));
    }

    #[test]
    fn the_modifier_has_no_effect_without_a_rule() {
        let config = OpenWith::default();
        for (control, shift, alt) in [
            (true, false, false),
            (false, true, true),
            (false, false, false),
        ] {
            assert_eq!(
                choose("D:\\a.txt", control, shift, alt, &config),
                Launch::External,
                "there is no internal handler to override"
            );
        }
    }

    #[test]
    fn a_configured_shift_changes_which_key_forces_the_system() {
        let config = OpenWith {
            force_external_modifier: config::ForceExternalModifier::Shift,
            rule: vec![rule("txt", &["txt"], "editor.exe")],
        };
        assert_eq!(
            choose("D:\\a.txt", false, true, false, &config),
            Launch::External
        );
        assert!(matches!(
            choose("D:\\a.txt", true, false, false, &config),
            Launch::Internal(_)
        ));
    }

    #[test]
    fn a_disabled_rule_leaves_the_extension_to_the_system() {
        let config = open_with(vec![AssociationRule {
            enabled: false,
            ..rule("txt", &["txt"], "editor.exe")
        }]);
        assert_eq!(
            choose("D:\\a.txt", false, false, false, &config),
            Launch::External
        );
    }

    #[test]
    fn the_arguments_template_defaults_to_the_file_path() {
        let variables = variable_context();
        let plain = rule("txt", &["txt"], "editor.exe");
        assert!(
            command_line(&plain, "D:\\notes\\a.txt", &variables).contains("a.txt"),
            "an empty template is %S"
        );
        let mut templated = plain.clone();
        templated.args = Some("-n %N -f %S".to_string());
        let line = command_line(&templated, "D:\\notes\\a.txt", &variables);
        assert!(line.starts_with("-n a -f "), "{line}");
        assert!(line.contains("a.txt"), "{line}");
    }

    #[test]
    fn a_working_directory_accepts_the_installed_programs_variable() {
        let variables = VariableContext {
            program_dir: PathBuf::from("C:\\Apps\\Luma"),
            config_dir: PathBuf::from("C:\\cfg"),
            portable_root: None,
            environment: variables::EnvironmentOverlay::default(),
        };
        let mut ruled = rule("txt", &["txt"], "editor.exe");
        ruled.cwd = Some("%LumaFiles%\\tools".to_string());
        assert_eq!(
            working_directory(&ruled, &variables),
            Some(PathBuf::from("C:\\Apps\\Luma\\tools"))
        );
        assert_eq!(
            working_directory(&rule("x", &["txt"], "e.exe"), &variables),
            None
        );
    }

    #[test]
    fn starting_a_rule_records_the_launch_instead_of_spawning() {
        STARTED_INTERNAL.with(|started| started.borrow_mut().clear());
        let ruled = rule("txt", &["txt"], "editor.exe");
        start_internal(&ruled, "D:\\notes\\a.txt").expect("the test launch never fails");
        STARTED_INTERNAL.with(|started| {
            assert_eq!(
                started.borrow().as_slice(),
                &[("txt".to_string(), "D:\\notes\\a.txt".to_string())]
            );
        });
    }
}
