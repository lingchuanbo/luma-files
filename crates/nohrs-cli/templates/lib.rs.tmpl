//! A line-count content plugin for LumaFiles — the Rust template written by
//! `noh plugin new`.
//!
//! It adds one column, `Lines`: the number of `\n` bytes in a text file. Use
//! `fields()` and `get()` below as the place to compute your own columns.
//! Keep field names stable once published — column sets and rename rules
//! refer to them by name — and change the display name through `i18n/*.toml`
//! rather than renaming a field.
//!
//! Build with `noh plugin build`, then try it with
//! `noh plugin test --file samples/hello.txt`.

// Generate the guest bindings from the WIT copied into `wit/` at scaffold
// time. For this world wit-bindgen emits:
//   * `exports::lumafiles::plugin::lifecycle` — the hooks every plugin exports
//   * `exports::lumafiles::plugin::content`   — the content-plugin interface
//   * `lumafiles::plugin::types`              — the shared host types
wit_bindgen::generate!({ path: "wit", world: "lumafiles:plugin/content-plugin" });

use exports::lumafiles::plugin::content::{
    self, FieldDef, FieldFlags, FieldKind, FieldValue, GetResult,
};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::types::{Blob, PluginError, WritableBlob};

/// The plugin type `export!` below hands to the host.
struct LineCount;

impl lifecycle::Guest for LineCount {
    /// Called once when the host loads the plugin. `config.language` is the
    /// UI language; `config.settings` is the JSON last passed to
    /// `apply_settings`, if any.
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    /// Called once when the host unloads the plugin. Drop caches here.
    fn shutdown() {}

    /// Return a JSON Schema for the settings UI (only `string`, `number`,
    /// `boolean` and `enum` are supported), or `None` for no settings.
    fn settings_schema() -> Option<String> {
        None
    }

    /// Receive the settings the user saved, as JSON matching `settings_schema`.
    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

impl content::Guest for LineCount {
    /// Which files this plugin is offered for, in the TC-style detect syntax
    /// (SDK guide §7). An empty string means every file. The manifest's
    /// `[content] detect` overrides this without a rebuild.
    fn detect_string() -> String {
        r#"EXT="TXT" | EXT="MD" | EXT="CSV" | EXT="LOG""#.into()
    }

    /// The columns this plugin provides. Field indices are positions in this
    /// list and must stay stable; add new fields at the end.
    fn fields() -> Vec<FieldDef> {
        vec![FieldDef {
            // Stable field name: columns and rename placeholders use it.
            name: "Lines".into(),
            kind: FieldKind::Int64,
            // Units the field supports (e.g. ["bytes", "KB"]); usually none.
            units: vec![],
            // Choice labels, only meaningful for `FieldKind::Choice`.
            choices: vec![],
            // Large files may take a while: the host asks quickly first
            // (`allow_slow == false`) and comes back with `true` for slow fields.
            flags: FieldFlags::SLOW,
            // Sort the column descending by default.
            sort_descending: true,
        }]
    }

    /// Compute one field's value for `file`.
    ///
    /// `field` indexes `fields()` and `unit` indexes that field's `units`.
    /// The host first calls this with `allow_slow == false` for the rows on
    /// screen; when the work would take more than about half a second return
    /// `GetResult::Slow` and the host asks again later with `allow_slow == true`.
    fn get(file: &Blob, field: u32, _unit: u32, allow_slow: bool) -> Result<GetResult, PluginError> {
        if field != 0 {
            return Ok(GetResult::Unsupported);
        }
        // First, quick round: big files are deferred to the slow round.
        if !allow_slow && file.size() > 1024 * 1024 {
            return Ok(GetResult::Slow);
        }

        // Read the file through the `blob` handle in 64 KiB chunks. The host
        // caps `read` at 4 MiB per call and never gives access to other files.
        let mut lines = 0i64;
        let mut offset = 0u64;
        while offset < file.size() {
            let chunk = file.read(offset, 64 * 1024)?;
            if chunk.is_empty() {
                break;
            }
            lines += chunk.iter().filter(|byte| **byte == b'\n').count() as i64;
            offset += chunk.len() as u64;
        }
        Ok(GetResult::Value(FieldValue::Int(lines)))
    }

    /// For `FieldKind::Fulltext` fields: return the next chunk of text
    /// starting at `offset`, or `None` when there is no more. Plain fields
    /// like `Lines` never use this.
    fn fulltext(_file: &Blob, _field: u32, _offset: u64) -> Result<Option<String>, PluginError> {
        Ok(None)
    }

    /// Write back an edited field. Editing needs `edit_fields = true` under
    /// `[permissions]` in `plugin.toml`; this plugin is read-only.
    fn set(
        _file: &WritableBlob,
        _field: u32,
        _unit: u32,
        _value: FieldValue,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    /// The user entered a new directory or refreshed: drop any per-directory
    /// cache you keep.
    fn dir_changed(_dir: String) {}
}

export!(LineCount);
