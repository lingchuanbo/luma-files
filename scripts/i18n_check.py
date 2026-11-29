#!/usr/bin/env python3
"""Checks the i18n tables the way the Rust tests do, but as a quick tool.

    python scripts/i18n_check.py            # report and exit 1 on problems
    python scripts/i18n_check.py --list     # per-language row counts too

It reads the two tables by hand (no build needed):

  crates/nohrs-core/src/i18n/strings.rs   ("Portuguese key", "English", "Spanish")
  crates/nohrs-core/src/i18n/extra.rs     ("key", ["fr", "de", "it", "ru", "ja", "zh"])

Checks: a key appears once, every strings.rs key has an extra.rs row, every row
has six languages, and the `{placeholders}` of each translation match the
English text they translate.
"""
import argparse
import pathlib
import re
import sys

# Windows consoles default to a legacy code page; the texts are in every script.
sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
STRINGS = ROOT / "crates" / "nohrs-core" / "src" / "i18n" / "strings.rs"
EXTRA = ROOT / "crates" / "nohrs-core" / "src" / "i18n" / "extra.rs"

PLACEHOLDER = re.compile(r"\{[^{}]*\}")
LANGUAGES = ["fr", "de", "it", "ru", "ja", "zh"]


def read(path):
    return path.read_text(encoding="utf-8")


def placeholders(text):
    return sorted(PLACEHOLDER.findall(text))


def rows(text):
    """Yields the string literals of every `    ( ... ),` row, in order.

    Walked by hand rather than with a regex: the texts hold quotes, brackets
    and escapes that a pattern would have to see inside of anyway.
    """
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
                    values.append(text[opening:index])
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


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--list", action="store_true", help="print per-language row counts")
    args = parser.parse_args()

    base = {}
    problems = []
    for values in rows(read(STRINGS)):
        if len(values) != 3:
            problems.append(f"strings.rs row with {len(values)} strings: {values[:1]!r}")
            continue
        key, english, spanish = values
        if key in base:
            problems.append(f"duplicate key in strings.rs: {key!r}")
        base[key] = (english, spanish)
        if placeholders(english) != placeholders(spanish):
            problems.append(f"placeholders differ (es) for {key!r}: {english!r} -> {spanish!r}")

    seen = set()
    per_language = {language: 0 for language in LANGUAGES}
    for values in rows(read(EXTRA)):
        if not values:
            continue
        key = values[0]
        translations = values[1:]
        if key in seen:
            problems.append(f"duplicate key in extra.rs: {key!r}")
        seen.add(key)
        if key not in base:
            problems.append(f"extra.rs has no strings.rs row: {key!r}")
            continue
        if len(translations) != len(LANGUAGES):
            problems.append(
                f"{key!r} has {len(translations)} translations, expected {len(LANGUAGES)}"
            )
            continue
        english = base[key][0]
        for language, translation in zip(LANGUAGES, translations):
            per_language[language] += 1
            if placeholders(english) != placeholders(translation):
                problems.append(
                    f"placeholders differ ({language}) for {key!r}: {english!r} -> {translation!r}"
                )

    for key in base:
        if key not in seen:
            problems.append(f"strings.rs key has no extra.rs row: {key!r}")

    if args.list:
        print(f"strings.rs rows: {len(base)}")
        for language in LANGUAGES:
            print(f"  {language}: {per_language[language]}")
    print(f"{len(base)} strings.rs rows, {len(seen)} extra.rs rows")
    for problem in problems:
        print(f"  {problem}")
    if problems:
        print(f"{len(problems)} problem(s)")
        return 1
    print("ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
