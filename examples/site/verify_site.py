#!/usr/bin/env python3
"""Compare the selected public static files with one trusted build. Never write to a host."""
import argparse
from http.client import HTTPException, HTTPSConnection
from pathlib import Path
import re
from urllib.parse import quote, urlsplit


def artifact(root, name):
    path = root
    for part in name.split("/"):
        if part in ("", ".", "..") or "\\" in part or ":" in part:
            raise SystemExit("Select files relative to the artifact directory")
        path = path / part
        if path.is_symlink():
            raise SystemExit("Choose a regular artifact file, without symlinks")
    if not path.is_file() or root not in path.resolve().parents:
        raise SystemExit("Missing build file")
    route = "/" + quote(name)
    if route.endswith("/index.html"):
        route = route[:-len("index.html")]
    return path, route


def compare(host, file, route):
    connection = HTTPSConnection(host, timeout=20)
    try:
        with file.open("rb") as local:
            connection.request("GET", route, headers={
                "Accept-Encoding": "identity",
                "Cache-Control": "no-cache",
            })
            with connection.getresponse() as response:
                if response.status != 200:
                    raise SystemExit(f"{route} returned HTTP {response.status}")
                while True:
                    expected = local.read(65536)
                    if response.read(len(expected) or 1) != expected:
                        raise SystemExit(f"{route} differs from the build")
                    if not expected:
                        return
    finally:
        connection.close()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, type=Path, help="Unpacked static artifact")
    parser.add_argument("--origin", required=True, help="Canonical HTTPS site origin")
    parser.add_argument("--public-commit", help="Full SHA of the approved production build")
    parser.add_argument("files", nargs="+", help="Published artifact paths, including index.html")
    args = parser.parse_args(argv)
    origin = urlsplit(args.origin)
    if (not origin.hostname or args.origin.rstrip("/") != f"https://{origin.hostname}"
            or origin.path not in ("", "/") or not re.fullmatch(r"[a-z0-9.-]+", origin.hostname)):
        raise SystemExit("Use an HTTPS origin without credentials, path or query")
    if args.public_commit is not None and not re.fullmatch(r"[0-9a-f]{40}", args.public_commit):
        raise SystemExit("Use the full production commit ID")
    try:
        root = args.root.resolve(strict=True)
        files = [artifact(root, name) for name in args.files]
        for file, route in files:
            compare(origin.hostname, file, route)
    except (OSError, HTTPException) as error:
        raise SystemExit(f"Readback failed ({type(error).__name__})") from error
    if args.public_commit:
        print(f"public-readback={args.public_commit}")


if __name__ == "__main__":
    main()
