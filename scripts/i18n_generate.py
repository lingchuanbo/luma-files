#!/usr/bin/env python3
"""The translation pipeline: JSON is the source, the Rust tables are generated.

    python scripts/i18n_generate.py            # locales/translations.json -> strings.rs, extra.rs
    python scripts/i18n_generate.py --check    # fail when the Rust tables are stale
    python scripts/i18n_generate.py --to-json  # one-off: rewrite the JSON from the Rust tables

`locales/translations.json` holds every text once, keyed by the Portuguese text
that the code passes to `t!`:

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
      },
      ...
    }

The generated tables are what the program compiles (`nohrs-core/src/i18n/`), so
a missing translation is still a compile-time row, not a runtime lookup; the
JSON is only the thing translators and the scripts edit. `scripts/i18n_check.py`
validates the JSON itself.
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys
import tempfile

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
I18N = ROOT / "crates" / "nohrs-core" / "src" / "i18n"
STRINGS = I18N / "strings.rs"
EXTRA = I18N / "extra.rs"
JSON_FILE = ROOT / "locales" / "translations.json"

LANGUAGES = ["pt", "en", "es", "fr", "de", "it", "ru", "ja", "zh"]
# What extra.rs holds, in its column order.
EXTRA_LANGUAGES = ["fr", "de", "it", "ru", "ja", "zh"]


def read(path):
    return path.read_text(encoding="utf-8")


def rust_string(value):
    escaped = (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\r", "\\r")
        .replace("\t", "\\t")
    )
    return f'"{escaped}"'


def format_source(source):
    """rustfmt's own layout, so generating never makes `cargo fmt` disagree."""
    with tempfile.NamedTemporaryFile(
        "w", suffix=".rs", delete=False, encoding="utf-8", newline="\n"
    ) as handle:
        handle.write(source)
        path = pathlib.Path(handle.name)
    try:
        try:
            subprocess.run(
                ["rustfmt", "--edition", "2024", str(path)],
                check=True,
                capture_output=True,
            )
        except FileNotFoundError:
            raise SystemExit("rustfmt is needed to lay the generated tables out")
        except subprocess.CalledProcessError as error:
            raise SystemExit(f"rustfmt failed: {error.stderr.decode(errors='replace')}")
        return path.read_text(encoding="utf-8")
    finally:
        path.unlink(missing_ok=True)


def rows(text):
    """Yields the string literals of every `    ( ... ),` row, in order."""
    for start in re.finditer(r"^    \(", text, re.M):
        index = start.start()
        depth = 0
        in_string = False
        escaped = False
        opening = 0
        values = []
        while index < len(text):
            character = text[index]
            if in_string:
                if escaped:
                    escaped = False
                elif character == "\\":
                    escaped = True
                elif character == '"':
                    in_string = False
                    values.append(unescape(text[opening:index]))
            else:
                if character == '"':
                    in_string = True
                    opening = index + 1
                elif character == "(":
                    depth += 1
                elif character == ")":
                    depth -= 1
                    if depth == 0:
                        break
            index += 1
        yield values


def unescape(value):
    """Turns a Rust source string body back into the text it denotes."""
    out = []
    index = 0
    while index < len(value):
        character = value[index]
        if character != "\\" or index + 1 >= len(value):
            out.append(character)
            index += 1
            continue
        nxt = value[index + 1]
        if nxt in "\\\"":
            out.append(nxt)
            index += 2
        elif nxt == "n":
            out.append("\n")
            index += 2
        elif nxt == "r":
            out.append("\r")
            index += 2
        elif nxt == "t":
            out.append("\t")
            index += 2
        elif nxt == "u" and index + 2 < len(value) and value[index + 2] == "{":
            end = value.find("}", index + 3)
            if end < 0:
                out.append(character)
                index += 1
                continue
            out.append(chr(int(value[index + 3 : end], 16)))
            index = end + 1
        else:
            out.append(character)
            index += 1
    return "".join(out)


def load_from_rust():
    """The translations as the two tables have them today."""
    translations = {}
    for values in rows(read(STRINGS)):
        if len(values) != 3:
            raise SystemExit(f"strings.rs row with {len(values)} strings: {values[:1]!r}")
        key, english, spanish = values
        translations[key] = {"pt": key, "en": english, "es": spanish}
    for values in rows(read(EXTRA)):
        if not values:
            continue
        key, *langs = values
        if len(langs) != len(EXTRA_LANGUAGES):
            raise SystemExit(f"extra.rs row {key!r} has {len(langs)} translations")
        if key not in translations:
            raise SystemExit(f"extra.rs row {key!r} has no strings.rs row")
        translations[key].update(zip(EXTRA_LANGUAGES, langs))
    return translations


def write_json(translations):
    JSON_FILE.parent.mkdir(parents=True, exist_ok=True)
    JSON_FILE.write_text(
        json.dumps(translations, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    print(f"wrote {JSON_FILE.relative_to(ROOT)} ({len(translations)} keys)")


def load_json():
    with JSON_FILE.open(encoding="utf-8") as handle:
        translations = json.load(handle)
    for key, values in translations.items():
        missing = [language for language in LANGUAGES if language not in values]
        if missing:
            raise SystemExit(f"{key!r} is missing {', '.join(missing)}")
        for language in LANGUAGES:
            if not values[language].strip():
                raise SystemExit(f"{key!r} has an empty {language} text")
    return translations


def render_tables(translations):
    keys = sorted(translations)
    strings = [
        "//! The translation table: Portuguese (the key, exactly as written in the",
        "//! code), English, Spanish. Placeholders in braces must be the same in all",
        "//! three; the tests in `i18n.rs` check that, and that every key the code uses",
        "//! has a row here. Sorted by key to keep duplicates easy to spot.",
        "//!",
        "//! Generated from `locales/translations.json` by `scripts/i18n_generate.py`;",
        "//! edit the JSON, not this file.",
        "",
        "pub(super) static STRINGS: &[(&str, &str, &str)] = &[",
    ]
    for key in keys:
        values = translations[key]
        strings.extend(
            [
                "    (",
                f"        {rust_string(key)},",
                f"        {rust_string(values['en'])},",
                f"        {rust_string(values['es'])},",
                "    ),",
            ]
        )
    strings.extend(["];", ""])

    extra = [
        "//! The other six languages, one row per key: French, German, Italian,",
        "//! Russian, Japanese, Chinese. Kept apart from [`super::strings`] because",
        "//! that table is already three columns wide and rustfmt would wrap it every",
        "//! which way; the tests require a row for every key there as well.",
        "//!",
        "//! Generated from `locales/translations.json` by `scripts/i18n_generate.py`;",
        "//! edit the JSON, not this file.",
        "",
        "pub(super) static EXTRA: &[(&str, [&str; 6])] = &[",
    ]
    for key in keys:
        values = translations[key]
        extra.extend(["    (", f"        {rust_string(key)},", "        ["])
        for language in EXTRA_LANGUAGES:
            extra.append(f"            {rust_string(values[language])},")
        extra.extend(["        ],", "    ),"])
    extra.extend(["];", ""])
    return "\n".join(strings), "\n".join(extra)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--to-json", action="store_true", help="rewrite the JSON from the Rust tables")
    parser.add_argument("--check", action="store_true", help="fail when the generated tables are stale")
    args = parser.parse_args()

    if args.to_json:
        write_json(load_from_rust())
        return 0

    if not JSON_FILE.exists():
        raise SystemExit(f"{JSON_FILE.relative_to(ROOT)} is missing; run --to-json once")
    translations = load_json()
    strings, extra = render_tables(translations)
    strings = format_source(strings)
    extra = format_source(extra)

    if args.check:
        stale = []
        if read(STRINGS) != strings:
            stale.append(STRINGS.relative_to(ROOT))
        if read(EXTRA) != extra:
            stale.append(EXTRA.relative_to(ROOT))
        if stale:
            print("stale (run python scripts/i18n_generate.py):")
            for path in stale:
                print(f"  {path}")
            return 1
        print(f"{len(translations)} keys, tables up to date")
        return 0

    STRINGS.write_text(strings, encoding="utf-8")
    EXTRA.write_text(extra, encoding="utf-8")
    print(f"wrote {STRINGS.relative_to(ROOT)} and {EXTRA.relative_to(ROOT)} ({len(translations)} keys)")
    return 0


if __name__ == "__main__":
    sys.exit(main())