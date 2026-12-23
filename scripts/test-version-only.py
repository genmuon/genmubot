"""Exercise the PR classifier against real Git trees, including mixed changes."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

import bump


class VersionOnly(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "commit.gpgSign", "false")
        self.git("config", "core.filemode", "true")
        for path in {p for p, _ in bump.places()} | {
            "client-rune/release-notes.json",
            "scripts/bump.py",
            "scripts/version_only.py",
        }:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(bump.ROOT / path, self.root / path)
            self.git("add", "--", path)
        self.notes = self.root / "client-rune/release-notes.json"
        data = {"next": [], "dates": {}, "summaries": {}}
        self.notes.write_text(json.dumps(data))
        self.git("add", "--", "client-rune/release-notes.json")
        self.git("commit", "-qm", "base")
        self.base = self.git("rev-parse", "HEAD")
        data["summaries"]["next"] = dict.fromkeys(bump.LANGUAGES, "Release focus summary")
        item = dict.fromkeys(bump.LANGUAGES, "Bug fix: resolved the issue.")
        for cjk in ("zh", "zh-Hant", "ja"):
            item[cjk] = "问题修复：修复了该问题。"
        item["kind"] = "improvement"
        data["next"] = [item]
        self.notes.write_text(json.dumps(data, ensure_ascii=False))
        subprocess.check_output([sys.executable, "scripts/bump.py", "patch"], cwd=self.root)
        self.git("commit", "-qam", "bump")
        self.bump = self.git("rev-parse", "HEAD")

    def check(self, expected, base=None):
        output = subprocess.check_output(
            [sys.executable, "scripts/version_only.py", base or self.base],
            cwd=self.root,
            text=True,
        )
        self.assertEqual(output.strip(), "version_only=" + str(expected).lower())

    def test_release(self):
        self.check(True)
        self.check(False, self.bump)

    def test_mixed_changes(self):
        for filename in (
            "Cargo.lock",
            "client-rune/Cargo.toml",
            "helper/macos/Info.plist",
            "server/src/lib.rs",
            "scripts/bump.py",
        ):
            with self.subTest(filename=filename):
                path = self.root / filename
                path.parent.mkdir(parents=True, exist_ok=True)
                with path.open("a") as out:
                    out.write("\n")
                self.git("add", "--", filename)
                self.git("commit", "--amend", "--no-edit", "-q")
                self.check(False)
                self.git("reset", "-q", "--hard", self.bump)
        self.git("update-index", "--chmod=+x", "Cargo.lock")
        self.git("commit", "--amend", "--no-edit", "-q")
        self.check(False)

    def test_notes(self):
        original = self.notes.read_text()
        for key, bad in (
            ("zh", ""),
            ("kind", ""),
            ("kind", "unknown"),
            ("kind", "notice"),
            ("kind", "fix"),
            ("en", ""),
            ("en", "Unprefixed casual sentence without a short title."),
        ):
            with self.subTest(key=key, bad=bad):
                data = json.loads(original)
                version = next(iter(data["dates"]))
                data[version][0][key] = bad
                self.notes.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
                self.git("commit", "-qa", "--amend", "--no-edit")
                self.check(False)
        with self.subTest(summary="trailing period rejected"):
            data = json.loads(original)
            version = next(iter(data["dates"]))
            data["summaries"][version]["en"] = "Summary with trailing period."
            self.notes.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
            self.git("commit", "-qa", "--amend", "--no-edit")
            self.check(False)

    def test_every_merged_pr_is_accounted_for(self):
        """A release cannot be cut while a merged PR is in neither a line nor "quiet"."""
        self.git("reset", "-q", "--hard", self.base)
        for title in ("Show a card (#7)", "Split a module (#8)", "Not a PR"):
            self.git("commit", "-q", "--allow-empty", "-m", title)
        line = dict.fromkeys(bump.LANGUAGES, "Card: It stays open")
        staged = {"next": [{"kind": "feature", "prs": [7], **line}], "dates": {},
                  "summaries": {"next": dict.fromkeys(bump.LANGUAGES, "A card that stays")}}
        run = lambda: subprocess.run([sys.executable, "scripts/bump.py", "patch"], cwd=self.root,
                                     text=True, capture_output=True)

        self.notes.write_text(json.dumps(staged))
        self.git("commit", "-qam", "Stage notes (#9)")
        refused = run()
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("2 of 3", refused.stderr)
        self.assertIn("#8 Split a module", refused.stderr)
        self.assertNotIn("#7", refused.stderr)
        self.assertEqual(self.git("status", "--porcelain"), "")

        self.notes.write_text(json.dumps({"quiet": [8, 9], **staged}))
        self.git("commit", "-qam", "Stage notes, again (#9)")
        base = self.git("rev-parse", "HEAD")
        done = run()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("Not in the notes: #8 Split a module", done.stdout)
        written = json.loads(self.notes.read_text())
        self.assertNotIn("quiet", written)
        self.assertEqual(written[next(iter(written["dates"]))], [{"kind": "feature", **line}])
        self.git("commit", "-qam", "bump")
        self.check(True, base)


if __name__ == "__main__":
    unittest.main()
