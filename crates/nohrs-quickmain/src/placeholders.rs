//! The command-line placeholders of §4.1 and how a selection fills them.
//!
//! A template is the user's own text with `%P`, `%N`, `%S`, `%E`, `%D`, `%T` and
//! `%%` in it. The expansion is quote-aware in one direction: a placeholder that
//! already sits inside double quotes is substituted bare, because the author
//! wrote the quotes themselves. Everything outside quotes is quoted when the
//! value needs it, which is what turns
//!
//! ```text
//! -i %S -c:a aac "%P\%N.mp4"
//! ```
//!
//! into a command line whose paths survive spaces and Chinese characters.

use std::path::{Path, PathBuf};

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

/// Expands `template` against `selection`.
///
/// `joined` decides what `%S` means for a multiple selection (§4.2): with
/// `joined` it expands to every selected path, space separated; otherwise it is
/// the first item. The other placeholders always read the first item, as the
/// table in §4.1 says.
#[must_use]
pub fn expand(template: &str, selection: &SelectionContext, joined: bool) -> ExpandedTemplate {
    let characters: Vec<char> = template.chars().collect();
    let mut text = String::with_capacity(template.len() + 64);
    let mut used: Vec<char> = Vec::new();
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
        if character != '%' {
            text.push(character);
            index += 1;
            continue;
        }
        // `%%` is the escape for a literal percent, handled before any
        // placeholder so that `100%%` never looks like a placeholder (§4.3).
        if characters.get(index + 1) == Some(&'%') {
            text.push('%');
            index += 2;
            continue;
        }
        let Some(code) = characters
            .get(index + 1)
            .map(|character| character.to_ascii_uppercase())
        else {
            text.push('%');
            index += 1;
            continue;
        };
        if !matches!(code, 'P' | 'N' | 'S' | 'E' | 'D' | 'T') {
            text.push('%');
            index += 1;
            continue;
        }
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
    }

    ExpandedTemplate { text, used }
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
            Some(readable(&path, quoted))
        }
        'N' => Some(first?.file_stem()?.to_string_lossy().into_owned()),
        'S' => {
            if joined && selection.selected.len() > 1 {
                let paths: Vec<String> = selection
                    .selected
                    .iter()
                    .map(|path| readable(&path.to_string_lossy(), quoted))
                    .collect();
                Some(paths.join(" "))
            } else {
                Some(readable(&first?.to_string_lossy(), quoted))
            }
        }
        'E' => Some(
            first?
                .extension()
                .map(|extension| extension.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        'D' => Some(readable(
            &selection.folder.as_ref()?.to_string_lossy(),
            quoted,
        )),
        'T' => Some(readable(&std::env::temp_dir().to_string_lossy(), quoted)),
        _ => None,
    }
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
/// tools mis-handle unquoted) is wrapped in double quotes (§4.3).
fn readable(value: &str, quoted: bool) -> String {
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
