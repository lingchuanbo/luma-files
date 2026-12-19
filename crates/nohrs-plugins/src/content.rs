//! What a plugin that adds columns to the file list has to offer (design
//! document §3.4).
//!
//! The types follow Total Commander's content plugin interface closely, since
//! that is where real plugins come from, but they carry meaning rather than
//! the SDK's numbers: a WASM plugin will produce the same values without ever
//! having heard of `ft_stringw`.

use std::path::Path;
use std::sync::Arc;

use crate::PluginError;

/// A plugin that gives fields for files.
///
/// Every method is synchronous and blocking, some for as long as 30 seconds,
/// and must be called from a background thread.
pub trait ContentProvider: Send + Sync {
    /// The plugin's own test for which files it is for, in Total Commander's
    /// detect-string syntax, or `None` when it leaves that to the host. An
    /// empty string means every file.
    fn detect_string(&self) -> Option<String>;

    /// The fields the plugin offers, in its own order. Asked of the plugin
    /// once per bridge; asked for again only after the bridge has restarted.
    fn fields(&self) -> Result<Arc<[FieldDef]>, PluginError>;

    /// One value of one field of `file`. With `allow_slow` false the plugin is
    /// asked to answer quickly and to say [`FieldResult::Delayed`] for
    /// anything that takes long.
    fn value(&self, file: &Path, field: u16, unit: u16, allow_slow: bool) -> FieldResult;

    /// Tells the plugin to give up on a value it is still computing for
    /// `file`. Goes through while a value call is running.
    fn stop(&self, file: &Path);

    /// Tells the plugin what the user just did: entered a directory, asked
    /// for a refresh, or is being shown a tooltip for a file. Plugins use it
    /// to drop caches they no longer need.
    fn state(&self, event: ContentState, path: &Path);

    /// The order the plugin wants `field` sorted in by default.
    fn default_sort(&self, field: u16) -> SortOrder;
}

/// One field a plugin offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    /// Its name, as the plugin gives it.
    pub name: String,
    /// What kind of value it holds.
    pub kind: FieldKind,
    /// The units the value can be asked in, such as bytes and kbytes.
    pub units: Vec<String>,
    /// For a choice field, the answers there are.
    pub choices: Vec<String>,
    /// What the host may do with the field.
    pub flags: FieldFlags,
    /// The order the plugin wants the field sorted in by default.
    pub sort_order: SortOrder,
}

/// The kinds of value a field can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldKind {
    /// A 32-bit signed integer.
    Int32,
    /// A 64-bit signed integer.
    Int64,
    /// A double.
    Float,
    /// A calendar day.
    Date,
    /// A time of day.
    Time,
    /// A moment, as a Windows file time.
    DateTime,
    /// True or false.
    Bool,
    /// One of a fixed list of answers, listed in [`FieldDef::choices`].
    Choice,
    /// A line of text.
    Text,
    /// Interpreted text to search in; not shown in columns.
    FullText,
}

/// What a field's flags let the host do with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FieldFlags {
    /// The plugin can change the field's value.
    pub edit: bool,
    /// The plugin has a dialog of its own for changing the value.
    pub field_edit: bool,
    /// The plugin takes the search text itself instead of being asked for values.
    pub field_search: bool,
    /// The field belongs in the search window only, not in columns or renaming.
    pub search_page_only: bool,
    /// What stands in for the field where the plugin cannot read the file,
    /// such as on an FTP server.
    pub substitute: Option<Substitute>,
}

/// What stands in for a field the plugin cannot compute for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// Smallest first, a to z.
    #[default]
    Ascending,
    /// Largest first, z to a.
    Descending,
}

/// What one call for one value came to.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldResult {
    /// The plugin answered with a value.
    Value(FieldValue),
    /// The field is valid for the plugin, but this file has nothing in it.
    Empty,
    /// Computing this takes long: ask again with `allow_slow` true.
    Delayed,
    /// Computing this takes very long: ask again only when the user asks for it.
    OnDemand,
    /// The plugin has no field with that index.
    NoSuchField,
    /// The file could not be read.
    FileError,
    /// The plugin cannot give values at all.
    NotSupported,
    /// The call itself failed.
    Err(PluginError),
}

/// A value, with the type the plugin actually returned it in — which need not
/// be the one the field was declared with.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// A 32-bit signed integer.
    Int32(i32),
    /// A 64-bit signed integer.
    Int64(i64),
    /// A double, with the text the plugin wants shown in its place when it has
    /// one.
    Float {
        /// The number, for sorting and searching.
        value: f64,
        /// How the plugin would spell it.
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
    /// A line of text, or one of a choice field's answers.
    Text(String),
    /// A block of interpreted text, for searching.
    FullText(String),
}

/// What the user did, as far as a content plugin is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentState {
    /// A directory was entered, or re-read after a refresh.
    ReadNewDir,
    /// The user asked for a refresh.
    RefreshPressed,
    /// A tooltip is being shown for the file.
    ShowHint,
}
