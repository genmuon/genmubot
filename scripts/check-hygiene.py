#!/usr/bin/env python3
"""Verify OSS repository privacy, open-core boundary, license headers, comment hygiene (SEC-A5-01..05), and the tests named in docs/properties.md."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

from public_content import NOREPLY, file_issue

ROOT = Path(__file__).resolve().parents[1]

HAN_RE = re.compile(r"[\u4e00-\u9fff]")

ERP_FORBIDDEN = [
    re.compile(r"/team/company/"),
    re.compile(r"payroll", re.IGNORECASE),
    re.compile(r"payslip", re.IGNORECASE),
    re.compile(r"\u65e5\u672c\u6cd5\u4eba\u7ecf\u8425\u5957\u4ef6"),
]

INTERNAL_FORBIDDEN = [
    ("team_entry", re.compile(r"\bteam_entry\b")),
    ("PersonalWorkbenches", re.compile(r"PersonalWorkbenches")),
    ("team.sqlite3", re.compile(r"team\.sqlite3")),
    ("GENMUBOT_TEAM_", re.compile(r"GENMUBOT_TEAM_")),
    # A sample signature names the placeholder team, never a real signing identity.
    ("TeamIdentifier", re.compile(r"TeamIdentifier=(?!ABCDE12345\b)[A-Z0-9]{10}\b")),
]

# Intentional open-core bridge env-var names in OSS UI/server hooks.
GENMUBOT_TEAM_ALLOWLIST = {
    "client-rune/src/view/panels.rs": {"GENMUBOT_TEAM_COMPANY"},
    "server/src/hooks.rs": {"GENMUBOT_TEAM_TENANTS", "GENMUBOT_TEAM_RUN"},
}

COMMENT_EXTENSIONS = {".rs", ".toml", ".ps1", ".sh", ".py", ".swift"}


def source_files():
    # Keep tracked files even when an ignore rule also matches them.
    names = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT
    )
    paths = (ROOT / os.fsdecode(name) for name in names.split(b"\0") if name)
    return [p for p in paths if not p.is_symlink() and p.is_file()]


def check_emails(rev_range):
    out = subprocess.check_output(
        ["git", "log", "--format=%H%x09%ae%x09%ce", rev_range],
        cwd=ROOT,
        text=True,
    )
    failures = []
    for line in out.splitlines():
        if not line.strip():
            continue
        sha, ae, ce = line.split("\t", 2)
        if not NOREPLY.fullmatch(ae.encode()) or not NOREPLY.fullmatch(ce.encode()):
            failures.append(sha[:12])
    return failures


def check_erp_and_internal_leaks(files):
    failures = []
    for path in files:
        rel = path.relative_to(ROOT).as_posix()
        if issue := file_issue(rel, path.read_bytes()):
            failures.append(f"SEC-A5-06 ({issue}): file #{files.index(path) + 1}")
        if rel == "scripts/check-hygiene.py":
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue

        if not rel.startswith("docs/"):
            for pat in ERP_FORBIDDEN:
                for idx, line in enumerate(text.splitlines(), 1):
                    if pat.search(line):
                        failures.append(f"SEC-A5-02 ({pat.pattern}): {rel}:{idx}")
                        break

        for label, pat in INTERNAL_FORBIDDEN:
            for idx, line in enumerate(text.splitlines(), 1):
                if not pat.search(line):
                    continue
                if label == "GENMUBOT_TEAM_" and rel in GENMUBOT_TEAM_ALLOWLIST:
                    allowed = GENMUBOT_TEAM_ALLOWLIST[rel]
                    tokens = re.findall(r"GENMUBOT_TEAM_[A-Z0-9_]*", line)
                    if tokens and all(tok in allowed for tok in tokens):
                        continue
                failures.append(f"SEC-A5-03 ({label}): {rel}:{idx}")
                break
    return failures


def check_licenses(files):
    failures = []
    spdx = "// SPDX-License-Identifier: AGPL-3.0-only"
    pkg = ROOT / "helper/macos/Package.swift"
    if spdx not in pkg.read_text(encoding="utf-8"):
        failures.append("SEC-A5-04: helper/macos/Package.swift missing SPDX header")
    for swift_file in files:
        if swift_file.suffix != ".swift" or not swift_file.is_relative_to(ROOT / "helper/macos"):
            continue
        if swift_file == pkg or ".build" in swift_file.parts:
            continue
        if spdx not in swift_file.read_text(encoding="utf-8"):
            rel = swift_file.relative_to(ROOT).as_posix()
            failures.append(f"SEC-A5-04: {rel} missing SPDX header")

    iss = (ROOT / "scripts/package-personal.iss").read_text(encoding="utf-8")
    if "LicenseFile=..\\LICENSE" not in iss:
        failures.append("SEC-A5-04: scripts/package-personal.iss missing LicenseFile=..\\LICENSE")

    pkg_py = (ROOT / "scripts/package-personal.py").read_text(encoding="utf-8")
    if "usr/share/doc/genmubot-personal" not in pkg_py or '"copyright"' not in pkg_py:
        failures.append(
            "SEC-A5-04: scripts/package-personal.py missing Debian copyright file installation"
        )
    return failures


def check_comments(files):
    failures = []
    for path in files:
        if path.suffix not in COMMENT_EXTENSIONS:
            continue
        rel = path.relative_to(ROOT).as_posix()
        if rel in {"client-core/src/i18n.rs", "scripts/check-hygiene.py"}:
            continue
        text = path.read_text(encoding="utf-8")
        for idx, line in enumerate(text.splitlines(), 1):
            stripped = line.lstrip("\ufeff \t")
            is_comment = False
            if path.suffix in {".rs", ".swift"}:
                if stripped.startswith("//") or stripped.startswith("/*"):
                    # Intentional doc examples of localized cat manual headings in server/src/cat.rs.
                    if rel == "server/src/cat.rs" and stripped.startswith("///"):
                        continue
                    is_comment = True
            elif path.suffix in {".toml", ".ps1", ".sh", ".py"}:
                if stripped.startswith("#"):
                    is_comment = True
            if is_comment and HAN_RE.search(line):
                failures.append(f"SEC-A5-05 (Han char in comment): {rel}:{idx}")
    return failures


def check_action_pins(files):
    failures = []
    for path in files:
        if path.parent != ROOT / ".github/workflows" or path.suffix not in {".yml", ".yaml"}:
            continue
        for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            match = re.match(r"""^\s*(?:-\s*)?["']?uses["']?\s*:\s*["']?([^\s"'#]+)""", line)
            if not match:
                continue
            action = match[1]
            if action.startswith("./") or re.fullmatch(r"[\w./-]+@[0-9a-f]{40}", action):
                continue
            failures.append(f"{path.relative_to(ROOT)}:{n}: pin the action to a full commit SHA")
    return failures


def check_rule_list(files):
    """Every test the list of invariants names in its last column is still in the code."""
    rules = ROOT / "docs/properties.md"
    if rules not in files:
        return []
    tests = set()
    for path in files:
        if path.suffix in {".rs", ".py"}:
            tests.update(re.findall(r"\b(?:fn|def) (\w+)", path.read_text(encoding="utf-8")))
    failures = []
    for idx, line in enumerate(rules.read_text(encoding="utf-8").splitlines(), 1):
        if not line.startswith("|"):
            continue
        named = re.findall(r"`(?:\w+::)*(\w+_\w+)`", line.rstrip("| ").rsplit("|", 1)[-1])
        failures.extend(
            f"docs/properties.md:{idx}: no test named {name}" for name in named if name not in tests
        )
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check-emails",
        metavar="RANGE",
        nargs="?",
        const="HEAD",
        help="Verify git commit author/committer emails match GitHub noreply for RANGE (default: HEAD).",
    )
    args = parser.parse_args()

    files = source_files()
    failures = []
    failures.extend(check_erp_and_internal_leaks(files))
    failures.extend(check_licenses(files))
    failures.extend(check_comments(files))
    failures.extend(check_action_pins(files))
    failures.extend(check_rule_list(files))
    if args.check_emails is not None:
        failures.extend(
            f"SEC-A5-01 (non-noreply email): {item}" for item in check_emails(args.check_emails)
        )

    if failures:
        for item in failures:
            print(item, file=sys.stderr)
        sys.exit(1)
    print(f"OSS hygiene checks passed ({len(files)} files scanned).")


if __name__ == "__main__":
    main()
