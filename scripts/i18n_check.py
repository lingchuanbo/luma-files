#!/usr/bin/env python3
"""Validates the translation source, `locales/translations.json`.

    python scripts/i18n_check.py            # report and exit 1 on problems
    python scripts/i18n_check.py --list     # per-language row counts too

The JSON is the source the Rust tables are generated from
(`scripts/i18n_generate.py`). This checks what a translator can break there:
a key without every one of the nine languages, an empty text, or a `{placeholder}`
that does not match the others. The Rust tests check the generated tables (and
that every key the code uses has a row); `i18n_generate.py --check` says whether
the tables are stale.
"""
import argparse
import json
import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
JSON_FILE = ROOT / "locales" / "translations.json"
LANGUAGES = ["pt", "en", "es", "fr", "de", "it", "ru", "ja", "zh"]
PLACEHOLDER = re.compile(r"\{[^{}]*\}")


def placeholders(text):
    return sorted(PLACEHOLDER.findall(text))


def load():
    """Reads the file keeping every duplicate key, so one can be reported."""
    duplicates = []

    def pairs(items):
        seen = set()
        result = {}
        for key, value in items:
            if key in seen:
                duplicates.append(key)
            seen.add(key)
            result[key] = value
        return result

    with JSON_FILE.open(encoding="utf-8") as handle:
        translations = json.load(handle, object_pairs_hook=pairs)
    return translations, duplicates


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--list", action="store_true", help="print per-language row counts")
    args = parser.parse_args()

    translations, duplicates = load()
    problems = [f"duplicate key: {key!r}" for key in duplicates]
    per_language = {language: 0 for language in LANGUAGES}
    for key, values in translations.items():
        if not isinstance(values, dict):
            problems.append(f"{key!r} is not an object")
            continue
        missing = [language for language in LANGUAGES if language not in values]
        if missing:
            problems.append(f"{key!r} is missing {', '.join(missing)}")
            continue
        for language in LANGUAGES:
            text = values[language]
            if not isinstance(text, str) or not text.strip():
                problems.append(f"{key!r} has an empty {language} text")
            per_language[language] += 1
        reference = placeholders(values["en"])
        for language in LANGUAGES:
            if language == "en":
                continue
            if placeholders(values[language]) != reference:
                problems.append(
                    f"placeholders differ ({language}) for {key!r}: "
                    f"{values['en']!r} -> {values[language]!r}"
                )

    if args.list:
        print(f"keys: {len(translations)}")
        for language in LANGUAGES:
            print(f"  {language}: {per_language[language]}")
    print(f"{len(translations)} keys, {len(LANGUAGES)} languages")
    for problem in problems:
        print(f"  {problem}")
    if problems:
        print(f"{len(problems)} problem(s)")
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())