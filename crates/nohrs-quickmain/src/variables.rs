//! The `%NAME%` variables a configured path may hold (§4.4).
//!
//! Two kinds of answer, matched before the environment is asked:
//!
//! * `%LumaFiles%` — the folder the running `LumaFiles.exe` sits in, which is
//!   what lets a menu entry name `%LumaFiles%\tools\ffmpeg.exe` and survive the
//!   installation being moved or copied.
//! * `{luma}` / `{config}` / `{portable}` — the same spellings the quick launch
//!   already uses for the program folder, the configuration folder and the
//!   portable `userdata` folder.
//!
//! Unlike the launcher's expander, an unknown variable is **not** an error: the
//! text is left exactly as it was written and reported, so a menu entry with a
//! typo in it still shows its own path in the error instead of failing to load
//! the whole menu (§4.4, §8).

use std::path::PathBuf;

/// What a stored path's variables resolve against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableContext {
    /// The folder of the running program (`%LumaFiles%`, `{luma}`).
    pub program_dir: PathBuf,
    /// The active configuration folder (`{config}`).
    pub config_dir: PathBuf,
    /// The `userdata` folder of a portable installation, if this is one.
    pub portable_root: Option<PathBuf>,
    /// Variables the start-up tasks declare, layered over the process's own.
    pub environment: EnvironmentOverlay,
}

impl VariableContext {
    /// The context of this process, read from the same paths the rest of the
    /// application uses.
    #[must_use]
    pub fn current() -> Self {
        let program_dir = std::env::current_exe()
            .ok()
            .and_then(|executable| executable.parent().map(PathBuf::from))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let portable_root = nohrs_core::config::paths::portable_mode_enabled()
            .then(nohrs_core::config::paths::portable_config_dir);
        Self {
            program_dir,
            config_dir: nohrs_core::config::paths::active_config_dir(),
            portable_root,
            environment: EnvironmentOverlay::default(),
        }
    }

    /// The same context with `environment` layered over the process's variables.
    #[must_use]
    pub fn with_environment(mut self, environment: EnvironmentOverlay) -> Self {
        self.environment = environment;
        self
    }
}

/// The environment variables the start-up tasks declare (`autorun.toml`).
///
/// A `set_env` task in the start-up list sets a variable for the whole run, so a
/// menu entry may name it (`%PYTHON%`) or even name the program after it
/// (`python`, resolved against `PYTHON`). QuickMain reads the same file itself
/// instead of relying on the task list having run already: the file is the
/// declaration, and using it keeps a menu entry working on a run where the tasks
/// are switched off or still starting.
///
/// Entries keep the order they were declared in (`iter` is the order `set_env`
/// would have applied them); lookups are case-insensitive, like Windows'.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentOverlay {
    entries: Vec<(String, String)>,
}

impl EnvironmentOverlay {
    /// Replaces the value of `key`, or appends it. Matching is case-insensitive,
    /// so a later `PATH` task overrides an earlier `Path` one.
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
}

/// What expanding a string produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expansion {
    /// The text, with every variable that had an answer replaced.
    pub text: String,
    /// The names that had no answer and were left in the text as written.
    pub undefined: Vec<String>,
}

/// Expands the variables of `raw`, leaving the ones it cannot answer alone.
///
/// The scan is a single pass and does not re-examine what it inserted: a value
/// that itself holds `%OTHER%` is not expanded again, so a file cannot make the
/// program resolve a path its author never wrote.
///
/// A `%NAME%` is only treated as a variable when `NAME` looks like one — letters,
/// digits and underscores — and is not a one-letter argument placeholder. That
/// is what lets `%S` and `%P` survive this pass for [`crate::placeholders`] to
/// replace, and what keeps `-i %S -c:v ... %P` from being read as a variable
/// named `S -c:v ... `, whose closing `%` belongs to a different placeholder.
#[must_use]
pub fn expand(raw: &str, context: &VariableContext) -> Expansion {
    let characters: Vec<char> = raw.chars().collect();
    let mut text = String::with_capacity(raw.len() + 32);
    let mut undefined: Vec<String> = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        match characters[index] {
            '%' => {
                // `%%` is the escape for a literal percent (§4.3).
                if characters.get(index + 1) == Some(&'%') {
                    text.push('%');
                    index += 2;
                    continue;
                }
                let Some(closing) = characters[index + 1..].iter().position(|unit| *unit == '%')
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
                match answer(&name, context) {
                    Some(value) => text.push_str(&value),
                    None => {
                        if !undefined
                            .iter()
                            .any(|seen| seen.eq_ignore_ascii_case(&name))
                        {
                            undefined.push(name.clone());
                        }
                        text.push('%');
                        text.push_str(&name);
                        text.push('%');
                    }
                }
                index += 1 + closing + 1;
            }
            '{' => {
                let Some(closing) = characters[index + 1..].iter().position(|unit| *unit == '}')
                else {
                    text.push('{');
                    index += 1;
                    continue;
                };
                let name: String = characters[index + 1..index + 1 + closing].iter().collect();
                let lowered = name.to_ascii_lowercase();
                let value = match lowered.as_str() {
                    "luma" => Some(context.program_dir.to_string_lossy().into_owned()),
                    "config" => Some(context.config_dir.to_string_lossy().into_owned()),
                    "portable" => context
                        .portable_root
                        .as_ref()
                        .map(|root| root.to_string_lossy().into_owned()),
                    _ => None,
                };
                match value {
                    Some(value) => text.push_str(&value),
                    None => {
                        // An unknown brace is not a variable: JSON, braces in a
                        // script, and a future spelling all reach the program as
                        // written. Only `{portable}` is reported, because it is
                        // one this build knows and cannot answer.
                        if lowered == "portable" && !undefined.iter().any(|seen| seen == "portable")
                        {
                            undefined.push("portable".to_string());
                        }
                        text.push('{');
                        text.push_str(&name);
                        text.push('}');
                    }
                }
                index += 1 + closing + 1;
            }
            character => {
                text.push(character);
                index += 1;
            }
        }
    }
    Expansion { text, undefined }
}

/// The value `name` resolves to, if this build has one.
fn answer(name: &str, context: &VariableContext) -> Option<String> {
    if name.eq_ignore_ascii_case("LumaFiles") {
        return Some(context.program_dir.to_string_lossy().into_owned());
    }
    // The start-up tasks' declarations win over the environment they are meant
    // to extend: the author wrote them for this program, and a same-named
    // variable inherited from the parent process would shadow them.
    if let Some(value) = context.environment.get(name) {
        return Some(value.to_string());
    }
    environment_variable(name)
}

/// A `%NAME%` variable, matched without regard to case.
///
/// Windows' own lookup already ignores case; the scan is for the platforms where
/// it does not, so that one configuration file means the same thing everywhere.
fn environment_variable(name: &str) -> Option<String> {
    if let Some(value) = std::env::var_os(name) {
        return Some(value.to_string_lossy().into_owned());
    }
    std::env::vars_os()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

/// Whether `name` may be a variable rather than one of the argument
/// placeholders of §4.1.
fn is_variable_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    if !characters.all(|character| character.is_ascii_alphanumeric() || character == '_') {
        return false;
    }
    // `%P`, `%S` and the rest are argument placeholders, never variables, even
    // if the environment happens to define a one-letter name.
    if name.chars().count() == 1 {
        return !matches!(
            first.to_ascii_uppercase(),
            'P' | 'N' | 'S' | 'E' | 'D' | 'T'
        );
    }
    true
}

#[cfg(test)]
// Tests write variables into the process environment, which Rust 2024 made
// unsafe, and panic on failure as a test should.
#[allow(clippy::unwrap_used, unsafe_code)]
mod tests {
    use super::*;

    fn context() -> VariableContext {
        VariableContext {
            program_dir: PathBuf::from("C:\\Apps\\Luma"),
            config_dir: PathBuf::from("C:\\Users\\me\\.config\\nohrs"),
            portable_root: Some(PathBuf::from("P:\\userdata")),
            environment: EnvironmentOverlay::default(),
        }
    }

    #[test]
    fn a_start_up_task_variable_is_answered() {
        let mut overlay = EnvironmentOverlay::default();
        overlay.insert("python", "C:\\Python312\\python.exe");
        let context = context().with_environment(overlay);
        assert_eq!(
            expand("%PYTHON%", &context).text,
            "C:\\Python312\\python.exe",
            "the variable is matched without regard to case"
        );
        // A name nobody declared and the environment cannot answer stays as
        // written, as before.
        assert_eq!(expand("%PYTHONX%", &context).text, "%PYTHONX%");
    }

    #[test]
    fn the_programs_own_name_still_wins_over_a_declared_variable() {
        let mut overlay = EnvironmentOverlay::default();
        overlay.insert("LumaFiles", "D:\\elsewhere");
        let context = context().with_environment(overlay);
        assert_eq!(expand("%LumaFiles%\\x", &context).text, "C:\\Apps\\Luma\\x");
    }

    #[test]
    fn the_program_and_configuration_folders_are_answered() {
        assert_eq!(
            expand("%LumaFiles%\\tools\\ffmpeg.exe", &context()).text,
            "C:\\Apps\\Luma\\tools\\ffmpeg.exe"
        );
        assert_eq!(expand("%lumafiles%", &context()).text, "C:\\Apps\\Luma");
        assert_eq!(expand("{luma}\\a", &context()).text, "C:\\Apps\\Luma\\a");
        assert_eq!(
            expand("{config}/config.toml", &context()).text,
            "C:\\Users\\me\\.config\\nohrs/config.toml"
        );
        assert_eq!(expand("{portable}\\x", &context()).text, "P:\\userdata\\x");
    }

    #[test]
    fn an_environment_variable_is_read_without_regard_to_case() {
        let name = "NOHRS_QUICKMAIN_TEST_VARIABLE";
        unsafe { std::env::set_var(name, "C:\\temp") };
        let upper = expand("%NOHRS_QUICKMAIN_TEST_VARIABLE%\\x", &context());
        let lower = expand("%nohrs_quickmain_test_variable%\\x", &context());
        unsafe { std::env::remove_var(name) };
        assert_eq!(upper.text, "C:\\temp\\x");
        assert_eq!(lower.text, "C:\\temp\\x");
        assert!(upper.undefined.is_empty());
    }

    #[test]
    fn the_installation_name_wins_over_an_environment_variable() {
        unsafe { std::env::set_var("LumaFiles", "D:\\elsewhere") };
        let expansion = expand("%LumaFiles%\\x", &context());
        unsafe { std::env::remove_var("LumaFiles") };
        assert_eq!(expansion.text, "C:\\Apps\\Luma\\x");
    }

    #[test]
    fn an_undefined_variable_is_left_as_written_and_reported() {
        let expansion = expand("%NOHRS_QUICKMAIN_SURELY_UNDEFINED%\\x", &context());
        assert_eq!(expansion.text, "%NOHRS_QUICKMAIN_SURELY_UNDEFINED%\\x");
        assert_eq!(
            expansion.undefined,
            vec!["NOHRS_QUICKMAIN_SURELY_UNDEFINED".to_string()]
        );
    }

    #[test]
    fn a_percent_escape_is_a_literal_percent() {
        assert_eq!(expand("100%%", &context()).text, "100%");
        assert_eq!(expand("%%APPDATA%%", &context()).text, "%APPDATA%");
    }

    #[test]
    fn the_argument_placeholders_are_left_for_the_next_pass() {
        // The command line of the document's ffmpeg example: the two `%S` and
        // `%P` must survive, and the pair must not be mistaken for a variable
        // named `S -c:v libx264 -c:a aac "`.
        let raw = "-i %S -c:v libx264 -c:a aac \"%P\\%N.mp4\"";
        let expansion = expand(raw, &context());
        assert_eq!(expansion.text, raw);
        assert!(expansion.undefined.is_empty());

        for placeholder in ["%P", "%N", "%S", "%E", "%D", "%T"] {
            assert_eq!(expand(placeholder, &context()).text, placeholder);
        }
    }

    #[test]
    fn a_relative_path_keeps_its_relative_form() {
        // Expansion only replaces variables; resolving against the program
        // folder is the runner's job, so a partial path is not silently made
        // absolute here.
        assert_eq!(expand("tools\\run.cmd", &context()).text, "tools\\run.cmd");
    }

    #[test]
    fn stray_delimiters_are_kept() {
        assert_eq!(expand("a{b", &context()).text, "a{b");
        assert_eq!(expand("50% off", &context()).text, "50% off");
        assert_eq!(expand("{unknown}\\x", &context()).text, "{unknown}\\x");
    }
}
