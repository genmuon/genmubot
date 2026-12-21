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
    for crate in ("widget", "collab", "client-core", "server", "client-rune"):
        run("cargo", "fmt", "--manifest-path", f"{crate}/Cargo.toml", "--", "--check")
    run(sys.executable, "scripts/bump.py", "--check")
    run(sys.executable, "scripts/test-version-only.py")
    run("node", "--test", "shared/server-errors.test.mjs")
    run(sys.executable, "scripts/test-hygiene.py")
    run(sys.executable, "scripts/check-hygiene.py")
