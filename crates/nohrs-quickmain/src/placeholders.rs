//! The command-line placeholders of §4.1 and how a selection fills them.
//!
//! A template is the user's own text with `%P`, `%N`, `%S`, `%E`, `%D`, `%T`,
//! the whole-selection `%P%S` and `%%` in it. The expansion is quote-aware in
//! one direction: a placeholder that already sits inside double quotes is
//! substituted bare, because the author wrote the quotes themselves. Everything
//! outside quotes is quoted when the value needs it, which is what turns
//!
//! ```text
//! -i %S -c:a aac "%P\%N.mp4"
//! ```
//!
//! into a command line whose paths survive spaces and Chinese characters.

use std::path::{Path, PathBuf};

use crate::variables::{self, VariableContext};

/// What the file manager had selected when the menu was summoned (§2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectionContext {
    /// The folder the file manager is showing, for `%D`.
    pub folder: Option<PathBuf>,
    /// The selected files and folders, in the order the file manager lists them.
    pub selected: Vec<PathBuf>,
}

impl SelectionContext {
    /// The selection the single-item placeholders read.
    #[must_use]
    pub fn first(&self) -> Option<&Path> {
        self.selected.first().map(PathBuf::as_path)
    }

    /// Whether anything is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// The same context narrowed to one item, for `foreach` mode (§4.2).
    #[must_use]
    pub fn only(&self, path: &Path) -> Self {
        Self {
            folder: path
                .parent()
                .map(Path::to_path_buf)
                .or_else(|| self.folder.clone()),
            selected: vec![path.to_path_buf()],
        }
    }
}

/// A template, expanded against a selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpandedTemplate {
    /// The command line, ready for the program.
    pub text: String,
    /// The placeholders the template used, in upper case, deduplicated.
    pub used: Vec<char>,
}

impl ExpandedTemplate {
    /// Whether the template asks for something a selection has to provide.
    ///
    /// `%D` and `%T` do not: they answer from the folder being shown and from
    /// the system's temporary folder, so a menu entry built on them works with
    /// nothing selected (§8).
    #[must_use]
    pub fn needs_selection(&self) -> bool {
        self.used
            .iter()
            .any(|placeholder| matches!(placeholder, 'P' | 'N' | 'S' | 'E'))
    }
}

/// Everything a command-line template produces, once both of its syntaxes have
/// been resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// The command line, ready for the program.
    pub text: String,
    /// The placeholders the template used, in upper case, deduplicated.
    pub used: Vec<char>,
    /// Variables nobody could answer. They are left in `text` as written, and
    /// reported so the menu can refuse the entry instead of running a command
    /// that would only echo the typo back (§4.4).
    pub undefined: Vec<String>,
}

impl CommandLine {
    /// Whether the template asks for something a selection has to provide.
    #[must_use]
    pub fn needs_selection(&self) -> bool {
        self.used
            .iter()
            .any(|placeholder| matches!(placeholder, 'P' | 'N' | 'S' | 'E'))
    }
}

/// Expands `template` against `selection`.
///
/// `joined` decides what `%S` means for a multiple selection (§4.2): with
/// `joined` it expands to every selected path, space separated; otherwise it is
/// the first item. The other placeholders always read the first item, as the
/// table in §4.1 says.
#[must_use]
pub fn expand(template: &str, selection: &SelectionContext, joined: bool) -> ExpandedTemplate {
    let expanded = expand_core(template, selection, joined, None);
    ExpandedTemplate {
        text: expanded.text,
        used: expanded.used,
    }
}

/// Expands everything an argument template holds — selection placeholders
/// (§4.1), `%VAR%` variables and `{var}` braces (§4.4) — in one pass.
///
/// One pass, because the syntaxes overlap: `%PYTHON%` is a variable but `%P` is
/// a placeholder, and running either grammar to completion before the other
/// makes one of them read the other's text (`%PYTHON%` as `%P` + `YTHON%`, or
/// `%P` needing a closing `%`). The rule is the one §4.1 and §4.4 describe
/// together: a `%NAME%` of two letters or more is a variable, and a single `%X`
/// of `P/N/S/E/D/T` is a placeholder.
#[must_use]
pub fn expand_command(
    template: &str,
    selection: &SelectionContext,
    joined: bool,
    variables: &VariableContext,
) -> CommandLine {
    expand_core(template, selection, joined, Some(variables))
}

/// The one scanner behind [`expand`] and [`expand_command`].
///
/// `variables` is `None` for the placeholder-only reading the table of §4.1
/// alone needs; a `%NAME%` is then left as written rather than reported.
fn expand_core(
    template: &str,
    selection: &SelectionContext,
    joined: bool,
    variables: Option<&VariableContext>,
) -> CommandLine {
    let characters: Vec<char> = template.chars().collect();
    let mut text = String::with_capacity(template.len() + 64);
    let mut used: Vec<char> = Vec::new();
    let mut undefined: Vec<String> = Vec::new();
    let mut quoted = false;
    let mut index = 0;

    while index < characters.len() {
        let character = characters[index];
        if character == '"' {
            quoted = !quoted;
            text.push(character);
            index += 1;
            continue;
        }
        if character == '{' {
            if let Some(closing) = characters[index + 1..].iter().position(|unit| *unit == '}') {
                let name: String = characters[index + 1..index + 1 + closing].iter().collect();
                let value = variables.and_then(|context| variables::lookup_brace(&name, context));
                if let Some(value) = value {
                    text.push_str(&quoted_if_needed(&value, quoted));
                    index += 1 + closing + 1;
                    continue;
                }
                // `{portable}` is the one brace this build knows and cannot
                // answer outside a portable installation; an unknown brace is
                // not a variable at all (§4.4).
                if variables.is_some()
                    && name.eq_ignore_ascii_case("portable")
                    && !undefined.iter().any(|seen| seen == "portable")
                {
                    undefined.push("portable".to_string());
                }
            }
            text.push('{');
            index += 1;
            continue;
        }
        if character != '%' {
            text.push(character);
            index += 1;
            continue;
        }
        // `%%` is the escape for a literal percent, handled before anything else
        // so that `100%%` never looks like a placeholder (§4.3).
        if characters.get(index + 1) == Some(&'%') {
            text.push('%');
            index += 2;
            continue;
        }
        // `%P%S`: the whole selection at once, the way Total Commander spells
        // it. Handled before `%P` and `%S` separately, because read one at a
        // time they would be "the folder, then the first file". Inside the
        // user's own quotes the paths are joined bare, as with `%S`.
        if is_whole_selection_token(&characters, index) {
            if !used.contains(&'S') {
                used.push('S');
            }
            match all_selected_paths(selection, quoted) {
                Some(paths) => {
                    text.push_str(&paths);
                    index += 4;
                }
                None => {
                    text.push('%');
                    index += 1;
                }
            }
            continue;
        }
        // `%NAME%`: a variable, when the name is one this build accepts.
        let closing = characters[index + 1..].iter().position(|unit| *unit == '%');
        if let Some(closing) = closing {
            let name: String = characters[index + 1..index + 1 + closing].iter().collect();
            if name.chars().count() > 1 && variables::is_variable_name(&name) {
                match variables.and_then(|context| variables::lookup(&name, context)) {
                    Some(value) => text.push_str(&quoted_if_needed(&value, quoted)),
                    None => {
                        if variables.is_some()
                            && !undefined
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
                continue;
            }
        }
        // `%X`: a placeholder.
        let code = characters
            .get(index + 1)
            .map(|character| character.to_ascii_uppercase());
        if let Some(code) = code
            && matches!(code, 'P' | 'N' | 'S' | 'E' | 'D' | 'T')
        {
            // Recorded even when the selection cannot answer it: the menu has to
            // know that a disabled entry was waiting for a selection (§8).
            if !used.contains(&code) {
                used.push(code);
            }
            match value_of(code, selection, joined, quoted) {
                Some(value) => {
                    text.push_str(&value);
                    index += 2;
                }
                None => {
                    text.push('%');
                    index += 1;
                }
            }
            continue;
        }
        text.push('%');
        index += 1;
    }

    CommandLine {
        text,
        used,
        undefined,
    }
}

/// The substitution for `code`, or `None` when `code` is not a placeholder this
/// build defines.
fn value_of(
    code: char,
    selection: &SelectionContext,
    joined: bool,
    quoted: bool,
) -> Option<String> {
    let first = selection.first();
    match code {
        'P' => {
            // With nothing selected there is no file whose folder this could be,
            // so the folder being shown answers instead of its own parent.
            let path = match first {
                Some(path) => directory_of(path),
                None => selection.folder.as_ref()?.to_string_lossy().into_owned(),
            };
            Some(quoted_if_needed(&path, quoted))
        }
        'N' => Some(first?.file_stem()?.to_string_lossy().into_owned()),
        'S' => {
            if joined {
                all_selected_paths(selection, quoted)
            } else {
                Some(quoted_if_needed(&first?.to_string_lossy(), quoted))
            }
        }
        'E' => Some(
            first?
                .extension()
                .map(|extension| extension.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        'D' => Some(quoted_if_needed(
            &selection.folder.as_ref()?.to_string_lossy(),
            quoted,
        )),
        'T' => Some(quoted_if_needed(
            &std::env::temp_dir().to_string_lossy(),
            quoted,
        )),
        _ => None,
    }
}

/// Every selected path, space separated, each quoted when the command line
/// needs it. `None` for an empty selection, so the token stays as written for
/// the user to see.
fn all_selected_paths(selection: &SelectionContext, quoted: bool) -> Option<String> {
    if selection.selected.is_empty() {
        return None;
    }
    let paths: Vec<String> = selection
        .selected
        .iter()
        .map(|path| quoted_if_needed(&path.to_string_lossy(), quoted))
        .collect();
    Some(paths.join(" "))
}

/// Whether the `%P%S` token starts at `index` of `characters`.
fn is_whole_selection_token(characters: &[char], index: usize) -> bool {
    let (Some(&first), Some(&percent), Some(&second)) = (
        characters.get(index + 1),
        characters.get(index + 2),
        characters.get(index + 3),
    ) else {
        return false;
    };
    first.eq_ignore_ascii_case(&'P') && percent == '%' && second.eq_ignore_ascii_case(&'S')
}

/// Whether `template` asks for the whole selection with the `%P%S` token.
///
/// A menu entry that uses it runs once with every selected path, whatever its
/// multi-select setting says: the token is the request for them all.
#[must_use]
pub fn uses_all_selection(template: &str) -> bool {
    let characters: Vec<char> = template.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '%' {
            // `%%` is a literal percent, never the start of the token.
            if characters.get(index + 1) == Some(&'%') {
                index += 2;
                continue;
            }
            if is_whole_selection_token(&characters, index) {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// The folder part of `path`, without a trailing separator.
///
/// A drive root keeps its backslash: `C:` names "the current folder on C:", not
/// the root, so stripping it would change what the program is handed.
fn directory_of(path: &Path) -> String {
    let Some(parent) = path.parent() else {
        return path.to_string_lossy().into_owned();
    };
    let text = parent.to_string_lossy().into_owned();
    let trimmed = text.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        text
    } else {
        trimmed.to_string()
    }
}

/// `value` quoted when the command line needs it and it is not already quoted.
///
/// Windows splits arguments on spaces and reads a handful of punctuation as
/// syntax, so a path holding any of them (or a non-ASCII character, which some
/// tools mis-handle unquoted) is wrapped in double quotes (§4.3). The same rule
/// covers a placeholder and a variable, so `%S` and `%LumaFiles%\x.py` reach the
/// program quoted alike.
fn quoted_if_needed(value: &str, quoted: bool) -> String {
    if quoted || !needs_quotes(value) {
        return value.to_string();
    }
    format!("\"{value}\"")
}

/// Whether `value` has to be quoted to survive the command line.
fn needs_quotes(value: &str) -> bool {
    value.chars().any(|character| {
        !character.is_ascii()
            || matches!(
                character,
                ' ' | '\t'
                    | '"'
                    | '&'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '^'
                    | '='
                    | ';'
                    | '!'
                    | '\''
                    | '+'
                    | ','
                    | '`'
                    | '~'
            )
    })
}

#[cfg(test)]
// Tests build paths and contexts by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn context() -> SelectionContext {
        SelectionContext {
            folder: Some(PathBuf::from("D:\\视频")),
            selected: vec![PathBuf::from("D:\\视频\\clip.mov")],
        }
    }

    /// A context whose `%PYTHON%` points at a path that needs quoting.
    fn variables() -> VariableContext {
        let mut environment = crate::variables::EnvironmentOverlay::default();
        environment.insert("PYTHON", "C:\\Program Files\\Python\\python.exe");
        VariableContext {
            program_dir: PathBuf::from("C:\\Apps\\Luma"),
            config_dir: PathBuf::from("C:\\cfg"),
            portable_root: None,
            environment,
        }
    }

    #[test]
    fn a_variable_whose_name_starts_with_a_placeholder_letter_stays_a_variable() {
        // `%PYTHON%` used to be read as the `%P` placeholder followed by the
        // letters `YTHON%` when the two syntaxes were expanded in two passes.
        let expanded = expand_command("-i %PYTHON% %S", &context(), false, &variables());
        assert_eq!(
            expanded.text,
            "-i \"C:\\Program Files\\Python\\python.exe\" \"D:\\视频\\clip.mov\""
        );
        assert!(expanded.undefined.is_empty());
        assert_eq!(expanded.used, vec!['S']);
    }

    #[test]
    fn a_variable_and_a_placeholder_share_one_template() {
        let expanded = expand_command(
            "%P\\%N.mp4 -o %LumaFiles%\\out",
            &context(),
            false,
            &variables(),
        );
        assert_eq!(
            expanded.text,
            "\"D:\\视频\"\\clip.mp4 -o C:\\Apps\\Luma\\out"
        );
    }

    #[test]
    fn a_brace_variable_is_expanded_beside_the_placeholders() {
        let expanded = expand_command("{luma}\\x %S", &context(), false, &variables());
        assert_eq!(expanded.text, "C:\\Apps\\Luma\\x \"D:\\视频\\clip.mov\"");
    }

    #[test]
    fn an_undefined_variable_is_left_as_written_and_reported() {
        let expanded = expand_command("-i %NOPE%\\x", &context(), false, &variables());
        assert_eq!(expanded.text, "-i %NOPE%\\x");
        assert_eq!(expanded.undefined, vec!["NOPE".to_string()]);
    }

    #[test]
    fn a_double_percent_still_escapes_what_follows_it() {
        let expanded = expand_command("100%% and %%S", &context(), false, &variables());
        assert_eq!(expanded.text, "100% and %S");
        assert!(expanded.used.is_empty());
    }

    fn multiple() -> SelectionContext {
        SelectionContext {
            folder: Some(PathBuf::from("D:\\视频")),
            selected: vec![
                PathBuf::from("D:\\视频\\a.mov"),
                PathBuf::from("D:\\视频\\b 2.mov"),
            ],
        }
    }

    fn expanded(template: &str, selection: &SelectionContext, joined: bool) -> String {
        expand(template, selection, joined).text
    }

    #[test]
    fn the_documented_placeholders_expand_as_the_table_says() {
        let selection = context();
        assert_eq!(expanded("%P", &selection, false), "\"D:\\视频\"");
        assert_eq!(expanded("%N", &selection, false), "clip");
        assert_eq!(expanded("%S", &selection, false), "\"D:\\视频\\clip.mov\"");
        assert_eq!(expanded("%E", &selection, false), "mov");
        assert_eq!(expanded("%D", &selection, false), "\"D:\\视频\"");
        assert_eq!(
            expanded("%T", &selection, false),
            std::env::temp_dir().to_string_lossy()
        );
        assert_eq!(expanded("%%", &selection, false), "%");
    }

    #[test]
    fn the_documents_ffmpeg_example_expands_into_one_command_line() {
        // §4.5, with the quotes the author wrote around the output path.
        let template = "-i %S -c:v libx264 -c:a aac \"%P\\%N.mp4\"";
        assert_eq!(
            expanded(template, &context(), false),
            "-i \"D:\\视频\\clip.mov\" -c:v libx264 -c:a aac \"D:\\视频\\clip.mp4\""
        );
    }

    #[test]
    fn the_placeholder_set_is_frozen() {
        // §4.1's table, one row per placeholder, so an accidental change to the
        // set or its meaning fails here rather than in a user's menu.
        let selection = context();
        let cases = [
            ("%P", "\"D:\\视频\""),
            ("%N", "clip"),
            ("%S", "\"D:\\视频\\clip.mov\""),
            ("%E", "mov"),
            ("%D", "\"D:\\视频\""),
            ("%%", "%"),
            ("%p", "\"D:\\视频\""),
            ("%n", "clip"),
            ("%s", "\"D:\\视频\\clip.mov\""),
            ("%e", "mov"),
            ("%d", "\"D:\\视频\""),
            // Not a placeholder: it reaches the program as written.
            ("%X", "%X"),
        ];
        for (template, expected) in cases {
            assert_eq!(
                expanded(template, &selection, false),
                expected,
                "the template {template}"
            );
        }
    }

    #[test]
    fn placeholders_are_case_insensitive() {
        let selection = context();
        assert_eq!(
            expanded("%s", &selection, false),
            expanded("%S", &selection, false)
        );
        assert_eq!(expanded("%n", &selection, false), "clip");
        assert_eq!(expanded("%e", &selection, false), "mov");
    }

    #[test]
    fn a_joined_selection_expands_to_every_path() {
        // §4.2: each path quoted, space separated, one command line.
        assert_eq!(
            expanded("%S", &multiple(), true),
            "\"D:\\视频\\a.mov\" \"D:\\视频\\b 2.mov\""
        );
        // The other placeholders stay on the first item, as §4.1 says.
        assert_eq!(expanded("%N", &multiple(), true), "a");
    }

    #[test]
    fn an_unjoined_selection_uses_the_first_item() {
        assert_eq!(expanded("%S", &multiple(), false), "\"D:\\视频\\a.mov\"");
    }

    #[test]
    fn the_whole_selection_token_takes_every_path_at_once() {
        // `%P%S` is the Total Commander spelling for "all of them": every
        // selected full path, each quoted when it needs it, one command line.
        assert_eq!(
            expanded("%P%S", &multiple(), false),
            "\"D:\\视频\\a.mov\" \"D:\\视频\\b 2.mov\""
        );
        // It asks for the whole selection even when the item is set to hand
        // over only the first one.
        assert_eq!(
            expanded("%P%S", &multiple(), false),
            expanded("%S", &multiple(), true)
        );
        // Inside the user's own quotes the paths are joined bare, as with %S.
        assert_eq!(
            expanded("\"%P%S\"", &multiple(), true),
            "\"D:\\视频\\a.mov D:\\视频\\b 2.mov\""
        );
        // One selected item is one path, and a lower-case token reads the same.
        assert_eq!(
            expanded("%P%S", &context(), true),
            expanded("%S", &context(), true)
        );
        assert_eq!(
            expanded("%p%s", &multiple(), false),
            expanded("%P%S", &multiple(), false)
        );
        // Nothing selected: the token stays readable instead of vanishing.
        assert_eq!(
            expanded("%P%S", &SelectionContext::default(), false),
            "%P%S"
        );
        let result = expand("-i %P%S", &multiple(), false);
        assert_eq!(result.used, vec!['S']);
        assert!(result.needs_selection());
    }

    #[test]
    fn a_template_can_be_asked_whether_it_wants_the_whole_selection() {
        assert!(uses_all_selection("%P%S"));
        assert!(uses_all_selection("-i %P%S -o out"));
        assert!(uses_all_selection("%p%s"));
        assert!(!uses_all_selection("%P %S"));
        assert!(!uses_all_selection("%S"));
        // `%%` escapes the percent, so this is the literal text and not the
        // token.
        assert!(!uses_all_selection("%%P%S"));
    }

    #[test]
    fn a_quoted_placeholder_is_not_quoted_again() {
        // Two pairs of quotes around one path would be read as one empty and one
        // literal argument.
        assert_eq!(
            expanded("\"%S\"", &context(), false),
            "\"D:\\视频\\clip.mov\""
        );
        // ... and a joined one inside the user's quotes is joined bare.
        assert_eq!(
            expanded("\"%S\"", &multiple(), true),
            "\"D:\\视频\\a.mov D:\\视频\\b 2.mov\""
        );
    }

    #[test]
    fn a_path_without_spaces_is_left_bare() {
        let selection = SelectionContext {
            folder: Some(PathBuf::from("C:\\work")),
            selected: vec![PathBuf::from("C:\\work\\a.txt")],
        };
        assert_eq!(expanded("%S", &selection, false), "C:\\work\\a.txt");
        assert_eq!(expanded("%P", &selection, false), "C:\\work");
    }

    #[test]
    fn a_drive_root_keeps_its_backslash() {
        let selection = SelectionContext {
            folder: Some(PathBuf::from("C:\\")),
            selected: vec![PathBuf::from("C:\\a.txt")],
        };
        // `C:` would mean "the current folder on C:", not the root.
        assert_eq!(expanded("%P", &selection, false), "C:\\");
    }

    #[test]
    fn a_template_without_a_selection_leaves_its_placeholders_visible() {
        let empty = SelectionContext::default();
        let result = expand("%S %N %E %P %D %T", &empty, false);
        // `%T` answers from the system, so it expands; the rest have no answer
        // and stay readable as what they are.
        assert_eq!(
            result.text,
            format!("%S %N %E %P %D {}", std::env::temp_dir().to_string_lossy())
        );
        assert!(result.needs_selection());
        assert_eq!(result.used, vec!['S', 'N', 'E', 'P', 'D', 'T']);
    }

    #[test]
    fn a_folder_only_context_answers_the_folder_placeholders() {
        // What the file manager hands over when a tab shows a folder and nothing
        // is selected: `%D` and `%P` still have an answer.
        let selection = SelectionContext {
            folder: Some(PathBuf::from("D:\\work")),
            selected: Vec::new(),
        };
        assert_eq!(expanded("%D", &selection, false), "D:\\work");
        assert_eq!(expanded("%P", &selection, false), "D:\\work");
        assert_eq!(expanded("%S", &selection, false), "%S");
    }

    #[test]
    fn only_selection_placeholders_ask_for_a_selection() {
        let empty = SelectionContext::default();
        assert!(!expand("%D %T", &empty, false).needs_selection());
        assert!(expand("%S", &empty, false).needs_selection());
    }

    #[test]
    fn an_unknown_placeholder_is_left_as_written() {
        assert_eq!(expanded("%X", &context(), false), "%X");
        assert_eq!(expanded("100%% sure", &context(), false), "100% sure");
    }

    #[test]
    fn a_stem_loses_only_its_last_extension() {
        let selection = SelectionContext {
            folder: None,
            selected: vec![PathBuf::from("D:\\a\\archive.tar.gz")],
        };
        assert_eq!(expanded("%N", &selection, false), "archive.tar");
    }
}
