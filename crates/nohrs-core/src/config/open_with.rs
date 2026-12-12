//! 内链/外链打开方式：双击一个文件时用哪个程序打开它。
//!
//! docs/内链外链程序打开方式-设计文档.md: an association rule maps a file
//! extension to a program of our own (`内链`), independent of the Windows file
//! association (`外链`). A file whose extension has no enabled rule, or one
//! opened while the configured modifier is held, goes to the system default.
//!
//! The model lives here, next to the rest of `config.toml`; the deciding and the
//! starting are the explorer's (`nohrs_pages::explorer::open_with`).

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The key whose press turns a double click back into the system default
/// (the design document's 强制外链手势).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ForceExternalModifier {
    /// Ctrl, the Windows "open with something else" habit the document chose.
    #[default]
    Ctrl,
    /// Shift, for a keyboard where Ctrl+click means something else.
    Shift,
    /// Alt.
    Alt,
}

impl ForceExternalModifier {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Shift => "shift",
            Self::Alt => "alt",
        }
    }

    /// Reads a `explorer.open_with.force_external_modifier` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "ctrl" => Some(Self::Ctrl),
            "shift" => Some(Self::Shift),
            "alt" => Some(Self::Alt),
            _ => None,
        }
    }

    /// Whether the key was held, given the three modifier states of the click
    /// that made the double click.
    #[must_use]
    pub fn is_held(self, control: bool, shift: bool, alt: bool) -> bool {
        match self {
            Self::Ctrl => control,
            Self::Shift => shift,
            Self::Alt => alt,
        }
    }
}

/// How much of a window an internal program gets; the same three choices
/// QuickMain's commands offer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OpenWithRunMode {
    /// An ordinary window.
    #[default]
    Normal,
    /// No console window at all.
    Hidden,
    /// The platform's default window, requested minimised.
    Minimized,
}

impl OpenWithRunMode {
    /// The setting's name in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Hidden => "hidden",
            Self::Minimized => "minimized",
        }
    }

    /// Reads a `run_mode` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "normal" => Some(Self::Normal),
            "hidden" => Some(Self::Hidden),
            "minimized" => Some(Self::Minimized),
            _ => None,
        }
    }
}

/// One association rule: these extensions open with this program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AssociationRule {
    /// Stable identity, used by the settings page and by imports.
    pub id: String,
    /// Extensions the rule covers, without the dot (`["psd", "psb"]`). An
    /// empty string is the rule for files with no extension.
    pub extensions: Vec<String>,
    /// A disabled rule is the same as no rule: its extensions go to the system
    /// default.
    pub enabled: bool,
    /// The program to start, with `%NAME%` and `{luma}` variables.
    pub program: String,
    /// The command line template with `%P`/`%N`/`%S`/`%E`; empty means `%S`.
    /// `%P%S` is the whole selection's full paths (a double click opens one
    /// file, so there it is that file's path).
    pub args: Option<String>,
    /// The working directory; empty means the program's own folder.
    pub cwd: Option<String>,
    /// How much of a window the program gets.
    pub run_mode: OpenWithRunMode,
    /// Whether the program is started elevated (the Shell's `runas` verb).
    pub elevated: bool,
    /// A note for whoever reads the file later; it does not change anything.
    pub note: Option<String>,
}

impl Default for AssociationRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            extensions: Vec::new(),
            // A rule typed by hand is meant to work: opt out explicitly.
            enabled: true,
            program: String::new(),
            args: None,
            cwd: None,
            run_mode: OpenWithRunMode::Normal,
            elevated: false,
            note: None,
        }
    }
}

impl AssociationRule {
    /// The rule as a one-line description for diagnostics: its id, program and
    /// extensions, whichever of those it has.
    fn described(&self) -> String {
        let program = self.program.trim();
        let extensions: Vec<&str> = self
            .extensions
            .iter()
            .map(|extension| extension.trim())
            .filter(|extension| !extension.is_empty())
            .collect();
        if !self.id.trim().is_empty() {
            return self.id.trim().to_string();
        }
        if !program.is_empty() {
            return program.to_string();
        }
        if !extensions.is_empty() {
            return extensions.join(", ");
        }
        "(unnamed rule)".to_string()
    }

    /// Whether this rule covers `extension` (already lower case, no dot).
    #[must_use]
    pub fn matches_extension(&self, extension: &str) -> bool {
        self.extensions
            .iter()
            .any(|candidate| normalized_extension(candidate) == extension)
    }
}

/// `raw` as an extension: no leading dot, no surrounding space, lower case.
#[must_use]
pub fn normalized_extension(raw: &str) -> String {
    raw.trim().trim_start_matches('.').trim().to_lowercase()
}

/// The extension of `path`, without the dot and lower case.
///
/// A file with no extension answers the empty string, which is the rule that
/// covers it (the design document's 空扩展名 rule). So does a leading-dot name
/// such as `.gitignore`, the same way the `%E` placeholder reads it.
#[must_use]
pub fn extension_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// `explorer.open_with` in `config.toml`: the internal handlers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
pub struct OpenWith {
    /// The key that forces the system default on a double click.
    pub force_external_modifier: ForceExternalModifier,
    /// The rules; the first enabled one that covers an extension wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule: Vec<AssociationRule>,
}

impl OpenWith {
    /// The first enabled rule that covers `extension`, if any.
    #[must_use]
    pub fn rule_for(&self, extension: &str) -> Option<&AssociationRule> {
        self.rule
            .iter()
            .find(|rule| rule.enabled && rule.matches_extension(extension))
    }

    /// Everything wrong with the rules that the run can live with: a disabled
    /// one is left out, and a later rule that repeats an extension is ignored.
    ///
    /// The explorer still works around these (first match wins), which is why
    /// they are warnings for the status bar rather than load errors.
    #[must_use]
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut taken: Vec<(String, String)> = Vec::new();
        let mut ids: Vec<String> = Vec::new();
        for rule in &self.rule {
            let label = rule.described();
            if !rule.id.trim().is_empty() {
                if ids.iter().any(|id| id == rule.id.trim()) {
                    problems.push(format!(
                        "explorer.open_with: the id {:?} is used twice",
                        rule.id.trim()
                    ));
                }
                ids.push(rule.id.trim().to_string());
            }
            if !rule.enabled {
                continue;
            }
            if rule.program.trim().is_empty() {
                problems.push(format!(
                    "explorer.open_with: the rule {label:?} has no program, so its extensions open with the system default"
                ));
            }
            let mut any_extension = false;
            for extension in &rule.extensions {
                if extension.trim().is_empty() {
                    // The no-extension rule: legitimate, and counted as one.
                    any_extension = true;
                }
                if extension.contains('.') || extension.contains(char::is_whitespace) {
                    problems.push(format!(
                        "explorer.open_with: the rule {label:?} lists {extension:?}, which should be written without the dot or spaces"
                    ));
                }
                let normalized = normalized_extension(extension);
                if let Some((_, owner)) = taken.iter().find(|(used, _)| *used == normalized) {
                    problems.push(format!(
                        "explorer.open_with: the extension {normalized:?} is claimed by both {owner:?} and {label:?}; the first rule wins"
                    ));
                } else {
                    taken.push((normalized, label.clone()));
                    any_extension = true;
                }
            }
            if !any_extension {
                problems.push(format!(
                    "explorer.open_with: the rule {label:?} covers no extension, so it never matches"
                ));
            }
        }
        problems
    }
}

/// The section's dotted path in `config.toml`: the table `[explorer.open_with]`
/// and everything under it.
const SECTION_PATH: &str = "explorer.open_with";

/// The section `open_with` needs, as `config.toml` text.
///
/// Serialized with `toml` so a program path with a `"` or a backslash in it
/// survives the file (the design document's §3.3 example).
pub fn to_section_toml(open_with: &OpenWith) -> Result<String, toml::ser::Error> {
    #[derive(Serialize)]
    struct Root<'a> {
        explorer: Explorer<'a>,
    }
    #[derive(Serialize)]
    struct Explorer<'a> {
        open_with: &'a OpenWith,
    }
    toml::to_string_pretty(&Root {
        explorer: Explorer { open_with },
    })
}

/// Writes `open_with` into the `[explorer.open_with]` region of `path`,
/// keeping every other line of the file as it was.
///
/// Comments and the rest of the user's file survive because the section is
/// replaced as text, the same reason `config::set_value` is line based. A file
/// that does not exist is written with the default template first.
#[allow(clippy::disallowed_methods)]
pub fn write_to(path: &Path, open_with: &OpenWith) -> std::io::Result<()> {
    let fragment = to_section_toml(open_with)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::config::settings::Config::default_toml_template()
        }
        Err(error) => return Err(error),
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, with_section(&text, &fragment))
}

/// The dotted key a table header names: `[a.b]` and `[[a.b.c]]` both give
/// `a.b`, without the spaces or the trailing comment. `None` for a line that
/// opens no table.
fn table_name(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('[')?;
    let rest = rest.strip_prefix('[').unwrap_or(rest);
    let end = rest.find(']')?;
    Some(rest[..end].trim())
}

/// `text` with every table of the `[explorer.open_with]` section replaced by
/// `fragment`, in place of the first of them, or appended when there is none.
///
/// The section is more than the lines under its own header: its rules are
/// `[[explorer.open_with.rule]]` tables, and one left in the file is read back
/// by the watcher and saved again after the new ones, so the list grew with
/// every save. A rule table typed outside the section is replaced where it
/// stands, for the same reason.
fn with_section(text: &str, fragment: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let fragment_lines: Vec<&str> = fragment.lines().collect();
    let is_section = |name: &str| {
        name == SECTION_PATH
            || name
                .strip_prefix(SECTION_PATH)
                .is_some_and(|rest| rest.starts_with('.'))
    };
    let mut in_section = false;
    let mut owned: Vec<bool> = Vec::with_capacity(lines.len());
    for line in &lines {
        if let Some(name) = table_name(line) {
            in_section = is_section(name);
        }
        owned.push(in_section);
    }

    let mut out: Vec<&str> = Vec::with_capacity(lines.len() + fragment_lines.len());
    let mut placed = false;
    // The blank that ended the old region went with it, so the next line
    // needs one: exactly one, so saving twice does not grow the gap.
    let mut after_fragment = false;
    let mut index = 0;
    while index < lines.len() {
        if !owned[index] {
            if after_fragment && !lines[index].trim().is_empty() {
                out.push("");
            }
            after_fragment = false;
            out.push(lines[index]);
            index += 1;
            continue;
        }
        while index < lines.len() && owned[index] {
            index += 1;
        }
        if !placed {
            placed = true;
            out.extend(&fragment_lines);
            after_fragment = true;
        }
    }
    if !placed {
        // No such region yet: put it after the last line, where the parser
        // accepts it either way.
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push("");
        }
        out.extend(&fragment_lines);
    } else if !after_fragment && owned.last() == Some(&true) {
        // A later table of the section ran to the end of the file: the blanks
        // that separated it from what comes before are the end of the file now.
        while out.last().is_some_and(|line| line.trim().is_empty()) {
            out.pop();
        }
    }
    out.join("\n") + "\n"
}

#[cfg(test)]
// Tests build rules and files by hand; a panic is the failure a test wants, and
// the fixtures are written from the test thread rather than the UI one.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::config::settings::Config;

    fn rule(extensions: &[&str], program: &str) -> AssociationRule {
        AssociationRule {
            extensions: extensions.iter().map(|e| (*e).to_string()).collect(),
            program: program.to_string(),
            ..AssociationRule::default()
        }
    }

    #[test]
    fn an_extension_is_read_without_its_dot_and_in_any_case() {
        assert_eq!(extension_of("D:\\media\\clip.MOV"), "mov");
        assert_eq!(extension_of("D:\\media\\archive.tar.gz"), "gz");
        assert_eq!(extension_of("D:\\media\\Makefile"), "");
        assert_eq!(extension_of("D:\\media\\mixed.Mp4"), "mp4");
    }

    #[test]
    fn the_first_enabled_rule_wins() {
        let open_with = OpenWith {
            force_external_modifier: ForceExternalModifier::Ctrl,
            rule: vec![
                AssociationRule {
                    enabled: false,
                    ..rule(&["psd"], "disabled.exe")
                },
                rule(&["psd", "psb"], "photo.exe"),
                rule(&["psd"], "later.exe"),
            ],
        };
        let matched = open_with.rule_for("psd").expect("a rule covers psd");
        assert_eq!(matched.program, "photo.exe");
        assert_eq!(
            open_with.rule_for("psb").map(|r| r.program.as_str()),
            Some("photo.exe")
        );
        assert!(open_with.rule_for("png").is_none());
    }

    #[test]
    fn a_rule_written_with_a_dot_or_capitals_still_matches() {
        let open_with = OpenWith {
            rule: vec![rule(&[".PSD", "Psb"], "photo.exe")],
            ..OpenWith::default()
        };
        assert!(open_with.rule_for("psd").is_some());
        assert!(open_with.rule_for("psb").is_some());
    }

    #[test]
    fn the_empty_extension_is_the_rule_for_files_without_one() {
        let open_with = OpenWith {
            rule: vec![rule(&[""], "editor.exe")],
            ..OpenWith::default()
        };
        assert_eq!(extension_of("D:\\notes\\README"), "");
        assert_eq!(
            open_with.rule_for("").map(|r| r.program.as_str()),
            Some("editor.exe")
        );
        assert!(open_with.rule_for("txt").is_none());
    }

    #[test]
    fn each_modifier_answers_only_its_own_key() {
        assert!(ForceExternalModifier::Ctrl.is_held(true, false, false));
        assert!(!ForceExternalModifier::Ctrl.is_held(false, true, true));
        assert!(ForceExternalModifier::Shift.is_held(false, true, false));
        assert!(ForceExternalModifier::Alt.is_held(false, false, true));
        assert!(!ForceExternalModifier::Alt.is_held(true, true, false));
    }

    #[test]
    fn the_modifier_setting_round_trips_through_its_names() {
        for modifier in [
            ForceExternalModifier::Ctrl,
            ForceExternalModifier::Shift,
            ForceExternalModifier::Alt,
        ] {
            assert_eq!(
                ForceExternalModifier::parse(modifier.as_str()),
                Some(modifier)
            );
        }
        assert_eq!(ForceExternalModifier::parse("meta"), None);
        assert_eq!(
            ForceExternalModifier::default(),
            ForceExternalModifier::Ctrl
        );
    }

    #[test]
    fn the_run_modes_round_trip_through_their_names() {
        for mode in [
            OpenWithRunMode::Normal,
            OpenWithRunMode::Hidden,
            OpenWithRunMode::Minimized,
        ] {
            assert_eq!(OpenWithRunMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(OpenWithRunMode::default(), OpenWithRunMode::Normal);
    }

    #[test]
    fn the_documents_example_parses_as_an_explorer_sub_table() {
        let (config, diagnostics) = Config::from_toml_str(
            r#"
            [explorer.open_with]
            force_external_modifier = "shift"

            [[explorer.open_with.rule]]
            id = "rule-psd"
            extensions = ["psd", "psb"]
            enabled = true
            program = "%LumaFiles%\\tools\\photopea-launcher.exe"
            args = "%S"
            run_mode = "normal"
            elevated = false
            note = "PSD 文件用内置轻量查看器打开"
            "#,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            config.explorer.open_with.force_external_modifier,
            ForceExternalModifier::Shift
        );
        assert_eq!(config.explorer.open_with.rule.len(), 1);
        let rule = &config.explorer.open_with.rule[0];
        assert_eq!(rule.id, "rule-psd");
        assert_eq!(rule.extensions, vec!["psd", "psb"]);
        assert!(rule.enabled);
        assert_eq!(rule.run_mode, OpenWithRunMode::Normal);
        assert!(!rule.elevated);
        assert!(rule.note.is_some());
    }

    #[test]
    fn a_rule_that_is_not_a_table_is_reported_not_fatal() {
        let (config, diagnostics) = Config::from_toml_str(
            r#"
            [explorer]
            synced_panes = true

            [explorer.open_with]
            rule = ["psd"]

            [ui]
            show_hidden = true
            "#,
        );
        assert!(config.explorer.synced_panes, "the rest still loads");
        assert!(config.ui.show_hidden);
        assert!(config.explorer.open_with.rule.is_empty());
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    }

    #[test]
    fn the_written_section_is_read_back_unchanged() {
        let open_with = OpenWith {
            force_external_modifier: ForceExternalModifier::Alt,
            rule: vec![
                AssociationRule {
                    id: "rule-txt".to_string(),
                    extensions: vec!["txt".to_string(), "log".to_string()],
                    program: "%LumaFiles%\\tools\\quick-editor.exe".to_string(),
                    args: Some("-f %S".to_string()),
                    cwd: Some("%LumaFiles%\\tools".to_string()),
                    run_mode: OpenWithRunMode::Hidden,
                    elevated: true,
                    note: Some("a \"quoted\" note".to_string()),
                    ..AssociationRule::default()
                },
                rule(&["psd"], "photo.exe"),
            ],
        };
        let text = Config::default_toml_template();
        let written = with_section(&text, &to_section_toml(&open_with).expect("it serializes"));
        let (config, diagnostics) = Config::from_toml_str(&written);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, open_with);
        // The rest of the file survived the replacement.
        assert_eq!(config.theme.mode, Config::default().theme.mode);
        assert_eq!(
            config.explorer.split_direction,
            Config::default().explorer.split_direction
        );
    }

    #[test]
    fn replacing_the_section_twice_does_not_pile_up_blank_lines() {
        let text = Config::default_toml_template();
        let empty = OpenWith::default();
        let once = with_section(&text, &to_section_toml(&empty).expect("it serializes"));
        let twice = with_section(&once, &to_section_toml(&empty).expect("it serializes"));
        assert_eq!(once, twice);
        // Exactly one blank line separates the region from `[compact]`, and the
        // second save does not add another.
        assert!(
            twice.contains("force_external_modifier = \"ctrl\"\n\n[compact]"),
            "the region and the next section keep one blank line: {twice}"
        );
    }

    #[test]
    fn writing_survives_a_missing_file() {
        // Under the workspace's own `target` folder: the test process can always
        // write there, where `%TEMP%` may not be writable.
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/open-with-tests")
            .join(format!("missing-{}", std::process::id()));
        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("the scratch directory should be cleared");
        }
        let path = directory.join("config.toml");
        let open_with = OpenWith {
            rule: vec![rule(&["psd"], "photo.exe")],
            ..OpenWith::default()
        };
        write_to(&path, &open_with).expect("the file should be written");
        let text = std::fs::read_to_string(&path).expect("the file is there");
        assert!(text.starts_with("#:schema "), "{text}");
        let (config, diagnostics) = Config::from_toml_str(&text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, open_with);
    }

    #[test]
    fn a_file_without_the_section_gets_it_appended() {
        let text = "[explorer]\nsynced_panes = true\n";
        let open_with = OpenWith {
            rule: vec![rule(&["psd"], "photo.exe")],
            ..OpenWith::default()
        };
        let written = with_section(text, &to_section_toml(&open_with).expect("it serializes"));
        assert!(written.starts_with(text.trim_end()), "{written}");
        let (config, diagnostics) = Config::from_toml_str(&written);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(config.explorer.synced_panes);
        assert_eq!(config.explorer.open_with, open_with);
    }

    /// A rule with an id, as the settings page saves one.
    fn named(id: &str, extensions: &[&str], program: &str) -> AssociationRule {
        AssociationRule {
            id: id.to_string(),
            ..rule(extensions, program)
        }
    }

    fn ids(open_with: &OpenWith) -> Vec<&str> {
        open_with.rule.iter().map(|rule| rule.id.as_str()).collect()
    }

    #[test]
    fn saving_over_a_region_with_rules_replaces_them() {
        // The section as an earlier save left it at the end of the file, rules
        // and all. The region runs through the `[[...rule]]` headers: stopping
        // at the first one leaves the old rules in the file, and the watcher
        // reads them back after the new ones.
        let text = "[explorer]\nsynced_panes = true\n\n[explorer.open_with]\n\
                    force_external_modifier = \"ctrl\"\n\n[[explorer.open_with.rule]]\n\
                    id = \"photos\"\nextensions = [\"psd\"]\nprogram = \"photo.exe\"\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut open_with = config.explorer.open_with;
        open_with
            .rule
            .push(named("photos-copy", &["psb"], "photo.exe"));
        let saved = with_section(text, &to_section_toml(&open_with).expect("it serializes"));
        let (reloaded, diagnostics) = Config::from_toml_str(&saved);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(reloaded.explorer.open_with, open_with, "{saved}");
    }

    #[test]
    fn new_copy_then_remove_leave_exactly_the_rules_saved() {
        // What the settings page does to a file without the section, each step
        // working from what the watcher reloaded.
        let mut text = String::from("[explorer]\nsynced_panes = true\n");
        let new = OpenWith {
            rule: vec![named("photos", &["psd"], "photo.exe")],
            ..OpenWith::default()
        };
        text = with_section(&text, &to_section_toml(&new).expect("it serializes"));
        let (config, diagnostics) = Config::from_toml_str(&text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, new, "{text}");

        let mut copied = config.explorer.open_with;
        copied
            .rule
            .push(named("photos-copy", &["psb"], "photo.exe"));
        text = with_section(&text, &to_section_toml(&copied).expect("it serializes"));
        let (config, diagnostics) = Config::from_toml_str(&text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, copied, "{text}");

        let mut removed = config.explorer.open_with;
        removed.rule.retain(|rule| rule.id != "photos");
        text = with_section(&text, &to_section_toml(&removed).expect("it serializes"));
        let (config, diagnostics) = Config::from_toml_str(&text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            ids(&config.explorer.open_with),
            vec!["photos-copy"],
            "{text}"
        );
    }

    #[test]
    fn a_rule_saved_into_the_template_is_replaced_by_the_next_save() {
        let text = Config::default_toml_template();
        let once_saved = OpenWith {
            rule: vec![named("photos", &["psd"], "photo.exe")],
            ..OpenWith::default()
        };
        let once = with_section(&text, &to_section_toml(&once_saved).expect("it serializes"));
        let (config, diagnostics) = Config::from_toml_str(&once);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, once_saved, "{once}");

        let twice_saved = OpenWith {
            rule: vec![named("photos", &["psd", "psb"], "other.exe")],
            ..OpenWith::default()
        };
        let twice = with_section(
            &once,
            &to_section_toml(&twice_saved).expect("it serializes"),
        );
        let (config, diagnostics) = Config::from_toml_str(&twice);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, twice_saved, "{twice}");
        assert_eq!(
            config.compact,
            Config::default().compact,
            "the sections after it stay"
        );
        assert!(
            twice.contains("elevated = false\n\n[compact]"),
            "one blank line between the rules and the next section: {twice}"
        );
    }

    #[test]
    fn a_rule_table_outside_the_section_is_not_saved_again() {
        // A rule typed without its `[explorer.open_with]` header is still read,
        // so it belongs to the section wherever it sits in the file.
        let text = "[explorer]\nsynced_panes = true\n\n[[explorer.open_with.rule]]\n\
                    id = \"photos\"\nextensions = [\"psd\"]\nprogram = \"photo.exe\"\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut open_with = config.explorer.open_with;
        open_with
            .rule
            .push(named("photos-copy", &["psb"], "photo.exe"));
        let saved = with_section(text, &to_section_toml(&open_with).expect("it serializes"));
        let (reloaded, diagnostics) = Config::from_toml_str(&saved);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(reloaded.explorer.open_with, open_with, "{saved}");
        assert!(reloaded.explorer.synced_panes, "the rest of the file stays");
    }

    #[test]
    fn a_header_with_a_trailing_comment_is_still_the_section() {
        let text = "[explorer.open_with] # 双击打开方式\nforce_external_modifier = \"shift\"\n\n\
                    [[explorer.open_with.rule]]\nid = \"photos\"\nextensions = [\"psd\"]\n\
                    program = \"photo.exe\"\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut open_with = config.explorer.open_with;
        open_with.force_external_modifier = ForceExternalModifier::Alt;
        let saved = with_section(text, &to_section_toml(&open_with).expect("it serializes"));
        let (reloaded, diagnostics) = Config::from_toml_str(&saved);
        assert!(diagnostics.is_empty(), "{diagnostics:?}\n{saved}");
        assert_eq!(reloaded.explorer.open_with, open_with, "{saved}");
    }

    #[test]
    fn rule_tables_after_another_section_are_replaced_with_the_rest() {
        let text = "[explorer.open_with]\nforce_external_modifier = \"ctrl\"\n\n\
                    [[explorer.open_with.rule]]\nid = \"photos\"\nextensions = [\"psd\"]\n\
                    program = \"photo.exe\"\n\n[archive]\ntool = \"builtin\"\n\n\
                    [[explorer.open_with.rule]]\nid = \"texts\"\nextensions = [\"txt\"]\n\
                    program = \"editor.exe\"\n";
        let (config, diagnostics) = Config::from_toml_str(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(ids(&config.explorer.open_with), vec!["photos", "texts"]);
        let mut open_with = config.explorer.open_with;
        open_with.rule.remove(1);
        let saved = with_section(text, &to_section_toml(&open_with).expect("it serializes"));
        let (reloaded, diagnostics) = Config::from_toml_str(&saved);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(reloaded.explorer.open_with, open_with, "{saved}");
        assert_eq!(reloaded.archive.tool, config.archive.tool);
    }

    #[test]
    fn the_template_ships_the_section_at_its_default() {
        // A fresh file parses to the default, so the settings page can read it
        // back and a user only writes what they want to change.
        let (config, diagnostics) = Config::from_toml_str(&Config::default_toml_template());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, OpenWith::default());
    }

    #[test]
    fn a_duplicated_extension_is_reported_with_both_rules() {
        let open_with = OpenWith {
            rule: vec![
                AssociationRule {
                    id: "first".to_string(),
                    ..rule(&["psd"], "one.exe")
                },
                AssociationRule {
                    id: "second".to_string(),
                    ..rule(&[".PSD"], "two.exe")
                },
            ],
            ..OpenWith::default()
        };
        let problems = open_with.validate();
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("claimed by both")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("without the dot")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_disabled_rule_is_not_checked_for_conflicts() {
        let open_with = OpenWith {
            rule: vec![
                AssociationRule {
                    enabled: false,
                    ..rule(&["psd"], "disabled.exe")
                },
                rule(&["psd"], "photo.exe"),
            ],
            ..OpenWith::default()
        };
        assert!(
            open_with.validate().is_empty(),
            "{:?}",
            open_with.validate()
        );
    }

    #[test]
    fn a_rule_without_a_program_or_any_extension_is_reported() {
        let open_with = OpenWith {
            rule: vec![AssociationRule {
                id: "empty".to_string(),
                ..AssociationRule::default()
            }],
            ..OpenWith::default()
        };
        let problems = open_with.validate();
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("has no program")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("covers no extension")),
            "{problems:?}"
        );
    }
}
