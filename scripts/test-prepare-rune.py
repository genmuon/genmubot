"""Test Rune checkout and patching entirely against a local Git fixture."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

UPSTREAM = "https://github.com/anomalyco/rune.git"


class PrepareRune(unittest.TestCase):
    def test_build_and_refresh(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "upstream"
            script = root / "scripts/prepare-rune.py"
            script.parent.mkdir()
            shutil.copyfile(Path(__file__).with_name(script.name), script)
            crate = Path("crates/rune/Cargo.toml")
            (source / crate).parent.mkdir(parents=True)
            (source / crate).write_bytes(b"original\n")

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=source).decode().strip()

            git("init", "-q")
            git("add", "--", crate.as_posix())
            git("-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                "-c", "commit.gpgSign=false", "commit", "-qm", "fixture")
            rev = git("rev-parse", "HEAD")
            client = root / "client-rune"
            client.mkdir()
            manifest = client / "Cargo.toml"
            manifest.write_text(f'[package.metadata.rune]\ngit = "{UPSTREAM}"\nrev = "{rev}"\n')
            patch = client / "rune.patch"
            header = f"--- a/{crate.as_posix()}\n+++ b/{crate.as_posix()}\n@@ -1 +1 @@\n"
            patch.write_bytes((header + "-original\n+patched\n").encode())
            env = dict(os.environ, CARGO_HOME=str(root / "cargo"), CARGO_NET_OFFLINE="false",
                       GIT_ALLOW_PROTOCOL="file", GIT_CONFIG_COUNT="1",
                       GIT_CONFIG_KEY_0=f"url.{source.as_uri()}.insteadOf", GIT_CONFIG_VALUE_0=UPSTREAM)

            def prepare(ok=True):
                result = subprocess.run([sys.executable, script], cwd=root, env=env, capture_output=True)
                self.assertEqual(result.returncode == 0, ok, result.stderr.decode(errors="replace"))

            tree = root / ".rune"
            prepare()
            self.assertFalse((tree / ".git").exists())
            self.assertEqual((tree / crate).read_bytes(), b"patched\n")
            modified = (tree / crate).stat().st_mtime_ns
            env["CARGO_NET_OFFLINE"] = "true"
            shutil.rmtree(source)
            prepare()
            self.assertEqual((tree / crate).stat().st_mtime_ns, modified)
            patch.write_bytes((header + "-wrong\n+updated\n").encode())
            prepare(ok=False)
            self.assertEqual((tree / crate).read_bytes(), b"patched\n")
            patch.write_bytes((header + "-original\n+updated\n").encode())
            prepare()
            self.assertEqual((tree / crate).read_bytes(), b"updated\n")
            manifest.write_text(manifest.read_text().replace(UPSTREAM, "https://example.invalid/rune"))
            prepare(ok=False)
            manifest.write_text(manifest.read_text().replace("https://example.invalid/rune", UPSTREAM))
            (tree / ".genmubot-source").unlink()
            prepare(ok=False)
            self.assertEqual((tree / crate).read_bytes(), b"updated\n")


if __name__ == "__main__":
    unittest.main()
