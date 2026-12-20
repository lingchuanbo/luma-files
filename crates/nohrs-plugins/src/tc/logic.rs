//! What the Windows engine needs that is not Windows itself: names and
//! tokens, the bridge's greeting, the crash count, and the two translations
//! between what the bridge says and what the rest of the host says.
//!
//! None of it is compiled where there is no engine to use it, so that nothing
//! is dead on a platform that has no Total Commander; the tests are, so that
//! all of it is tried everywhere.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use nohrs_tcbridge_proto::{
    Event, Field, FieldKind as WireKind, PROTO_VERSION, SortOrder as WireSort,
    Substitute as WireSubstitute,
};

use super::{BRIDGE_EXE, BRIDGE_VARIABLE, CRASH_WINDOW};
use crate::PluginError;
use crate::content::{
    FieldDef, FieldFlags, FieldKind, FieldResult, FieldValue, SortOrder, Substitute,
};

/// What is said to a call made on a plugin that has been disabled.
pub(super) const DISABLED: &str =
    "the plugin is disabled: its process ended three times in ten minutes";

/// How long to wait for the thread that reads a dead bridge's pipe to finish
/// booking the crash, before going on without it.
pub(super) const RETIRING: Duration = Duration::from_secs(5);

/// The pipe's name for `dll` (§5.2): `\\.\pipe\lumafiles-plugin-<pid>-<plugin>-<random>`.
/// The random part keeps two bridges for one plugin apart, and the whole name
/// unknowable to a process that was not told it.
pub(super) fn pipe_name_for(dll: &Path) -> String {
    let label: String = dll
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("plugin")
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    format!(
        r"\\.\pipe\lumafiles-plugin-{}-{label}-{:016x}",
        std::process::id(),
        random_u64()
    )
}

/// The one-time token a bridge has to hand back. It travels on the bridge's
/// command line, which only this user's processes can read.
pub(super) fn new_token() -> String {
    format!("{:016x}{:016x}", random_u64(), random_u64())
}

/// A number nobody could have guessed. `RandomState` is seeded by the system
/// once per thread and never reused, which is all this needs.
fn random_u64() -> u64 {
    use std::hash::BuildHasher as _;
    std::collections::hash_map::RandomState::new().hash_one(0u64)
}

/// Whether the bridge's first frame admits it (§5.2): it has to hand back the
/// token it was started with, come from the process that was started, and
/// speak this protocol.
pub(super) fn admit_hello(hello: &Event, token: &str, pid: u32) -> Result<(), PluginError> {
    let Event::Hello {
        proto_version,
        token: given,
        pid: given_pid,
    } = hello
    else {
        return Err(PluginError::Other(
            "the bridge's first frame was not a greeting".into(),
        ));
    };
    if given != token {
        return Err(PluginError::Other(
            "the bridge did not hand back the token it was started with".into(),
        ));
    }
    if *given_pid != pid {
        return Err(PluginError::Other(format!(
            "the bridge says it is process {given_pid}, but process {pid} was started"
        )));
    }
    if *proto_version != PROTO_VERSION {
        return Err(PluginError::Other(format!(
            "the bridge speaks protocol version {proto_version}, and this program {PROTO_VERSION}: \
             the two do not match, so LumaFiles needs installing again"
        )));
    }
    Ok(())
}

/// The bridge program to start: the one given, or the one named by
/// [`BRIDGE_VARIABLE`], or the one installed beside the running program.
pub(super) fn bridge_executable(given: Option<&Path>) -> std::io::Result<PathBuf> {
    if let Some(given) = given {
        return std::path::absolute(given);
    }
    if let Some(named) = std::env::var_os(BRIDGE_VARIABLE) {
        return std::path::absolute(PathBuf::from(named));
    }
    bridge_beside(&std::env::current_exe()?).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{BRIDGE_EXE} was not found beside the program; {BRIDGE_VARIABLE} can name it"),
        )
    })
}

/// The bridge installed beside `program` — or, for a development build, which
/// runs from `target\release\deps` where cargo keeps a copy of the program but
/// not of the bridge, the one a folder up from there.
pub(super) fn bridge_beside(program: &Path) -> Option<PathBuf> {
    bridge_candidates(program)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Where the bridge may be for `program`, best first.
pub(super) fn bridge_candidates(program: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![program.with_file_name(BRIDGE_EXE)];
    let development = program
        .parent()
        .filter(|folder| {
            folder
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("deps"))
        })
        .and_then(Path::parent);
    if let Some(up) = development {
        candidates.push(up.join(BRIDGE_EXE));
    }
    candidates
}

/// The crashes of one plugin, kept only for as long as they matter.
#[derive(Debug, Default)]
pub(super) struct CrashLog {
    times: Vec<Instant>,
    last: Option<SystemTime>,
}

impl CrashLog {
    /// Another crash, now.
    pub(super) fn record(&mut self) {
        let now = Instant::now();
        self.times
            .retain(|at| now.duration_since(*at) < CRASH_WINDOW);
        self.times.push(now);
        self.last = Some(SystemTime::now());
    }

    /// The crashes inside the window, oldest first out.
    pub(super) fn count(&self) -> usize {
        let now = Instant::now();
        self.times
            .iter()
            .filter(|at| now.duration_since(**at) < CRASH_WINDOW)
            .count()
    }

    /// Whether there is nothing left to hold against the plugin.
    pub(super) fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// When the last crash happened.
    pub(super) fn last(&self) -> Option<SystemTime> {
        self.last
    }

    /// Forgets everything: the plugin has been enabled again by hand.
    pub(super) fn clear(&mut self) {
        self.times.clear();
        self.last = None;
    }
}

/// A field as the bridge describes it, in the host's terms. The two wide text
/// kinds are folded into the plain ones: to the host they are the same text.
pub(super) fn field_def(field: &Field) -> FieldDef {
    let choices = if field.kind == WireKind::MultipleChoice {
        split_list(&field.units)
    } else {
        Vec::new()
    };
    let units = if field.kind == WireKind::MultipleChoice {
        Vec::new()
    } else {
        split_list(&field.units)
    };
    FieldDef {
        name: field.name.clone(),
        kind: match field.kind {
            WireKind::Numeric32 => FieldKind::Int32,
            WireKind::Numeric64 => FieldKind::Int64,
            WireKind::Floating => FieldKind::Float,
            WireKind::Date => FieldKind::Date,
            WireKind::Time => FieldKind::Time,
            WireKind::Boolean => FieldKind::Bool,
            WireKind::MultipleChoice => FieldKind::Choice,
            WireKind::Text | WireKind::TextWide => FieldKind::Text,
            WireKind::FullText | WireKind::FullTextWide => FieldKind::FullText,
            WireKind::DateTime => FieldKind::DateTime,
        },
        units,
        choices,
        flags: field
            .flags
            .map_or_else(FieldFlags::default, |flags| FieldFlags {
                edit: flags.edit,
                field_edit: flags.field_edit,
                field_search: flags.field_search,
                search_page_only: flags.search_page_only,
                substitute: flags.substitute.map(|substitute| match substitute {
                    WireSubstitute::Size => Substitute::Size,
                    WireSubstitute::SizePassThrough => Substitute::SizePassThrough,
                    WireSubstitute::DateTime => Substitute::DateTime,
                    WireSubstitute::Date => Substitute::Date,
                    WireSubstitute::Time => Substitute::Time,
                    WireSubstitute::Attributes => Substitute::Attributes,
                    WireSubstitute::AttributesText => Substitute::AttributesText,
                }),
            }),
        sort_order: match field.sort_order {
            Some(WireSort::Descending) => SortOrder::Descending,
            Some(WireSort::Ascending) | None => SortOrder::Ascending,
        },
    }
}

/// `bytes|kbytes|Mbytes`, as Total Commander plugins list units and choices.
fn split_list(list: &str) -> Vec<String> {
    if list.is_empty() {
        Vec::new()
    } else {
        list.split('|').map(str::to_owned).collect()
    }
}

/// A path as the bridge takes it: text. A path that is not Unicode cannot be
/// sent over a protocol that carries text.
pub(super) fn path_text(path: &Path) -> Result<String, PluginError> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        PluginError::Other(format!(
            "{} is not a path that can be sent to the plugin",
            path.display()
        ))
    })
}

/// A refusal from the bridge, in the host's terms.
pub(super) fn refused(error: nohrs_tcbridge_proto::BridgeError) -> PluginError {
    use nohrs_tcbridge_proto::BridgeError;
    match error {
        BridgeError::NotFound(_) => PluginError::NotFound,
        BridgeError::AnsiOnly => PluginError::Other(
            "the plugin offers only the ANSI interface; only the Unicode one is called".into(),
        ),
        BridgeError::NotAContentPlugin => PluginError::Other(
            "the plugin is not a Total Commander content plugin: it does not export \
             ContentGetSupportedField and ContentGetValueW"
                .into(),
        ),
        BridgeError::NotAViewerPlugin => PluginError::Other(
            "the plugin is not a Total Commander viewer plugin: it does not export ListLoadW"
                .into(),
        ),
        BridgeError::ViewerAnsiOnly => PluginError::Other(
            "the plugin offers only the ANSI ListLoad; only the Unicode ListLoadW is called".into(),
        ),
        // Not an error in a thumbnail ask: the plugin simply has no picture
        // for this file, or does not make pictures at all.
        BridgeError::NoPreviewBitmap | BridgeError::NoThumbnail => PluginError::NotSupported,
        BridgeError::NotAFileSystemPlugin => PluginError::Other(
            "the plugin is not a Total Commander file system plugin: it does not export \
             FsInitW, FsFindFirstW, FsFindNextW and FsFindClose"
                .into(),
        ),
        BridgeError::FileSystemAnsiOnly => PluginError::Other(
            "the plugin offers only the ANSI FsInit / FsFindFirst; only the Unicode functions are called"
                .into(),
        ),
        // A file system call whose function this plugin does not export: the
        // operation is simply not supported by it (e.g. no `FsPutFileW`).
        BridgeError::FileSystemFunctionMissing(_) => PluginError::NotSupported,
        BridgeError::NotLoaded => {
            PluginError::Other("the plugin was asked for something before it was loaded".into())
        }
        BridgeError::BadRequest(detail) | BridgeError::Io(detail) | BridgeError::Failed(detail) => {
            PluginError::Other(detail)
        }
    }
}

/// The answer to a value call, in the host's terms.
pub(super) fn field_result(value: nohrs_tcbridge_proto::ContentValue) -> FieldResult {
    use nohrs_tcbridge_proto::{ContentValue, ValueData};
    match value {
        ContentValue::Value { value } => FieldResult::Value(match value {
            ValueData::Int32(value) => FieldValue::Int32(value),
            ValueData::Int64(value) => FieldValue::Int64(value),
            ValueData::Float { value, text } => FieldValue::Float { value, text },
            ValueData::Date { year, month, day } => FieldValue::Date { year, month, day },
            ValueData::Time {
                hour,
                minute,
                second,
            } => FieldValue::Time {
                hour,
                minute,
                second,
            },
            ValueData::Bool(value) => FieldValue::Bool(value),
            ValueData::DateTime(ticks) => FieldValue::DateTime(ticks),
            ValueData::Text(text) => FieldValue::Text(text),
            ValueData::FullText(text) => FieldValue::FullText(text),
        }),
        ContentValue::Empty => FieldResult::Empty,
        ContentValue::Delayed { .. } => FieldResult::Delayed,
        ContentValue::OnDemand { .. } => FieldResult::OnDemand,
        ContentValue::NoSuchField => FieldResult::NoSuchField,
        ContentValue::FileError => FieldResult::FileError,
        ContentValue::NotSupported => FieldResult::NotSupported,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::tc::CRASH_LIMIT;
    use nohrs_tcbridge_proto::{ContentValue, ValueData};

    fn hello(proto_version: u16, token: &str, pid: u32) -> Event {
        Event::Hello {
            proto_version,
            token: token.into(),
            pid,
        }
    }

    #[test]
    fn a_greeting_is_admitted_only_when_everything_matches() {
        assert!(admit_hello(&hello(PROTO_VERSION, "tok", 42), "tok", 42).is_ok());
        assert!(admit_hello(&hello(PROTO_VERSION, "tok", 42), "other", 42).is_err());
        assert!(admit_hello(&hello(PROTO_VERSION, "tok", 42), "tok", 43).is_err());
        assert!(admit_hello(&hello(PROTO_VERSION + 1, "tok", 42), "tok", 42).is_err());
        assert!(admit_hello(&Event::Heartbeat, "tok", 42).is_err());
    }

    #[test]
    fn the_version_mismatch_says_what_to_do() {
        let other = PROTO_VERSION + 1;
        let error = admit_hello(&hello(other, "tok", 42), "tok", 42).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "the bridge speaks protocol version {other}, and this program {PROTO_VERSION}: \
                 the two do not match, so LumaFiles needs installing again"
            )
        );
    }

    #[test]
    fn a_pipe_name_names_this_process_the_plugin_and_nobody_else() {
        let first = pipe_name_for(Path::new(r"C:\Plugins\File Size.wdx64"));
        let again = pipe_name_for(Path::new(r"C:\Plugins\File Size.wdx64"));
        let prefix = format!(
            r"\\.\pipe\lumafiles-plugin-{}-file_size-",
            std::process::id()
        );
        assert!(first.starts_with(&prefix), "{first}");
        assert!(again.starts_with(&prefix), "{again}");
        assert_ne!(first, again);
        assert_eq!(first.len(), again.len());
    }

    #[test]
    fn tokens_do_not_repeat() {
        assert_eq!(new_token().len(), 32);
        assert_ne!(new_token(), new_token());
    }

    #[test]
    fn crashes_are_counted_inside_the_window_and_forgotten_after_re_enable() {
        let mut crashes = CrashLog::default();
        assert!(crashes.is_empty());
        for _ in 0..CRASH_LIMIT {
            crashes.record();
        }
        assert_eq!(crashes.count(), CRASH_LIMIT);
        assert!(crashes.last().is_some());
        crashes.clear();
        assert!(crashes.is_empty());
        assert!(crashes.last().is_none());
    }

    #[test]
    fn the_bridge_is_looked_up_beside_the_program_or_a_folder_up_from_deps() {
        assert_eq!(
            bridge_candidates(Path::new(r"C:\Apps\LumaFiles.exe")),
            vec![PathBuf::from(r"C:\Apps\luma-tcbridge.exe")]
        );
        assert_eq!(
            bridge_candidates(Path::new(
                r"D:\build\target\release\deps\LumaFiles-7f3a.exe"
            )),
            vec![
                PathBuf::from(r"D:\build\target\release\deps\luma-tcbridge.exe"),
                PathBuf::from(r"D:\build\target\release\luma-tcbridge.exe"),
            ]
        );
        // The folder has to be called "deps"; one called "debug" does not count.
        assert_eq!(
            bridge_candidates(Path::new(r"C:\Apps\debug\LumaFiles.exe")),
            vec![PathBuf::from(r"C:\Apps\debug\luma-tcbridge.exe")]
        );
    }

    #[test]
    fn a_bridge_given_by_hand_is_made_a_full_path() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            bridge_executable(Some(Path::new("tools"))).unwrap(),
            here.join("tools")
        );
    }

    #[test]
    fn only_a_path_that_is_text_can_be_sent() {
        assert_eq!(
            path_text(Path::new("notes.txt")),
            Ok("notes.txt".to_owned())
        );
        // A path is not always text: on Windows a name may hold a lone
        // surrogate, which is not any character.
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            let lone = OsString::from_wide(&[0xD800]);
            assert!(path_text(Path::new(&lone)).is_err());
        }
    }

    fn wire_field(name: &str, kind: WireKind, units: &str) -> Field {
        Field {
            index: 0,
            name: name.into(),
            kind,
            units: units.into(),
            flags: None,
            sort_order: None,
        }
    }

    #[test]
    fn fields_are_translated_keeping_units_and_choices_apart() {
        let size = field_def(&wire_field("size", WireKind::Numeric64, "bytes|kbytes"));
        assert_eq!(size.kind, FieldKind::Int64);
        assert_eq!(size.units, ["bytes", "kbytes"]);
        assert!(size.choices.is_empty());
        assert_eq!(size.sort_order, SortOrder::Ascending);

        let kind = field_def(&wire_field("kind", WireKind::MultipleChoice, "File|Folder"));
        assert_eq!(kind.kind, FieldKind::Choice);
        assert!(kind.units.is_empty());
        assert_eq!(kind.choices, ["File", "Folder"]);

        let text = field_def(&wire_field("note", WireKind::TextWide, ""));
        assert_eq!(text.kind, FieldKind::Text);
        assert!(text.units.is_empty());
        assert_eq!(
            field_def(&Field {
                sort_order: Some(WireSort::Descending),
                ..wire_field("down", WireKind::Numeric32, "")
            })
            .sort_order,
            SortOrder::Descending
        );
    }

    #[test]
    fn every_value_shape_crosses_over() {
        let value = |value: ValueData| match field_result(ContentValue::Value { value }) {
            FieldResult::Value(value) => value,
            other => panic!("{other:?}"),
        };
        assert_eq!(value(ValueData::Int32(1)), FieldValue::Int32(1));
        assert_eq!(value(ValueData::Int64(2)), FieldValue::Int64(2));
        assert_eq!(
            value(ValueData::Float {
                value: 0.5,
                text: None
            }),
            FieldValue::Float {
                value: 0.5,
                text: None
            }
        );
        assert_eq!(value(ValueData::Bool(true)), FieldValue::Bool(true));
        assert_eq!(value(ValueData::DateTime(7)), FieldValue::DateTime(7));
        assert_eq!(
            value(ValueData::Text("a".into())),
            FieldValue::Text("a".into())
        );
        assert_eq!(
            value(ValueData::FullText("a".into())),
            FieldValue::FullText("a".into())
        );
        for (wire, host) in [
            (ContentValue::Empty, FieldResult::Empty),
            (ContentValue::NoSuchField, FieldResult::NoSuchField),
            (ContentValue::FileError, FieldResult::FileError),
            (ContentValue::NotSupported, FieldResult::NotSupported),
        ] {
            assert_eq!(field_result(wire), host);
        }
        assert_eq!(
            field_result(ContentValue::Delayed { placeholder: None }),
            FieldResult::Delayed
        );
        assert_eq!(
            field_result(ContentValue::OnDemand { placeholder: None }),
            FieldResult::OnDemand
        );
    }

    #[test]
    fn refusals_keep_their_meaning() {
        assert_eq!(
            refused(nohrs_tcbridge_proto::BridgeError::NotFound("x".into())),
            PluginError::NotFound
        );
        for refusal in [
            nohrs_tcbridge_proto::BridgeError::AnsiOnly,
            nohrs_tcbridge_proto::BridgeError::NotAContentPlugin,
            nohrs_tcbridge_proto::BridgeError::NotLoaded,
        ] {
            let named = format!("{refusal:?}");
            assert!(matches!(refused(refusal), PluginError::Other(_)), "{named}");
        }
        assert_eq!(
            refused(nohrs_tcbridge_proto::BridgeError::Failed("boom".into())),
            PluginError::Other("boom".into())
        );
    }
}
