//! Watchdog test fixture: a content plugin that loops forever on demand.
//!
//! Built for `wasm32-wasip2` from the real WIT in `../../wit`; the compiled
//! artifact is checked in as `tests/fixtures/hang.wasm` (see
//! `tests/README.md` for the rebuild command).
//!
//! Fields:
//! * `0` `Loop`  — `get` and `fulltext` spin forever (the watchdog must stop
//!   them).
//! * `1` `Sleep` — `get` sleeps 40 ms and returns `"slept"` (a slow call that
//!   still completes under a longer timeout).
//! * `2` `Value` — `get` returns `"ok"` immediately.
//!
//! `dir_changed` also spins forever, so the watchdog is exercised on a second
//! entry point; `init` and `shutdown` behave normally.

wit_bindgen::generate!({
    path: "../../wit",
    world: "lumafiles:plugin/content-plugin",
});

use std::time::Duration;

use exports::lumafiles::plugin::content::{self, FieldDef, FieldFlags, FieldKind, FieldValue, GetResult};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::types::{Blob, PluginError, WritableBlob};

struct HangGuest;

const LOOP: u32 = 0;
const SLEEP: u32 = 1;
const VALUE: u32 = 2;

fn field(name: &str, kind: FieldKind) -> FieldDef {
    FieldDef {
        name: name.to_owned(),
        kind,
        units: vec![],
        choices: vec![],
        flags: FieldFlags::empty(),
        sort_descending: false,
    }
}

/// Spin at a wasm loop back-edge so the epoch watchdog can interrupt it.
fn hang() -> ! {
    loop {
        std::hint::spin_loop();
    }
}

impl lifecycle::Guest for HangGuest {
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    fn shutdown() {}

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

impl content::Guest for HangGuest {
    fn detect_string() -> String {
        r#"EXT="HANG""#.into()
    }

    fn fields() -> Vec<FieldDef> {
        vec![
            field("Loop", FieldKind::Text),
            field("Sleep", FieldKind::Text),
            field("Value", FieldKind::Text),
        ]
    }

    fn get(_file: &Blob, field: u32, _unit: u32, _allow_slow: bool) -> Result<GetResult, PluginError> {
        match field {
            LOOP => hang(),
            SLEEP => {
                std::thread::sleep(Duration::from_millis(40));
                Ok(GetResult::Value(FieldValue::Text("slept".into())))
            }
            VALUE => Ok(GetResult::Value(FieldValue::Text("ok".into()))),
            other => Err(PluginError::Other(format!("unknown field {other}"))),
        }
    }

    fn fulltext(_file: &Blob, field: u32, _offset: u64) -> Result<Option<String>, PluginError> {
        if field == LOOP {
            hang();
        }
        Ok(None)
    }

    fn set(
        _file: &WritableBlob,
        _field: u32,
        _unit: u32,
        _value: FieldValue,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn dir_changed(_dir: String) {
        hang();
    }
}

export!(HangGuest);
