#!/usr/bin/env python3
"""Genmubot's one version number: python3 scripts/bump.py patch, or --check.

The server, the desktop and iPhone clients, the code they share and the Mac helper all carry the same
number, read from server/Cargo.toml. Every release increments the last field, carrying at 99.
--check rejects mismatched versions or fields outside 0..99 (scripts/verify.py runs it).
"""
from datetime import date
from pathlib import Path
import json
import re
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


def date_notes(version):
    """The 更新速报 lines written under "next" become this version's, dated today (shown in
    设置 › 关于 › 更新历史); "next" starts empty."""
    notes = json.loads(NOTES.read_text())
    lines = notes.pop("next", [])
    # The card lists every version the user skipped, so a line copied from an earlier
    # version shows twice.
    said = {line["zh"] for key, old in notes.items() if key != "dates" for line in old}
    again = [line["zh"] for line in lines if line["zh"] in said]
    if again:
        raise SystemExit("release-notes.json: already in an earlier version, write only what is new: " + " / ".join(again))
    if lines:
        dates = {version: date.today().isoformat(), **notes.pop("dates", {})}
        notes = {"next": [], "dates": dates, version: lines, **notes}
        NOTES.write_text(json.dumps(notes, ensure_ascii=False, indent=2) + "\n")


def set_all(version):
    for path, pattern, _ in found():
        file = ROOT / path
        file.write_text(re.sub(pattern, rf"\g<1>{version}\g<3>", file.read_text(), count=1))


def main():
    if sys.argv[1:] not in (["patch"], ["--check"]):
        raise SystemExit("Usage: python3 scripts/bump.py patch|--check")
    current = re.search(r'^version = "([0-9.]+)"', (ROOT / "server/Cargo.toml").read_text(), re.M).group(1)
    try:
        version_fields(current)
    except ValueError as error:
        raise SystemExit(str(error)) from error
    if sys.argv[1:] == ["--check"]:
        wrong = sorted({path for path, _, version in found() if version != current})
        if wrong:
            raise SystemExit(f"Not at {current}: {', '.join(wrong)}. Run python3 scripts/bump.py patch.")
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
