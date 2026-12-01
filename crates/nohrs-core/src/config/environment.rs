//! Environment variables declared by the start-up tasks (`autorun.toml`).
//!
//! A `set_env` task sets a variable for the whole run. Both the category menu
//! (`nohrs-quickmain`) and the quick launch (`nohrs-services::launch`) let an
//! entry name one of those variables — `%PYTHON%` in a path, or `python` as the
//! program — so they read the same declarations instead of relying on the task
//! list having run already (it may be paused, or still starting).
//!
//! Declarations are collected in file order and each value is expanded against
//! the ones before it, which is exactly what the sequential `set_var` calls of
//! the runner produce: `PATH = C:\Python;%PATH%` keeps the inherited folders.
//!
//! The file is read at most once per edit: [`startup`] caches the result keyed
//! by the file's size and modification time.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// Variables declared by `set_env` tasks, layered over the process environment.
///
/// Lookups are case-insensitive, like Windows'; entries keep declaration order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentOverlay {
    entries: Vec<(String, String)>,
}

impl EnvironmentOverlay {
    /// Replaces the value of `key`, or appends it.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        match self
            .entries
            .iter_mut()
            .find(|(existing, _)| existing.eq_ignore_ascii_case(&key))
        {
            Some((_, existing)) => *existing = value,
            None => self.entries.push((key, value)),
        }
    }

    /// The value of `name`, matched without regard to case.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every entry, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// Whether anything was declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Expands `%NAME%` against this overlay, then the process environment.
    ///
    /// A name neither answers is left as written (the caller reports it, or the
    /// target program does); `%%` is a literal percent. This is deliberately
    /// narrower than the path expansion of the two consumers: it exists to build
    /// overlay values that refer to earlier ones, not to parse a whole command
    /// line.
    #[must_use]
    pub fn expand(&self, raw: &str) -> String {
        let characters: Vec<char> = raw.chars().collect();
        let mut text = String::with_capacity(raw.len() + 16);
        let mut index = 0;
        while index < characters.len() {
            if characters[index] != '%' {
                text.push(characters[index]);
                index += 1;
                continue;
            }
            if characters.get(index + 1) == Some(&'%') {
                text.push('%');
                index += 2;
                continue;
            }
            let Some(closing) = characters[index + 1..]
                .iter()
                .position(|character| *character == '%')
            else {
                text.push('%');
                index += 1;
                continue;
            };
            let name: String = characters[index + 1..index + 1 + closing].iter().collect();
            if !is_variable_name(&name) {
                text.push('%');
                index += 1;
                continue;
            }
            match self
                .get(&name)
                .map(str::to_string)
                .or_else(|| process_variable(&name))
            {
                Some(value) => text.push_str(&value),
                None => {
                    text.push('%');
                    text.push_str(&name);
                    text.push('%');
                }
            }
            index += 1 + closing + 1;
        }
        text
    }
}

/// Whether `name` may be a variable: letters, digits and underscores.
fn is_variable_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// A `%NAME%` variable of the process, matched without regard to case.
fn process_variable(name: &str) -> Option<String> {
    if let Some(value) = std::env::var_os(name) {
        return Some(value.to_string_lossy().into_owned());
    }
    std::env::vars_os()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

/// The variables `text` declares, expanded in the order the tasks would apply.
///
/// The file's own pause switch and each task's `enabled` are respected: a paused
/// task declares nothing, because it would not have set anything either.
#[must_use]
pub fn declared_from_toml(text: &str) -> EnvironmentOverlay {
    use crate::config::autorun::{self, TaskKind};

    let Ok(parsed) = autorun::parse(text) else {
        return EnvironmentOverlay::default();
    };
    if !parsed.enabled {
        return EnvironmentOverlay::default();
    }
    let mut overlay = EnvironmentOverlay::default();
    for task in parsed.tasks {
        if !task.enabled {
            continue;
        }
        if let TaskKind::SetEnv { key, value } = task.kind {
            let expanded = overlay.expand(&value);
            overlay.insert(key, expanded);
        }
    }
    overlay
}

/// A stamp that changes whenever the file does: its length and modification time.
type Stamp = (PathBuf, u64, Option<SystemTime>);

/// What the cache holds: the stamp the declarations were read at, and the
/// declarations themselves.
type Cached = Option<(Stamp, Arc<EnvironmentOverlay>)>;

static STARTUP: OnceLock<Mutex<Cached>> = OnceLock::new();

/// The start-up list's declarations for this run, read once per file change.
///
/// Safe to call from any thread and from every consumer: an unchanged file costs
/// one `stat`, and a changed one is re-read once.
#[must_use]
pub fn startup() -> Arc<EnvironmentOverlay> {
    let path = crate::config::paths::autorun_file();
    let stamp = stamp_of(&path);
    let cache = STARTUP.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cached, overlay)) = guard.as_ref()
        && *cached == stamp
    {
        return overlay.clone();
    }
    let overlay = Arc::new(read(&path));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((stamp, overlay.clone()));
    }
    overlay
}

/// The stamp of `path`; a missing file is still a stable stamp of its own.
fn stamp_of(path: &Path) -> Stamp {
    match std::fs::metadata(path) {
        Ok(metadata) => (path.to_path_buf(), metadata.len(), metadata.modified().ok()),
        Err(_) => (path.to_path_buf(), 0, None),
    }
}

/// Reads a menu's `set_env` declarations, or nothing when it cannot be read.
#[allow(clippy::disallowed_methods)]
fn read(path: &Path) -> EnvironmentOverlay {
    match std::fs::read_to_string(path) {
        Ok(text) => declared_from_toml(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => EnvironmentOverlay::default(),
        Err(error) => {
            tracing::debug!(
                "could not read {} for its variables: {error}",
                path.display()
            );
            EnvironmentOverlay::default()
        }
    }
}

#[cfg(test)]
// Tests build the declarations from text; a panic is the failure a test wants.
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const DECLARED: &str = r#"
[autorun]
enabled = true

[[task]]
id = "python-path"
kind = "set_env"
key = "PATH"
value = "C:\\Python312;%PATH%"

[[task]]
id = "python"
kind = "set_env"
key = "PYTHON"
value = "C:\\Python312\\python.exe"

[[task]]
id = "off"
enabled = false
kind = "set_env"
key = "SKIPPED"
value = "x"
"#;

    #[test]
    fn the_tasks_declare_their_variables_in_order() {
        let overlay = declared_from_toml(DECLARED);
        let path = overlay.get("PATH").expect("PATH is declared");
        assert!(path.starts_with("C:\\Python312;"), "{path}");
        assert!(
            path.len() > "C:\\Python312;".len(),
            "the inherited PATH is kept after the new folder: {path}"
        );
        assert_eq!(
            overlay.get("python"),
            Some("C:\\Python312\\python.exe"),
            "lookups ignore case"
        );
        assert_eq!(
            overlay.get("SKIPPED"),
            None,
            "a paused task declares nothing"
        );
    }

    #[test]
    fn a_paused_start_up_list_declares_nothing() {
        let overlay = declared_from_toml(
            "[autorun]\nenabled = false\n\n[[task]]\nid = \"x\"\nkind = \"set_env\"\nkey = \"A\"\nvalue = \"b\"\n",
        );
        assert!(overlay.is_empty());
    }

    #[test]
    fn expansion_keeps_what_nobody_can_answer() {
        let overlay = declared_from_toml(DECLARED);
        assert_eq!(
            overlay.expand("%PYTHON%\\x"),
            "C:\\Python312\\python.exe\\x"
        );
        // Not a variable name: a literal percent survives.
        assert_eq!(overlay.expand("100% done"), "100% done");
        // An unknown identifier stays readable as what it is.
        assert_eq!(overlay.expand("%NOPE%"), "%NOPE%");
        assert_eq!(overlay.expand("%%PATH%%"), "%PATH%");
    }
}
