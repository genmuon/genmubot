"""Materialize the pinned Rune sources for desktop builds, without a fork."""

import hashlib
import os
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CLIENT = ROOT / "client-rune"
PATCH = CLIENT / "rune.patch"
DEST = ROOT / ".rune"
MARKER = ".genmubot-source"
UPSTREAM = "https://github.com/anomalyco/rune.git"


def git(repo, *args, **extra):
    # This script also runs inside Git hooks. Never use the caller's index.
    env = os.environ.copy()
    for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR",
                "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
        env.pop(key, None)
    subprocess.run(
        ["git", "--no-replace-objects", "-c", "core.autocrlf=false",
         "-c", "core.longpaths=true", "-C", repo, *args],
        check=True, env=env | extra,
    )


def source(rev):
    # Reuse the unmodified commit across release, comparison and offline builds.
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    repo = cargo / "genmubot-rune" / rev
    if not repo.exists():
        if os.getenv("CARGO_NET_OFFLINE") == "true":
            raise SystemExit("Rune is not cached. Run scripts/prepare-rune.py once while online.")
        repo.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=repo.parent) as tmp:
            checkout = Path(tmp) / "source"
            checkout.mkdir()
            git(checkout, "init", "--quiet", "--bare")
            git(checkout, "fetch", "--quiet", "--depth=1", "--no-tags",
                "--no-recurse-submodules", UPSTREAM, rev)
            git(checkout, "update-ref", "refs/heads/source", rev)
            try:
                checkout.rename(repo)
            except OSError:
                if not repo.is_dir():
                    raise
    return repo


def ready(stamp):
    if not DEST.exists():
        return False
    marker = DEST / MARKER
    if DEST.is_symlink() or not marker.is_file():
        raise SystemExit(f"Refusing to replace unmanaged directory {DEST}")
    return (marker.read_text(encoding="ascii") == stamp
            and (DEST / "crates/rune/Cargo.toml").is_file())


def main():
    with (CLIENT / "Cargo.toml").open("rb") as manifest:
        pin = tomllib.load(manifest)["package"]["metadata"]["rune"]
    rev = pin["rev"]
    if pin["git"] != UPSTREAM or not re.fullmatch("[0-9a-f]{40}", rev):
        raise SystemExit("Expected an exact upstream Rune commit")
    stamp = rev + "\n" + hashlib.sha256(PATCH.read_bytes()).hexdigest() + "\n"
    if ready(stamp):
        return
    repo = source(rev)
    with tempfile.TemporaryDirectory(prefix=".rune-build-", dir=ROOT) as tmp:
        stage = Path(tmp) / "tree"
        stage.mkdir()
        index = {"GIT_INDEX_FILE": str(Path(tmp) / "index")}
        git(repo, "read-tree", rev, **index)
        git(repo, "apply", "--cached", "--whitespace=error-all", PATCH, **index)
        git(repo, "checkout-index", "--all", GIT_DIR=str(repo), GIT_WORK_TREE=str(stage), **index)
        (stage / MARKER).write_text(stamp, encoding="ascii")
        if ready(stamp):
            return
        previous = Path(tmp) / "previous"
        if DEST.exists():
            DEST.rename(previous)
        try:
            stage.rename(DEST)
        except OSError:
            if ready(stamp):
                return
            if previous.exists() and not DEST.exists():
                previous.rename(DEST)
            raise


if __name__ == "__main__":
    main()
