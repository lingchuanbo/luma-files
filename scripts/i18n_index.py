#!/usr/bin/env python3
"""Writes `docs/i18n.md`: every translation key with its English and Chinese text.

    python scripts/i18n_index.py            # write docs/i18n.md
    python scripts/i18n_index.py --check    # fail when docs/i18n.md is stale

The key of a row in `locales/translations.json` is the Portuguese text the code
passes to `t!`/`tf!`/`k!`, so the first column of the generated page is exactly
the string to search for in the source. Nobody maintaining the code has to read
Portuguese to find a key: look the sentence up in the English column.

The page is generated rather than written by hand so it cannot drift from the
JSON; `--check` is what a CI job or a pre-commit hook runs, the same way
`scripts/i18n_generate.py --check` guards the compiled tables.
"""
import argparse
import json
import pathlib
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
JSON_FILE = ROOT / "locales" / "translations.json"
OUTPUT = ROOT / "docs" / "i18n.md"
LANGUAGES = ["pt", "en", "es", "fr", "de", "it", "ru", "ja", "zh"]


def cell(text):
    """A table cell: no line breaks, and `|` cannot end a column early.

    Backslashes are left alone: they are part of some keys (a UNC path is
    `\\\\server\\folder`), and inside a code span markdown shows them as they are.
    """
    return text.replace("|", "\\|").replace("\n", " ")


def collisions(translations):
    """English texts shared by more than one key, sorted."""
    groups = {}
    for key, values in translations.items():
        groups.setdefault(values["en"], []).append(key)
    return {
        english: sorted(keys)
        for english, keys in groups.items()
        if len(keys) > 1
    }


def render(translations):
    rows = sorted(translations.items(), key=lambda row: (row[1]["en"].casefold(), row[0]))
    shared = collisions(translations)
    lines = [
        "# 界面文字索引（键 → English → 简体中文）",
        "",
        "> 自动生成，请勿手改。`python scripts/i18n_index.py` 重新生成；"
        "`python scripts/i18n_index.py --check` 检查是否过期。",
        "",
        "界面文字的唯一来源是 [`locales/translations.json`](../locales/translations.json)："
        "一条一个键，九种语言。**键就是葡萄牙语原文**——代码里写 `t!(\"Copiar\")`，"
        "所以本页第一列就是要在代码里搜索的那个字符串。",
        "",
        f"- 键：{len(translations)} 个",
        f"- 语言：{'、'.join(LANGUAGES)}（本页只列 English 与简体中文，其余查 JSON）",
        f"- 英文译文重复的键：{len(shared)} 组，共 {sum(len(keys) for keys in shared.values())} 个键",
        "",
        "## 怎么用",
        "",
        "- 想知道某句英文/中文在代码里叫什么：在本页搜索英文列，第一列就是键。",
        "- 想新增一句文字：先确认 JSON 里没有现成的键；没有再按九种语言补齐，"
        "然后跑 `python scripts/i18n_generate.py`。",
        "- 键必须与代码里的字面量完全一致（含标点、大小写与 `{n}` 这类占位符）；"
        "占位符在各语言里必须写法一致，`python scripts/i18n_check.py` 会检查。",
        "",
        "## 英文译文重复的键",
        "",
        "英文不区分葡语的阴阳性与动词/名词形式，下面这些键共用同一条英文。"
        "改文案时不要把它们合并成一个键，否则葡语、西语、法语、意大利语、"
        "德语和俄语的性数配合会丢：",
        "",
        "| English | 键 |",
        "|---|---|",
    ]
    for english in sorted(shared, key=str.casefold):
        keys = " · ".join(f"`{cell(key)}`" for key in shared[english])
        lines.append(f"| {cell(english)} | {keys} |")
    lines.extend(
        [
            "",
            "## 全部键",
            "",
            "| 键（葡语原文） | English | 简体中文 |",
            "|---|---|---|",
        ]
    )
    for key, values in rows:
        lines.append(
            f"| `{cell(key)}` | {cell(values['en'])} | {cell(values['zh'])} |"
        )
    lines.append("")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--check", action="store_true", help="fail when docs/i18n.md is stale"
    )
    args = parser.parse_args()

    with JSON_FILE.open(encoding="utf-8") as handle:
        translations = json.load(handle)
    for key, values in translations.items():
        missing = [language for language in LANGUAGES if language not in values]
        if missing:
            raise SystemExit(f"{key!r} is missing {', '.join(missing)}")

    page = render(translations)
    if args.check:
        current = OUTPUT.read_text(encoding="utf-8") if OUTPUT.exists() else ""
        if current != page:
            print(f"stale: run python scripts/i18n_index.py ({OUTPUT.relative_to(ROOT)})")
            return 1
        print(f"{len(translations)} keys, {OUTPUT.relative_to(ROOT)} up to date")
        return 0

    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(page, encoding="utf-8", newline="\n")
    print(f"wrote {OUTPUT.relative_to(ROOT)} ({len(translations)} keys)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
