"""Recognize an exact patch bump on a PR merge tree. Other events always build."""

from datetime import date
import json
import re
import subprocess
import sys
import tomllib

import bump


def git(*args):
    return subprocess.check_output(["git", *args], cwd=bump.ROOT)


def valid_notes(before, after, version):
    old = json.loads(before)
    new = json.loads(after)
    if after != (json.dumps(new, ensure_ascii=False, indent=2) + "\n").encode():
        return False
    old_summaries = dict(old.pop("summaries", {}))
    new_summaries = dict(new.pop("summaries", {}))
    if (
        version in old
        or version in old["dates"]
        or version in old_summaries
        or new.get("next") != []
        or "next" in new_summaries
    ):
        return False
    day = new["dates"].pop(version)
    if date.fromisoformat(day).isoformat() != day:
        return False
    summary = new_summaries.pop(version, None)
    pending_summary = old_summaries.pop("next", None)
    if (
        not bump.valid_summary(summary)
        or (pending_summary is not None and pending_summary != summary)
        or old_summaries != new_summaries
    ):
        return False
    lines = new.pop(version)
    old.pop("quiet", None)
    pending = [{k: v for k, v in line.items() if k != "prs"} for line in old.pop("next")]
    new.pop("next")
    if old != new or not isinstance(lines, list) or not lines or (pending and pending != lines):
        return False
    languages = set(bump.LANGUAGES)
    seen = {
        line["zh"]
        for key, items in old.items()
        if key != "dates" and isinstance(items, list)
        for line in items
    }
    for line in lines:
        if set(line) - {"kind"} != languages or line.get("kind") not in bump.KINDS:
            return False
        if any(not bump.has_release_lead(line.get(k)) for k in languages):
            return False
        if line["zh"] in seen:
            return False
        seen.add(line["zh"])
    return True


def version_only(base):
    if git("rev-parse", "HEAD^1").decode().strip() != base:
        return False
    changes = git("diff", "--no-renames", "--raw", "-z", base, "HEAD").split(b"\0")[:-1]
    paths = set()
    for info, name in zip(changes[::2], changes[1::2]):
        if not info.startswith(b":100644 100644 ") or not info.endswith(b" M"):
            return False
        paths.add(name.decode())
    files = {path for path, _ in bump.places()}
    notes = str(bump.NOTES.relative_to(bump.ROOT))
    if paths not in (files, files | {notes}):
        return False

    expected = {path: git("show", f"{base}:{path}") for path in files}
    current = tomllib.loads(expected["server/Cargo.toml"].decode())["package"]["version"]
    version = bump.next_version(current)
    for path, pattern in bump.places():
        expected[path] = re.sub(
            pattern.encode(), rf"\g<1>{version}\g<3>".encode(), expected[path], count=1
        )
    if any(git("show", f"HEAD:{path}") != data for path, data in expected.items()):
        return False
    return notes not in paths or valid_notes(
        git("show", f"{base}:{notes}"), git("show", f"HEAD:{notes}"), version
    )


if __name__ == "__main__":
    try:
        exact = version_only(sys.argv[1])
    except (KeyError, TypeError, ValueError, AttributeError, subprocess.CalledProcessError):
        exact = False
    print(f"version_only={str(exact).lower()}")
