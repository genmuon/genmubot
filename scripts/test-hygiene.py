"""Exercise the hygiene check on a disposable checkout, without a developer's files."""
from contextlib import contextmanager
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


class Hygiene(unittest.TestCase):
    @contextmanager
    def checkout(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for name in (
                "scripts/check-hygiene.py",
                "scripts/public_content.py",
                "scripts/package-personal.py",
                "scripts/package-personal.iss",
                "helper/macos/Package.swift",
            ):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(Path(__file__).resolve().parents[1] / name, root / name)

            def check():
                return subprocess.run(
                    [sys.executable, "-B", "scripts/check-hygiene.py"],
                    cwd=root, capture_output=True, text=True,
                )

            yield root, check

    def test_scan_candidates(self):
        with self.checkout() as (root, check):
            (root / ".gitignore").write_text("*.local.rs\nbuild/\n")
            marker = "// \u4e00"
            included = ("tracked.rs", "tracked.local.rs", "new file.rs")
            excluded = ("ignored.local.rs", "build/cache.rs")
            for name in included + excluded:
                (root / name).parent.mkdir(exist_ok=True)
                (root / name).write_text(marker)
            subprocess.run(["git", "add", "-f", "tracked.rs", "tracked.local.rs"], cwd=root, check=True)

            result = check()
            self.assertEqual(result.returncode, 1)
            for name in included:
                self.assertIn(f"{name}:1", result.stderr)
                (root / name).write_text("clean")
            for name in excluded:
                self.assertNotIn(name, result.stderr)
            result = check()
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_workflows_pin_external_actions(self):
        with self.checkout() as (root, check):
            workflow = root / ".github/workflows/test.yml"
            workflow.parent.mkdir(parents=True)
            for ref in ("v7", "main", "a" * 39, "a" * 41):
                workflow.write_text(f'- uses: "actions/checkout@{ref}"\n')
                result = check()
                self.assertEqual(result.returncode, 1)
                self.assertIn("test.yml:1", result.stderr)
            workflow.write_text(
                "uses: ./.github/workflows/dependencies.yml\n"
                f"- uses: actions/checkout@{'a' * 40} # v7\n"
            )
            self.assertEqual(check().returncode, 0)

    def test_rule_list_names_real_tests(self):
        with self.checkout() as (root, check):
            (root / "docs").mkdir()
            rules = root / "docs/properties.md"
            (root / "rules.rs").write_text("fn kept_rule() {}\nfn moved_rule() {}\n")
            kept = "| Source | `some_code` | Proof | `kept_rule`, `ui::tests::moved_rule`, `rooms::tests` |\n"
            rules.write_text(kept + "| Source | Rule | Proof | `kept_rule`, `ui::tests::gone_rule` |\n")
            result = check()
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stderr, "docs/properties.md:2: no test named gone_rule\n")
            rules.write_text(kept)
            result = check()
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_sample_signatures_name_the_placeholder_team(self):
        with self.checkout() as (root, check):
            sample = root / "sample.rs"
            sample.write_text("TeamIdentifier" + "=ZZZZZ99999\n")
            result = check()
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stderr, "SEC-A5-03 (TeamIdentifier): sample.rs:1\n")
            sample.write_text("TeamIdentifier" + "=ABCDE12345\n")
            self.assertEqual(check().returncode, 0)


if __name__ == "__main__":
    unittest.main()
