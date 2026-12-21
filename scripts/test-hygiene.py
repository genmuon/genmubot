"""Exercise the hygiene check on a disposable checkout, without a developer's files."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


class Hygiene(unittest.TestCase):
    def test_scan_candidates(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            for name in (
                "scripts/check-hygiene.py",
                "scripts/package-personal.py",
                "scripts/package-personal.iss",
                "helper/macos/Package.swift",
            ):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(Path(__file__).resolve().parents[1] / name, root / name)

            (root / ".gitignore").write_text("*.local.rs\nbuild/\n")
            marker = "// \u4e00"
            included = ("tracked.rs", "tracked.local.rs", "new file.rs")
            excluded = ("ignored.local.rs", "build/cache.rs")
            for name in included + excluded:
                (root / name).parent.mkdir(exist_ok=True)
                (root / name).write_text(marker)
            subprocess.run(["git", "add", "-f", "tracked.rs", "tracked.local.rs"], cwd=root, check=True)

            def check():
                return subprocess.run(
                    [sys.executable, "scripts/check-hygiene.py"],
                    cwd=root, capture_output=True, text=True,
                )

            result = check()
            self.assertEqual(result.returncode, 1)
            for name in included:
                self.assertIn(f"{name}:1", result.stderr)
                (root / name).write_text("clean")
            for name in excluded:
                self.assertNotIn(name, result.stderr)
            result = check()
            self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
