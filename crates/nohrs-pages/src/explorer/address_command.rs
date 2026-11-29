//! The path field doubles as a Run box: `> notepad` starts a program, a URL
//! opens in the browser, and anything else is still treated as a path first.
//!
//! Deliberately conservative: plain text that is neither a path nor a URL is
//! not launched, because a typo in a path would otherwise start whatever the
//! first word happens to name. A command is asked for with `>`, as RustyFiles
//! and several editors do.

use gpui::{AppContext as _, Context, Window};
use nohrs_core::tf;
use std::path::Path;

use super::ExplorerPane;
use super::types::StatusLevel;

/// What the address bar's text asks for besides a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AddressCommand {
    /// Start a program through the Shell (Run-dialog style: a bare name is
    /// looked up on `PATH`), with the rest of the line as its arguments.
    Run { program: String, arguments: String },
    /// Open a link in the default browser.
    Url(String),
}

/// Reads `text` as an address command, or `None` when it is not one. A leading
/// `>` is the explicit "run this" marker; a URL is recognized by its scheme
/// (or by `www.`, which people type without one).
pub(crate) fn parse(text: &str) -> Option<AddressCommand> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('>') {
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        let (program, arguments) = split_command(rest);
        if program.is_empty() {
            return None;
        }
        return Some(AddressCommand::Run { program, arguments });
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("www.")
    {
        let url = if lower.starts_with("www.") {
            format!("https://{text}")
        } else {
            text.to_string()
        };
        return Some(AddressCommand::Url(url));
    }
    None
}

/// Splits a command line into the program and its arguments. A program path
/// with spaces in it arrives quoted, and the quotes belong to neither part.
fn split_command(text: &str) -> (String, String) {
    if let Some(quoted) = text.strip_prefix('"')
        && let Some(end) = quoted.find('"')
    {
        let program = quoted[..end].to_string();
        let arguments = quoted[end + 1..].trim().to_string();
        return (program, arguments);
    }
    match text.split_once(char::is_whitespace) {
        Some((program, arguments)) => (program.to_string(), arguments.trim().to_string()),
        None => (text.to_string(), String::new()),
    }
}

impl ExplorerPane {
    /// Runs what the path field was given when it names a command rather than a
    /// folder. Returns `false` when the text is not a command, so the caller
    /// keeps its "folder not found" answer.
    pub(crate) fn run_address_command(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(command) = parse(text) else {
            return false;
        };
        // The field closes as it would for a folder: the breadcrumb is back.
        if self.path_edit.take().is_some() {
            cx.focus_self(window);
        }
        let cwd = self.cwd.clone();
        let task = cx.background_spawn(async move { start(&command, Path::new(&cwd)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                match result {
                    Ok(()) => {}
                    Err(error) => {
                        tracing::warn!("address command failed: {error}");
                        pane.set_status(
                            StatusLevel::Error,
                            tf!("Não deu para abrir: {error}", error = error),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }
}

/// Hands the command to the Shell. `ShellExecuteExW` resolves a bare program
/// name on `PATH` and picks the default handler for a URL, which is what the
/// Run dialog does.
#[cfg(windows)]
#[allow(unsafe_code)]
fn start(command: &AddressCommand, cwd: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};

    let (file, parameters) = match command {
        AddressCommand::Run { program, arguments } => (
            HSTRING::from(program.as_str()),
            if arguments.is_empty() {
                None
            } else {
                Some(HSTRING::from(arguments.as_str()))
            },
        ),
        AddressCommand::Url(url) => (HSTRING::from(url.as_str()), None),
    };
    let directory = HSTRING::from(cwd.to_string_lossy().as_ref());
    let verb = HSTRING::from("open");
    let mut information = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        // No UI: a name that cannot be started reports through the status bar
        // here rather than a modal from the Shell.
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: parameters
            .as_ref()
            .map_or(PCWSTR::null(), |parameters| PCWSTR(parameters.as_ptr())),
        lpDirectory: PCWSTR(directory.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `information` is fully initialised with its own `cbSize`, and every
    // string it points at is alive for the call.
    unsafe { ShellExecuteExW(&mut information) }.map_err(|error| error.message().to_string())?;
    Ok(())
}

#[cfg(not(windows))]
fn start(_command: &AddressCommand, _cwd: &Path) -> Result<(), String> {
    Err("starting programs from the address bar is only implemented on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_chevron_asks_for_a_run_and_keeps_the_arguments() {
        assert_eq!(
            parse("> notepad C:\\Users\\a\\notes.txt"),
            Some(AddressCommand::Run {
                program: "notepad".into(),
                arguments: "C:\\Users\\a\\notes.txt".into(),
            })
        );
        assert_eq!(
            parse(">cmd /c dir"),
            Some(AddressCommand::Run {
                program: "cmd".into(),
                arguments: "/c dir".into(),
            })
        );
        // Quotes around a program with spaces in its path.
        assert_eq!(
            parse(r#"> "C:\Program Files\App\app.exe" /flag"#),
            Some(AddressCommand::Run {
                program: r"C:\Program Files\App\app.exe".into(),
                arguments: "/flag".into(),
            })
        );
        assert_eq!(parse(">"), None);
        assert_eq!(parse("   >   "), None);
    }

    #[test]
    fn urls_are_recognized_and_a_bare_www_gets_https() {
        assert_eq!(
            parse("https://example.com/a?b=1"),
            Some(AddressCommand::Url("https://example.com/a?b=1".into()))
        );
        assert_eq!(
            parse("WWW.example.com"),
            Some(AddressCommand::Url("https://WWW.example.com".into()))
        );
        assert_eq!(
            parse("mailto:someone@example.com"),
            Some(AddressCommand::Url("mailto:someone@example.com".into()))
        );
    }

    #[test]
    fn ordinary_text_and_paths_are_not_commands() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("C:\\Users"), None);
        assert_eq!(parse(r"\\server\share"), None);
        assert_eq!(parse("readme.txt"), None);
    }
}
