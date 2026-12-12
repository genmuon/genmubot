#!/usr/bin/env python3
"""Writes client-rune/credits.json, the list behind genmubot.com/credits/.

It lists what ships in the desktop client: the Rust crates of the server and of the client, and the
npm packages in client-rune/. --check fails when the file is out of date.
"""
import json
import pathlib
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parent.parent

MIT = """MIT License

Copyright (c) {}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""

LUCIDE = """ISC License

Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather (MIT). All other copyright (c) for Lucide are held by Lucide Contributors 2022.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
"""

UNICODE = """UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2026 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
"""

# Code we adapted, plus data, fonts and icons that ship inside the app.
by_hand = [
    ("T3 Code", "MIT", "https://github.com/pingdotgg/t3code", MIT.format("2026 T3 Tools Inc.")),
    ("Tinybar", "MIT", "https://github.com/ThiloReintjes/tinybar", MIT.format("2026 Tinybar contributors")),
    ("Open Computer Use", "MIT", "https://github.com/iFurySt/open-computer-use", MIT.format("2026 Leo")),
    ("Cua Driver", "MIT", "https://github.com/trycua/cua", MIT.format("2025 Cua AI, Inc.")),
    ("yabai", "MIT", "https://github.com/asmvik/yabai", MIT.format("2019 Åsmund Vikane")),
    ("Emojibase", "MIT", "https://emojibase.dev", MIT.format("2017-2019 Miles Johnson")),
    ("Unicode Emoji", "Unicode-3.0", "https://www.unicode.org/emoji/", UNICODE),
    ("Allo", "OFL-1.1", "https://allo.joshpuckett.me", (root / "client-rune/assets/fonts/Allo-OFL.txt").read_text().strip()),
    ("Geist, Noto Sans, Noto Serif, Noto Color Emoji", "OFL-1.1", "https://fonts.google.com", (root / "client-rune/assets/fonts/OFL.txt").read_text().strip()),
    ("Solar Icons", "CC-BY-4.0", "https://www.figma.com/community/file/1166831539721848736", ""),
    ("Lucide", "ISC", "https://lucide.dev", LUCIDE),
    ("Simple Icons", "CC0-1.0", "https://simpleicons.org", ""),
    ("Lobe Icons", "MIT", "https://github.com/lobehub/lobe-icons", MIT.format("2023 LobeHub")),
    ("IconMCP", "MIT", "https://iconmcp.com", MIT.format("IconMCP (creativedash)")),
]


def license_text(folder, license_file=None, git_workspace=False):
    folder = pathlib.Path(folder)
    files = sorted(
        p for p in folder.iterdir()
        if p.is_file() and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))
    )
    if license_file:
        explicit = folder / license_file
        if explicit.is_file() and explicit not in files:
            files.append(explicit)
    if not files and git_workspace:
        for parent in folder.parents:
            manifest = parent / "Cargo.toml"
            if manifest.is_file() and "[workspace]" in manifest.read_text():
                return license_text(parent)
    return tuple(p.read_text(errors="replace").strip() for p in files)


# The backend bundled in the macOS, Windows and Linux builds.
PLATFORMS = ["aarch64-apple-darwin", "x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu",
             "aarch64-unknown-linux-gnu"]


def rust(platform, manifest, package):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--offline",
         "--filter-platform", platform, "--manifest-path", str(manifest)], cwd=root))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    own = {p for p in meta["workspace_members"] if packages[p]["name"] == package}
    if not own:
        raise SystemExit(f"Could not find {package} in {manifest}")
    seen, todo = set(), list(own)
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]) and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    for id in seen - own:
        p = packages[id]
        folder = pathlib.Path(p["manifest_path"]).parent
        if p["source"] is None and folder.is_relative_to(root):
            continue
        yield (p["name"], p["version"], p["license"] or "", p["repository"] or "",
               license_text(folder, p.get("license_file"), (p["source"] or "").startswith("git+")))


def npm():
    paths = subprocess.check_output(
        ["npm", "ls", "--omit=dev", "--all", "--parseable"], cwd=root / "client-rune", text=True).split()
    for path in paths[1:]:
        p = json.loads((pathlib.Path(path) / "package.json").read_text())
        # Type declarations and pdf.js's Node-only canvas never reach the browser bundle.
        if p["name"].startswith(("@types/", "@napi-rs/")):
            continue
        repo = p.get("repository") or ""
        repo = repo.get("url", "") if isinstance(repo, dict) else repo
        yield (p["name"], p["version"], p.get("license") or "", repo.removeprefix("git+"), license_text(path))


def build():
    """One list sorted by name; two versions of a library become one entry."""
    texts, items = [], {}
    found = [(name, "", license, url, (text.strip(),) if text else ()) for name, license, url, text in by_hand]
    found.append(("yui540/css-animations", "", "MIT", "https://github.com/yui540/css-animations",
                  ((root / "client-rune/assets/ANIMATIONS.txt").read_text().strip(),)))
    for manifest, package in [(root / "Cargo.toml", "genmubot-server"), (root / "client-rune/Cargo.toml", "genmubot-rune")]:
        found += sorted({c for p in PLATFORMS for c in rust(p, manifest, package)})
    found += sorted(set(npm()))
    for name, _version, license, url, files in found:
        item = items.setdefault(name, {"name": name, "license": license, "url": url, "texts": []})
        for text in files:
            if text not in texts:
                texts.append(text)
            if texts.index(text) not in item["texts"]:
                item["texts"].append(texts.index(text))
    ordered = sorted(items.values(), key=lambda item: item["name"].lower())
    return json.dumps({"items": ordered, "texts": texts}, ensure_ascii=False, separators=(",", ":")) + "\n"


if __name__ == "__main__":
    out = root / "client-rune/credits.json"
    data = build()
    if "--check" in sys.argv:
        if not out.exists() or out.read_text() != data:
            raise SystemExit(f"{out.relative_to(root)} is out of date; run python3 scripts/credits.py")
    else:
        out.write_text(data)
