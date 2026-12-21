//! Host-side value types mirroring the `content` interface of
//! `lumafiles:plugin@0.2.0`.

use std::fmt;

/// The type of a content field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WasmFieldKind {
    /// A 32-bit signed integer. Carried as [`WasmFieldValue::Int`] on the wire.
    Int32,
    /// A 64-bit signed integer.
    Int64,
    /// A floating-point number.
    Float,
    /// A calendar date.
    Date,
    /// A wall-clock time of day.
    Time,
    /// A UTC date and time.
    DateTime,
    /// A boolean.
    Boolean,
    /// One of the labels in [`WasmFieldDef::choices`].
    Choice,
    /// A short piece of text.
    Text,
    /// A long text, read in chunks through `fulltext`.
    FullText,
}

impl WasmFieldKind {
    /// The WIT / manifest spelling of this kind (`"int32"`, `"int64"`,
    /// `"float"`, `"date"`, `"time"`, `"datetime"`, `"boolean"`, `"choice"`,
    /// `"text"`, `"fulltext"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::Float => "float",
            Self::Date => "date",
            Self::Time => "time",
            Self::DateTime => "datetime",
            Self::Boolean => "boolean",
            Self::Choice => "choice",
            Self::Text => "text",
            Self::FullText => "fulltext",
        }
    }
}

impl fmt::Display for WasmFieldKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Behaviour flags of a content field. All three default to `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct WasmFieldFlags {
    /// The value may be changed through [`crate::ContentPlugin::set`]
    /// (requires the `edit_fields` permission).
    pub editable: bool,
    /// Computing the value may be slow; the host first asks with
    /// `allow_slow = false`.
    pub slow: bool,
    /// Compute only when the user explicitly requests it.
    pub on_demand: bool,
}

impl WasmFieldFlags {
    /// `true` when none of the flags is set.
    pub const fn is_empty(self) -> bool {
        !self.editable && !self.slow && !self.on_demand
    }
}

/// One content field declared by a plugin.
///
/// Field indices used by [`crate::ContentPlugin::get`] and friends are
/// positions in the list returned by [`crate::ContentPlugin::fields`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmFieldDef {
    /// Stable field name referenced by column definitions and rename
    /// placeholders.
    pub name: String,
    /// The kind of value this field produces.
    pub kind: WasmFieldKind,
    /// Unit labels supported by this field (e.g. `["seconds", "minutes"]`),
    /// empty when the field has no units.
    pub units: Vec<String>,
    /// Labels for [`WasmFieldKind::Choice`] values; the value's `u32` indexes
    /// this list.
    pub choices: Vec<String>,
    /// Behaviour flags.
    pub flags: WasmFieldFlags,
    /// Whether the column sorts descending by default.
    pub sort_descending: bool,
}

impl WasmFieldDef {
    /// The label of the unit at `index`, if this field declares one.
    pub fn unit(&self, index: u32) -> Option<&str> {
        self.units.get(index as usize).map(String::as_str)
    }

    /// The label of the choice at `index`, if this field declares one.
    pub fn choice(&self, index: u32) -> Option<&str> {
        self.choices.get(index as usize).map(String::as_str)
    }
}

/// A value produced by a content plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum WasmFieldValue {
    /// An integer value; used for both `int32` and `int64` fields.
    Int(i64),
    /// A floating-point value.
    Float(f64),
    /// A boolean value.
    Boolean(bool),
    /// A text value.
    Text(String),
    /// A calendar date.
    Date {
        /// Full year (e.g. 2026).
        year: u16,
        /// Month, 1 through 12.
        month: u8,
        /// Day of the month, 1 through 31.
        day: u8,
    },
    /// A wall-clock time of day.
    Time {
        /// Hour, 0 through 23.
        hour: u8,
        /// Minute, 0 through 59.
        minute: u8,
        /// Second, 0 through 59.
        second: u8,
    },
    /// A UTC instant as seconds since the Unix epoch plus a nanosecond
    /// fraction.
    DateTime {
        /// Seconds since 1970-01-01T00:00:00Z.
        seconds: i64,
        /// Nanosecond fraction, 0 through 999,999,999.
        nanoseconds: u32,
    },
    /// An index into [`WasmFieldDef::choices`].
    Choice(u32),
}

impl fmt::Display for WasmFieldValue {
    /// Formats a value for display in the CLI and logs:
    ///
    /// * integers and floats with their natural Rust formatting,
    /// * booleans as `true` / `false`,
    /// * text as-is,
    /// * dates as `YYYY-MM-DD`, times as `HH:MM:SS`,
    /// * datetimes as UTC `YYYY-MM-DDTHH:MM:SSZ` (fractional seconds are
    ///   appended when `nanoseconds` is non-zero),
    /// * choices as their numeric index (use [`WasmFieldDef::choice`] to map
    ///   it to a label).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value}"),
            Self::Boolean(value) => write!(f, "{value}"),
            Self::Text(value) => f.write_str(value),
            Self::Date { year, month, day } => write!(f, "{year:04}-{month:02}-{day:02}"),
            Self::Time {
                hour,
                minute,
                second,
            } => write!(f, "{hour:02}:{minute:02}:{second:02}"),
            Self::DateTime {
                seconds,
                nanoseconds,
            } => {
                let (year, month, day, hour, minute, second) = utc_from_unix(*seconds);
                write!(
                    f,
                    "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
                )?;
                let fraction = *nanoseconds % 1_000_000_000;
                if fraction != 0 {
                    let mut digits = format!("{fraction:09}");
                    while digits.ends_with('0') {
                        digits.pop();
                    }
                    write!(f, ".{digits}")?;
                }
                f.write_str("Z")
            }
            Self::Choice(index) => write!(f, "{index}"),
        }
    }
}

/// The answer to [`crate::ContentPlugin::get`].
#[derive(Debug, Clone, PartialEq)]
pub enum WasmFieldResult {
    /// The field value.
    Value(WasmFieldValue),
    /// The file does not have this field.
    Empty,
    /// Computing now would be slow; ask again with `allow_slow = true`.
    Slow,
    /// Only compute when the user explicitly asks for it.
    OnDemand,
    /// The file type is not supported for this field.
    Unsupported,
}

/// Split Unix seconds into a UTC civil date and time of day.
///
/// Uses the proleptic Gregorian calendar (Howard Hinnant's
/// `civil_from_days`), so dates before 1970 and far future dates work too.
fn utc_from_unix(seconds: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = seconds.div_euclid(86_400);
    let secs_of_day = seconds.rem_euclid(86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_render_wit_names() {
        assert_eq!(WasmFieldKind::Int32.as_str(), "int32");
        assert_eq!(WasmFieldKind::Int64.to_string(), "int64");
        assert_eq!(WasmFieldKind::FullText.to_string(), "fulltext");
        assert_eq!(WasmFieldKind::DateTime.to_string(), "datetime");
    }

    #[test]
    fn flags_default_to_empty() {
        let flags = WasmFieldFlags::default();
        assert!(flags.is_empty());
        assert!(!flags.editable && !flags.slow && !flags.on_demand);
        assert!(
            !WasmFieldFlags {
                slow: true,
                ..flags
            }
            .is_empty()
        );
    }

    #[test]
    fn values_display_readably() {
        assert_eq!(WasmFieldValue::Int(-42).to_string(), "-42");
        assert_eq!(WasmFieldValue::Float(1.5).to_string(), "1.5");
        assert_eq!(WasmFieldValue::Boolean(true).to_string(), "true");
        assert_eq!(WasmFieldValue::Text("hi".into()).to_string(), "hi");
        assert_eq!(
            WasmFieldValue::Date {
                year: 2026,
                month: 3,
                day: 7
            }
            .to_string(),
            "2026-03-07"
        );
        assert_eq!(
            WasmFieldValue::Time {
                hour: 9,
                minute: 5,
                second: 1
            }
            .to_string(),
            "09:05:01"
        );
        assert_eq!(WasmFieldValue::Choice(2).to_string(), "2");
    }

    #[test]
    fn datetimes_display_as_utc() {
        let value = WasmFieldValue::DateTime {
            seconds: 0,
            nanoseconds: 0,
        };
        assert_eq!(value.to_string(), "1970-01-01T00:00:00Z");

        let value = WasmFieldValue::DateTime {
            seconds: 1_772_729_123,
            nanoseconds: 0,
        };
        // 2026-03-05T16:45:23Z
        assert_eq!(value.to_string(), "2026-03-05T16:45:23Z");

        let value = WasmFieldValue::DateTime {
            seconds: 1_772_729_123,
            nanoseconds: 500_000_000,
        };
        assert_eq!(value.to_string(), "2026-03-05T16:45:23.5Z");

        let value = WasmFieldValue::DateTime {
            seconds: -1,
            nanoseconds: 999_999_999,
        };
        assert_eq!(value.to_string(), "1969-12-31T23:59:59.999999999Z");
    }

    #[test]
    fn field_def_exposes_units_and_choices() {
        let def = WasmFieldDef {
            name: "Duration".into(),
            kind: WasmFieldKind::Int64,
            units: vec!["seconds".into(), "minutes".into()],
            choices: vec!["a".into()],
            flags: WasmFieldFlags {
                slow: true,
                ..WasmFieldFlags::default()
            },
            sort_descending: true,
        };
        assert_eq!(def.unit(1), Some("minutes"));
        assert_eq!(def.unit(2), None);
        assert_eq!(def.choice(0), Some("a"));
        assert_eq!(def.choice(1), None);
    }
}
