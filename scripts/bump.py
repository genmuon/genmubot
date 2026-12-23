#!/usr/bin/env python3
"""Genmubot's one version number: python3 scripts/bump.py patch, or --check.

The server, the desktop and iPhone clients, the code they share and the Mac helper all carry the same
number, read from server/Cargo.toml. Every release increments the last field, carrying at 99.
--check rejects mismatched versions or fields outside 0..99.
"""
from datetime import date
from pathlib import Path
import json
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
CRATES = {
    "server": "genmubot-server",
    "widget": "genmubot-widget",
    "collab": "genmubot-collab",
    "client-core": "genmubot-client-core",
    "client-rune": "genmubot-rune",
}
LOCKS = [
    "Cargo.lock",
    "widget/Cargo.lock",
    "collab/Cargo.lock",
    "client-core/Cargo.lock",
    "client-rune/Cargo.lock",
]
PLISTS = ["helper/macos/Info.plist"]
PLIST_KEYS = ("CFBundleShortVersionString", "CFBundleVersion")
LANGUAGES = tuple("de en es fr id it ja ko nl pl pt ru tr zh zh-Hant".split())
KINDS = ("feature", "improvement")


def version_fields(version):
    if not re.fullmatch(r"(?:0|[1-9][0-9]?)\.(?:0|[1-9][0-9]?)\.(?:0|[1-9][0-9]?)", version):
        raise ValueError(f"Invalid version {version}: each of three fields must be in 0..99")
    return [int(n) for n in version.split(".")]


def next_version(version):
    fields = version_fields(version)
    for index in (2, 1, 0):
        if fields[index] < 99:
            fields[index] += 1
            return ".".join(map(str, fields))
        fields[index] = 0
    raise ValueError("99.99.99 is the maximum version; cannot increment it")


def places():
    """(file, pattern) for every copy; group 2 of each pattern is the version."""
    for folder in CRATES:
        yield f"{folder}/Cargo.toml", r'(\A\[package\]\nname = "[^"]+"\nversion = ")([0-9.]+)(")'
    for lock in LOCKS:
        for name in CRATES.values():
            yield lock, rf'(name = "{re.escape(name)}"\nversion = ")([0-9.]+)(")'
    for plist in PLISTS:
        for key in PLIST_KEYS:
            yield plist, rf"(<key>{key}</key>\n\s*<string>)([0-9.]+)(</string>)"


def found():
    for path, pattern in places():
        match = re.search(pattern, (ROOT / path).read_text())
        if match:
            yield path, pattern, match.group(2)
        elif not path.endswith(".lock"):
            raise SystemExit(f"No version in {path}")


NOTES = ROOT / "client-rune/release-notes.json"


def has_release_lead(words):
    """Verify the `Short title: detail` template (`：` for CJK, `: ` for alphabetic scripts)."""
    if not isinstance(words, str):
        return False
    if "：" in words:
        idx = words.find("：")
        lead, rest = words[:idx].strip(), words[idx + 1 :].strip()
    elif ": " in words:
        idx = words.find(": ")
        lead, rest = words[:idx].strip(), words[idx + 2 :].strip()
    else:
        return False
    return bool(lead) and bool(rest) and len(lead) <= 64 and "。" not in lead and ". " not in lead


def valid_summary(summary):
    if not isinstance(summary, dict) or set(summary) != set(LANGUAGES):
        return False
    for lang in LANGUAGES:
        value = summary.get(lang)
        if not isinstance(value, str):
            return False
        trimmed = value.strip()
        if not trimmed or len(trimmed) > 140 or trimmed.endswith((".", "。")):
            return False
    return True


def merged_prs():
    """Number and title of every PR merged since the version last changed.

    Known limit: a PR merged while the bump itself waits to merge is not seen by either release.
    """

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()

    last = git("log", "-1", "--format=%H", "-G^version = ", "--", "server/Cargo.toml")
    titles = git("log", "--reverse", "--format=%s", f"{last}..HEAD").splitlines()
    found = (re.fullmatch(r"(.*) \(#(\d+)\)", title) for title in titles)
    return {int(match[2]): match[1] for match in found if match}


def account_for(merged, lines, quiet):
    """Take each line's "prs" off it. Every merged PR must be in one of them or in "quiet"."""
    named = {number for line in lines for number in line.pop("prs", [])}
    missing = [f"  #{n} {title}" for n, title in merged.items() if n not in named | set(quiet)]
    if missing:
        raise SystemExit(
            f"release-notes.json: {len(missing)} of {len(merged)} merged PRs are not accounted for.\n"
            'Name each in the "prs" of the line that tells users about it, or in "quiet" when users '
            "cannot notice it:\n" + "\n".join(missing)
        )
    for number in sorted(set(quiet) - named):
        print(f"Not in the notes: #{number} {merged.get(number, '')}")


def date_notes(version):
    """Move staged release notes under "next" (and summaries["next"]) to `version`, dated today."""
    notes = json.loads(NOTES.read_text())
    lines = notes.pop("next", [])
    quiet = notes.pop("quiet", [])
    account_for(merged_prs(), lines, quiet)
    summaries = dict(notes.pop("summaries", {}))
    next_summary = summaries.pop("next", None)
    if not lines:
        if next_summary is not None:
            raise SystemExit('release-notes.json: summaries["next"] is set while "next" is empty')
        if quiet:
            notes = {"next": [], "summaries": summaries, **notes}
            NOTES.write_text(json.dumps(notes, ensure_ascii=False, indent=2) + "\n")
        return
    if not valid_summary(next_summary):
        raise SystemExit(
            'release-notes.json: summaries["next"] must summarize the release in all 15 languages without a trailing period'
        )
    said = {
        line["zh"]
        for key, old in notes.items()
        if key != "dates" and isinstance(old, list)
        for line in old
    }
    again = []
    for index, line in enumerate(lines, 1):
        if line.get("kind") not in KINDS:
            raise SystemExit(
                f"release-notes.json: next[{index}] kind must be one of {', '.join(KINDS)}"
            )
        if set(line) - {"kind"} != set(LANGUAGES):
            raise SystemExit(f"release-notes.json: next[{index}] must cover all 15 languages")
        for lang in LANGUAGES:
            if not has_release_lead(line.get(lang)):
                raise SystemExit(
                    f"release-notes.json: next[{index}][{lang}] must use the 'Short title: detail' template"
                )
        if line["zh"] in said:
            again.append(line["zh"])
        said.add(line["zh"])
    if again:
        raise SystemExit(
            "release-notes.json: already in an earlier version, write only what is new: "
            + " / ".join(again)
        )
    dates = {version: date.today().isoformat(), **notes.pop("dates", {})}
    summaries = {version: next_summary, **summaries}
    notes = {"next": [], "dates": dates, "summaries": summaries, version: lines, **notes}
    NOTES.write_text(json.dumps(notes, ensure_ascii=False, indent=2) + "\n")


def set_all(version):
    for path, pattern, _ in found():
        file = ROOT / path
        file.write_text(re.sub(pattern, rf"\g<1>{version}\g<3>", file.read_text(), count=1))


def main():
    if sys.argv[1:] not in (["patch"], ["--check"]):
        raise SystemExit("Usage: python3 scripts/bump.py patch|--check")
    current = re.search(
        r'^version = "([0-9.]+)"', (ROOT / "server/Cargo.toml").read_text(), re.M
    ).group(1)
    try:
        version_fields(current)
    except ValueError as error:
        raise SystemExit(str(error)) from error
    if sys.argv[1:] == ["--check"]:
        wrong = sorted({path for path, _, version in found() if version != current})
        if wrong:
            raise SystemExit(
                f"Not at {current}: {', '.join(wrong)}. Run python3 scripts/bump.py patch."
            )
        return
    try:
        new = next_version(current)
    except ValueError as error:
        raise SystemExit(str(error)) from error
    date_notes(new)
    set_all(new)
    print(f"{current} -> {new}")


if __name__ == "__main__":
    main()
