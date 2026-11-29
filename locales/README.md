# Translations

`translations.json` is the source of every interface text: one entry per key,
all nine languages.

```json
{
  "Abrir": {
    "pt": "Abrir",
    "en": "Open",
    "es": "Abrir",
    "fr": "Ouvrir",
    "de": "Öffnen",
    "it": "Apri",
    "ru": "Открыть",
    "ja": "開く",
    "zh": "打开"
  }
}
```

The Portuguese text **is** the key: it is what the code passes to `t!`, so a row
and its use cannot drift apart. Placeholders (`{name}`, `{n}`) must be spelled
the same in every language.

## Editing

1. Change or add rows in `translations.json`.
2. Regenerate the Rust tables the program compiles:

   ```powershell
   python scripts/i18n_generate.py
   ```

3. Validate the source:

   ```powershell
   python scripts/i18n_check.py --list
   ```

`scripts/i18n_generate.py --check` fails when the generated tables are stale;
the Rust test `the_json_source_holds_every_row_in_every_language` fails when the
tables and the JSON disagree, so a forgotten generation step is caught by
`cargo test` too.

Generated files (do not edit by hand):

- `crates/nohrs-core/src/i18n/strings.rs` — Portuguese, English, Spanish.
- `crates/nohrs-core/src/i18n/extra.rs` — French, German, Italian, Russian,
  Japanese, Chinese.

The runtime tables stay compiled in: a key used in code without a row is a
compile-time row the test suite rejects, not a runtime lookup that can miss.