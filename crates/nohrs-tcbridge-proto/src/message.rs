//! The messages: what the main program asks for and what the bridge answers.
//!
//! The types carry meaning, not Total Commander's numbers: the bridge translates
//! the SDK's constants into them on the way out, and the main program never
//! needs the header file. That keeps the one translation of `contplug.h` in the
//! bridge, where it can be checked against the original.

use serde::{Deserialize, Serialize};

/// A request from the main program: the JSON body of a `Request` frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", content = "args", rename_all = "snake_case")]
pub enum Request {
    /// Asks whether the bridge is up; answered with [`Payload::Pong`].
    Ping,
    /// Loads the content plugin at `dll` and tells it its settings belong beside
    /// `ini_name`. Answered with [`Payload::Loaded`].
    LoadContent {
        /// The plugin, an absolute path.
        dll: String,
        /// The settings file the plugin is pointed at.
        ini_name: String,
    },
    /// The plugin's fields, in the plugin's own order. Answered with
    /// [`Payload::Fields`].
    ContentFields,
    /// One value of one field of `file`. Answered with [`Payload::Value`].
    ContentValue {
        /// The file, an absolute path.
        file: String,
        /// The field, by its index in the answer to [`Request::ContentFields`].
        field: i32,
        /// The unit, an index into the field's units; for a full-text field, the
        /// byte offset to read from.
        unit: i32,
        /// Whether the call may take long. A plugin asked for a value quickly
        /// answers "delayed" for whatever is slow to compute.
        allow_slow: bool,
    },
    /// Asks the plugin to give up on a value it is still computing for `file`.
    /// Carried out at once, beside a value call still running.
    ContentStop {
        /// The file the running call is about.
        file: String,
    },
    /// Tells the plugin what the user just did. Answered with [`Payload::Done`].
    ContentState {
        /// What happened.
        state: ContentState,
        /// The current directory, or for a hint the file it is about.
        path: String,
    },
    /// Loads the viewer plugin at `dll` in the bridge's viewer window and
    /// tells it its settings belong beside `ini_name`. Answered with
    /// [`Payload::Loaded`]: the plugin's own detect string, when it exports
    /// one (an empty string means "every file").
    LoadViewer {
        /// The plugin, an absolute path.
        dll: String,
        /// The settings file the plugin is pointed at.
        ini_name: String,
    },
    /// Opens a top-level viewer window owned by the bridge and has the loaded
    /// viewer plugin show `file` in it (`ListLoadW`). Answered with
    /// [`Payload::ViewerOpened`] once the plugin has a window of its own.
    ViewerOpen {
        /// The file or folder to show, an absolute path.
        file: String,
        /// The window that owns the viewer, when there is one: the viewer then
        /// stays above it and is minimized with it.
        owner: Option<u64>,
        /// A combination of the SDK's `lcp_*` show flags.
        show_flags: i32,
    },
    /// Closes the viewer window [`Request::ViewerOpen`] opened. Answered with
    /// [`Payload::Done`]; a window that is already closed is not an error.
    ViewerClose,
    /// Lets the plugin unload cleanly, then ends the bridge. Answered with
    /// [`Payload::Done`].
    Unload,
}

/// What the user did, as far as a content plugin is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentState {
    /// A directory was entered, or re-read after a refresh.
    ReadNewDir,
    /// The user asked for a refresh.
    RefreshPressed,
    /// A tooltip is being shown for the file.
    ShowHint,
}

/// What the bridge answers a request: the JSON body of a `Response` frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Answer {
    /// The call went through.
    Ok {
        /// What it returned.
        value: Payload,
    },
    /// The call could not be carried out.
    Err {
        /// Why.
        error: BridgeError,
    },
}

/// The outcome of a call that went through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Payload {
    /// Answer to [`Request::Ping`].
    Pong,
    /// Answer to [`Event::Hello`]: the token matched and both speak the same
    /// [`PROTO_VERSION`](crate::PROTO_VERSION).
    Welcome,
    /// Answer to [`Request::LoadContent`]: the plugin's own detect string, when
    /// it exports one. An empty string means "every file".
    Loaded {
        /// `None` when the plugin has no `ContentGetDetectString`.
        detect: Option<String>,
    },
    /// Answer to [`Request::ContentFields`].
    Fields(Vec<Field>),
    /// Answer to [`Request::ContentValue`].
    Value(ContentValue),
    /// Answer to [`Request::ViewerOpen`]: the bridge-owned top-level window
    /// (its handle, `HWND` as an integer) and the title it was given.
    ViewerOpened {
        /// The viewer window's handle.
        window: u64,
        /// The title the window was created with.
        title: String,
    },
    /// Answer to a call that has nothing to return.
    Done,
}

/// Why a call could not be carried out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum BridgeError {
    /// The plugin file could not be loaded; the detail is the system's reason.
    NotFound(String),
    /// The file does not export what a content plugin must export.
    NotAContentPlugin,
    /// The file only exports the ANSI value function; only the Unicode one is called.
    AnsiOnly,
    /// The file does not export what a viewer plugin must export.
    NotAViewerPlugin,
    /// The file only exports the ANSI `ListLoad`; only the Unicode `ListLoadW` is called.
    ViewerAnsiOnly,
    /// A plugin call arrived before [`Request::LoadContent`].
    NotLoaded,
    /// The request itself does not make sense, such as a state this bridge does not know.
    BadRequest(String),
    /// Reading or writing failed.
    Io(String),
    /// The plugin answered with something the bridge cannot interpret.
    Failed(String),
}

/// One field a content plugin offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    /// The field's index, which later calls name it by.
    pub index: i32,
    /// Its name, as the plugin reports it.
    pub name: String,
    /// What kind of value it holds.
    pub kind: FieldKind,
    /// The units, or for a multiple-choice field its choices, separated by `|`
    /// as the plugin lists them. Empty when there are none.
    pub units: String,
    /// The plugin's flags for the field; `None` when it reports none.
    pub flags: Option<FieldFlags>,
    /// The order the plugin wants the field sorted in by default; `None` when it
    /// has no preference, which means ascending.
    pub sort_order: Option<SortOrder>,
}

/// The kinds of value a content plugin can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    /// A 32-bit signed integer.
    Numeric32,
    /// A 64-bit signed integer.
    Numeric64,
    /// A double.
    Floating,
    /// A calendar day.
    Date,
    /// A time of day.
    Time,
    /// True or false.
    Boolean,
    /// One of a fixed list of answers.
    MultipleChoice,
    /// A line of text.
    Text,
    /// Interpreted text to search in, not shown in columns.
    FullText,
    /// A timestamp.
    DateTime,
    /// A line of text the plugin returns as UTF-16.
    TextWide,
    /// Interpreted text to search in, returned as UTF-16.
    FullTextWide,
}

/// What a field's flags let the host do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FieldFlags {
    /// The plugin can change the field's value.
    pub edit: bool,
    /// The plugin has a dialog of its own for changing the value.
    pub field_edit: bool,
    /// The plugin takes the search text itself instead of being asked for values.
    pub field_search: bool,
    /// The field belongs in the search window only, not in columns or renaming.
    pub search_page_only: bool,
    /// What stands in for the field where the plugin cannot read the file, such
    /// as on an FTP server.
    pub substitute: Option<Substitute>,
}

/// What stands in for a field the plugin cannot compute for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Substitute {
    /// The file's size.
    Size,
    /// The file's size, handed to the plugin so it formats it itself.
    SizePassThrough,
    /// The file's date and time.
    DateTime,
    /// The file's date.
    Date,
    /// The file's time.
    Time,
    /// The file's attributes, as a number.
    Attributes,
    /// The file's attributes, spelled out as in a directory listing.
    AttributesText,
}

/// The order to sort a field in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    /// Smallest first, a to z.
    Ascending,
    /// Largest first, z to a.
    Descending,
}

/// What one call for one value came to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum ContentValue {
    /// The plugin answered with a value.
    Value {
        /// The value, with the type the plugin actually returned, which need not
        /// be the one the field was declared with.
        value: ValueData,
    },
    /// The field is valid for the plugin but this file has nothing in it.
    Empty,
    /// Computing this takes long; ask again allowing it to be slow. The plugin
    /// may have supplied a text to show meanwhile.
    Delayed {
        /// What to show until the real value arrives.
        placeholder: Option<String>,
    },
    /// Computing this takes very long; ask again only when the user asks for it.
    OnDemand {
        /// What to show until then.
        placeholder: Option<String>,
    },
    /// No field has that index.
    NoSuchField,
    /// The file could not be read.
    FileError,
    /// The plugin cannot give values at all.
    NotSupported,
}

/// A value with the type its plugin returned it in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ValueData {
    /// A 32-bit signed integer.
    Int32(i32),
    /// A 64-bit signed integer.
    Int64(i64),
    /// A double, with the text the plugin wants shown in its place when it has
    /// one.
    Float {
        /// The number, for sorting and searching.
        value: f64,
        /// How the plugin would spell it; sorted by `value` either way.
        text: Option<String>,
    },
    /// A calendar day.
    Date {
        /// The year.
        year: u16,
        /// The month, 1 to 12.
        month: u16,
        /// The day, 1 to 31.
        day: u16,
    },
    /// A time of day.
    Time {
        /// 0 to 23.
        hour: u16,
        /// 0 to 59.
        minute: u16,
        /// 0 to 59.
        second: u16,
    },
    /// True or false.
    Bool(bool),
    /// A Windows file time: 100-nanosecond ticks since 1601-01-01, UTC.
    DateTime(u64),
    /// A line of text, or one of a multiple-choice field's choices.
    Text(String),
    /// A block of interpreted text, for searching.
    FullText(String),
}

/// A notice the bridge sends on its own: the JSON body of an `Event` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The first frame of a connection: who the bridge is and the one-time
    /// token it was started with.
    Hello {
        /// The protocol this bridge speaks.
        proto_version: u16,
        /// The token passed on the bridge's command line.
        token: String,
        /// The bridge's process id.
        pid: u32,
    },
    /// Sent between calls by the thread that runs them, so a bridge stuck inside
    /// a plugin stops sending it.
    Heartbeat,
    /// Something the bridge wants written to the log.
    Log {
        /// How serious.
        level: Level,
        /// The line.
        message: String,
    },
}

/// How serious a logged line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// For the record.
    Info,
    /// Something went wrong that the call survived.
    Warn,
    /// Something failed.
    Error,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{Frame, FrameKind};

    fn wire<T: Serialize>(value: &T) -> String {
        String::from_utf8(Frame::from_json(FrameKind::Request, 1, value).unwrap().json).unwrap()
    }

    #[test]
    fn the_wire_format_is_tagged_and_snake_case() {
        assert_eq!(
            wire(&Request::ContentValue {
                file: "C:\\a.txt".into(),
                field: 3,
                unit: 0,
                allow_slow: false,
            }),
            r#"{"call":"content_value","args":{"file":"C:\\a.txt","field":3,"unit":0,"allow_slow":false}}"#
        );
        assert_eq!(
            wire(&Answer::Err {
                error: BridgeError::AnsiOnly
            }),
            r#"{"result":"err","error":{"reason":"ansi_only"}}"#
        );
        assert_eq!(
            wire(&Event::Hello {
                proto_version: 1,
                token: "abc".into(),
                pid: 42
            }),
            r#"{"event":"hello","proto_version":1,"token":"abc","pid":42}"#
        );
    }

    #[test]
    fn every_request_goes_through_the_frame_body() {
        let requests = [
            Request::Ping,
            Request::LoadContent {
                dll: "C:\\p\\a.wdx64".into(),
                ini_name: "C:\\cfg\\wincmd.ini".into(),
            },
            Request::ContentFields,
            Request::ContentValue {
                file: "f".into(),
                field: 0,
                unit: -1,
                allow_slow: true,
            },
            Request::ContentStop { file: "f".into() },
            Request::ContentState {
                state: ContentState::ShowHint,
                path: "C:\\dir".into(),
            },
            Request::LoadViewer {
                dll: "C:\\p\\a.wlx64".into(),
                ini_name: "C:\\cfg\\wincmd.ini".into(),
            },
            Request::ViewerOpen {
                file: "C:\\dir".into(),
                owner: Some(42),
                show_flags: 2 | 32 | 64,
            },
            Request::ViewerClose,
            Request::Unload,
        ];
        for request in requests {
            let frame = Frame::from_json(FrameKind::Request, 5, &request).unwrap();
            assert_eq!(frame.id, 5);
            assert_eq!(frame.kind, FrameKind::Request);
            let back: Request = frame.body().unwrap();
            assert_eq!(back, request);
        }
    }

    #[test]
    fn a_value_travels_with_its_type() {
        let values = [
            ValueData::Int32(-5),
            ValueData::Int64(i64::MIN),
            ValueData::Float {
                value: 0.5,
                text: Some("1/2".into()),
            },
            ValueData::Date {
                year: 2020,
                month: 1,
                day: 2,
            },
            ValueData::Time {
                hour: 3,
                minute: 4,
                second: 5,
            },
            ValueData::Bool(true),
            ValueData::DateTime(132_000_000_000_000_000),
            ValueData::Text("名称".into()),
            ValueData::FullText(String::new()),
        ];
        for value in values {
            let message = Payload::Value(ContentValue::Value {
                value: value.clone(),
            });
            let frame =
                Frame::from_json(FrameKind::Response, 1, &Answer::Ok { value: message }).unwrap();
            assert_eq!(
                frame.body::<Answer>().unwrap(),
                Answer::Ok {
                    value: Payload::Value(ContentValue::Value { value })
                }
            );
        }
        assert_eq!(
            wire(&ContentValue::Delayed {
                placeholder: Some("…".into())
            }),
            r#"{"state":"delayed","detail":{"placeholder":"…"}}"#
        );
        assert_eq!(wire(&ContentValue::Empty), r#"{"state":"empty"}"#);
    }

    #[test]
    fn a_field_carries_its_flags_and_sort_order() {
        let field = Field {
            index: 4,
            name: "Comment".into(),
            kind: FieldKind::Text,
            units: String::new(),
            flags: Some(FieldFlags {
                edit: true,
                field_edit: true,
                field_search: false,
                search_page_only: false,
                substitute: Some(Substitute::SizePassThrough),
            }),
            sort_order: Some(SortOrder::Descending),
        };
        assert_eq!(
            wire(&field),
            r#"{"index":4,"name":"Comment","kind":"text","units":"","flags":{"edit":true,"field_edit":true,"field_search":false,"search_page_only":false,"substitute":"size_pass_through"},"sort_order":"descending"}"#
        );
    }

    #[test]
    fn a_state_this_build_does_not_know_is_refused_rather_than_guessed() {
        let unknown = r#"{"call":"content_state","args":{"state":"something_new","path":"C:\\"}}"#;
        assert!(serde_json::from_str::<Request>(unknown).is_err());
        assert!(serde_json::from_str::<Event>(r#"{"event":"exiting"}"#).is_err());
    }
}
