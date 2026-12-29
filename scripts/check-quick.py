#!/usr/bin/env python3
"""Run the same fast, offline checks as the first CI job."""
from pathlib import Path
import subprocess
import sys


def run(*args):
    print("+", *args, flush=True)
    result = subprocess.run(args, cwd=Path(__file__).resolve().parents[1])
    if result.returncode:
        sys.exit(1)


if __name__ == "__main__":
    for crate in ("widget", "collab", "client-core", "server"):
        run("cargo", "fmt", "--manifest-path", f"{crate}/Cargo.toml", "--", "--check")
    # cargo fmt resolves path dependencies. Format the desktop roots directly on a fresh clone.
    run("rustfmt", "--edition", "2024", "--check", "client-rune/build.rs",
        "client-rune/src/lib.rs", "client-rune/src/main.rs", "client-rune/src/bin/setup.rs")
    run(sys.executable, "scripts/bump.py", "--check")
    run(sys.executable, "scripts/test-version-only.py")
    run(sys.executable, "scripts/test-prepare-rune.py")
    run(sys.executable, "scripts/test-package-personal.py")
    run("node", "--test", "shared/server-errors.test.mjs")
    run(sys.executable, "scripts/test-hygiene.py")
    run(sys.executable, "scripts/check-hygiene.py")
    run(sys.executable, "scripts/test-public-content.py")
