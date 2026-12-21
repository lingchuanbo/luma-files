//! Test-fixture content plugin for `nohrs-plugin-host`.
//!
//! Built for `wasm32-wasip2` with wit-bindgen 0.57.1 from the real WIT in
//! `crates/nohrs-plugin-host/wit/lumafiles-plugin.wit`. The compiled artifact
//! is checked in as `tests/fixtures/content_guest.wasm`; see `tests/README.md`
//! for the rebuild command.
//!
//! The guest exercises every host import and every `get-result` / field-value
//! kind that the host supports, so the integration tests can assert the exact
//! wire values.

wit_bindgen::generate!({
    path: "../../wit",
    world: "lumafiles:plugin/content-plugin",
});

use std::sync::Mutex;

use exports::lumafiles::plugin::content::{
    self, FieldDef, FieldFlags, FieldKind, FieldValue, GetResult,
};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::host::{self, Level, Prompt, Question};
use lumafiles::plugin::types::{Blob, PluginError, Timestamp, WritableBlob};

/// Directory most recently passed to `content::dir-changed`.
static LAST_DIR: Mutex<String> = Mutex::new(String::new());

struct ContentGuest;

const LINES: u32 = 0;
const NAME: u32 = 1;
const SIZE: u32 = 2;
const RATIO: u32 = 3;
const ENABLED: u32 = 4;
const DATE: u32 = 5;
const TIME: u32 = 6;
const TIMESTAMP: u32 = 7;
const CHOICE: u32 = 8;
const FULLTEXT: u32 = 9;
const EMPTY: u32 = 10;
const ON_DEMAND: u32 = 11;
const UNSUPPORTED: u32 = 12;
const LAZY: u32 = 13;
const ENV: u32 = 14;
const FAIL: u32 = 15;
const READ_LEN: u32 = 16;
const TAIL: u32 = 17;
const DIR: u32 = 18;
const UNIT: u32 = 19;
const TRAP: u32 = 20;

fn plain(name: &str, kind: FieldKind) -> FieldDef {
    FieldDef {
        name: name.to_owned(),
        kind,
        units: vec![],
        choices: vec![],
        flags: FieldFlags::empty(),
        sort_descending: false,
    }
}

impl lifecycle::Guest for ContentGuest {
    fn init(config: PluginConfig) -> Result<(), String> {
        if config.api_version != "0.2.0" {
            return Err(format!("unexpected api version {:?}", config.api_version));
        }
        if config.language != "en" && config.language != "zh" {
            return Err(format!("unexpected language {:?}", config.language));
        }
        let language = host::language();
        let dark = host::dark_mode();
        host::log(
            Level::Info,
            &format!("init language={language} dark={dark} settings={:?}", config.settings),
        );
        host::log(Level::Trace, "trace from guest");
        host::log(Level::Debug, "debug from guest");
        host::log(Level::Warn, "warn from guest");
        host::log(Level::Error, "error from guest");
        host::notify("fixture guest ready");

        // Key-value round trip: old state must not leak between runs.
        host::kv_delete("greeting");
        if host::kv_get("greeting").is_some() {
            return Err("kv-delete did not remove the key".into());
        }
        host::kv_set("greeting", b"hello kv");
        match host::kv_get("greeting") {
            Some(value) if value == b"hello kv" => {}
            other => return Err(format!("kv round trip failed: {other:?}")),
        }

        // Content plugins must get the safe defaults for secrets and prompts.
        if host::secret_get("token").is_some() {
            return Err("secret-get must return none".into());
        }
        match host::secret_set("token", "do-not-store") {
            Err(PluginError::NotSupported) => {}
            other => return Err(format!("secret-set must return not-supported: {other:?}")),
        }
        host::secret_delete("token");
        let prompt = Prompt {
            title: "Title".into(),
            message: "Message".into(),
            default_value: "default".into(),
        };
        if host::ask(&Question::Text(prompt.clone())).is_some()
            || host::ask(&Question::Password(prompt.clone())).is_some()
            || host::ask(&Question::Confirm(prompt.clone())).is_some()
            || host::ask(&Question::ChooseFolder(prompt)).is_some()
        {
            return Err("ask must return none".into());
        }

        *LAST_DIR.lock().map_err(|_| "dir lock poisoned")? = String::new();
        Ok(())
    }

    fn shutdown() {
        // A marker the host tests can read from data_dir/kv/ to prove that
        // shutdown ran (including when it was triggered by Drop).
        host::kv_set("shutdown", b"yes");
        host::log(Level::Info, "shutdown");
    }

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

impl content::Guest for ContentGuest {
    fn detect_string() -> String {
        r#"EXT="TXT" | EXT="LOG""#.into()
    }

    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef {
                name: "Lines".into(),
                kind: FieldKind::Int64,
                units: vec!["lines".into()],
                choices: vec![],
                flags: FieldFlags::SLOW,
                sort_descending: true,
            },
            plain("Name", FieldKind::Text),
            plain("Size", FieldKind::Int64),
            plain("Ratio", FieldKind::Float),
            plain("Enabled", FieldKind::Boolean),
            plain("Date", FieldKind::Date),
            plain("Time", FieldKind::Time),
            plain("Timestamp", FieldKind::Datetime),
            FieldDef {
                name: "Choice".into(),
                kind: FieldKind::Choice,
                units: vec![],
                choices: vec!["alpha".into(), "beta".into(), "gamma".into()],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            plain("FullText", FieldKind::Fulltext),
            plain("Empty", FieldKind::Text),
            FieldDef {
                name: "Lazy".into(),
                kind: FieldKind::Int64,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::ON_DEMAND,
                sort_descending: false,
            },
            plain("Unsupported", FieldKind::Text),
            FieldDef {
                name: "SlowValue".into(),
                kind: FieldKind::Int64,
                units: vec![],
                choices: vec![],
                flags: FieldFlags::SLOW,
                sort_descending: false,
            },
            plain("Env", FieldKind::Text),
            plain("Failure", FieldKind::Text),
            plain("ReadLen", FieldKind::Int64),
            plain("Tail", FieldKind::Int64),
            plain("Dir", FieldKind::Text),
            FieldDef {
                name: "Unit".into(),
                kind: FieldKind::Int32,
                units: vec!["bytes".into(), "kilobytes".into()],
                choices: vec![],
                flags: FieldFlags::empty(),
                sort_descending: false,
            },
            plain("Trap", FieldKind::Text),
        ]
    }

    fn get(file: &Blob, field: u32, unit: u32, allow_slow: bool) -> Result<GetResult, PluginError> {
        match field {
            LINES => {
                if !allow_slow {
                    return Ok(GetResult::Slow);
                }
                let size = file.size();
                let mut lines = 0i64;
                let mut offset = 0u64;
                // Deliberately small chunks so offset handling is exercised.
                while offset < size {
                    let chunk = file.read(offset, 5)?;
                    if chunk.is_empty() {
                        break;
                    }
                    lines += chunk.iter().filter(|byte| **byte == b'\n').count() as i64;
                    offset += chunk.len() as u64;
                }
                Ok(GetResult::Value(FieldValue::Int(lines)))
            }
            NAME => Ok(GetResult::Value(FieldValue::Text(file.name()))),
            SIZE => Ok(GetResult::Value(FieldValue::Int(file.size() as i64))),
            RATIO => Ok(GetResult::Value(FieldValue::Float(1.5))),
            ENABLED => Ok(GetResult::Value(FieldValue::Boolean(true))),
            DATE => Ok(GetResult::Value(FieldValue::Date(content::Date {
                year: 2026,
                month: 3,
                day: 7,
            }))),
            TIME => Ok(GetResult::Value(FieldValue::Time(content::Time {
                hour: 9,
                minute: 5,
                second: 1,
            }))),
            TIMESTAMP => Ok(GetResult::Value(FieldValue::Datetime(Timestamp {
                seconds: 1_772_729_123,
                nanoseconds: 500_000_000,
            }))),
            CHOICE => Ok(GetResult::Value(FieldValue::Choice(1))),
            FULLTEXT => Ok(GetResult::Value(FieldValue::Text("see fulltext".into()))),
            EMPTY => Ok(GetResult::Empty),
            ON_DEMAND => Ok(GetResult::OnDemand),
            UNSUPPORTED => Ok(GetResult::Unsupported),
            LAZY => {
                if allow_slow {
                    Ok(GetResult::Value(FieldValue::Int(42)))
                } else {
                    Ok(GetResult::Slow)
                }
            }
            ENV => Ok(GetResult::Value(FieldValue::Text(format!(
                "{}|{}",
                host::language(),
                if host::dark_mode() { "dark" } else { "light" }
            )))),
            FAIL => Err(PluginError::Io("simulated io failure".into())),
            READ_LEN => {
                // The host caps a single read at 4 MiB even if asked for more.
                let chunk = file.read(0, 10_000_000)?;
                Ok(GetResult::Value(FieldValue::Int(chunk.len() as i64)))
            }
            TAIL => {
                // Reading at (or past) EOF returns an empty list, not an error.
                let at_end = file.read(file.size(), 8)?;
                let past_end = file.read(file.size() + 100, 8)?;
                Ok(GetResult::Value(FieldValue::Int(
                    at_end.len() as i64 + past_end.len() as i64,
                )))
            }
            DIR => {
                let dir = LAST_DIR
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default();
                Ok(GetResult::Value(FieldValue::Text(dir)))
            }
            UNIT => Ok(GetResult::Value(FieldValue::Int(i64::from(unit)))),
            TRAP => panic!("intentional fixture trap in content::get"),
            other => Err(PluginError::Other(format!("unknown field {other}"))),
        }
    }

    fn fulltext(_file: &Blob, field: u32, offset: u64) -> Result<Option<String>, PluginError> {
        if field != FULLTEXT {
            return Ok(None);
        }
        match offset {
            0 => Ok(Some("hello ".into())),
            6 => Ok(Some("world".into())),
            _ => Ok(None),
        }
    }

    fn set(
        _file: &WritableBlob,
        _field: u32,
        _unit: u32,
        _value: FieldValue,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn dir_changed(dir: String) {
        host::log(Level::Debug, &format!("dir-changed {dir}"));
        if let Ok(mut guard) = LAST_DIR.lock() {
            *guard = dir;
        }
    }
}

export!(ContentGuest);
