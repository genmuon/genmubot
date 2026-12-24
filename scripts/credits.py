#!/usr/bin/env python3
"""Writes client-rune/credits.json, the compact deduplicated list behind genmubot.com/credits/.

It lists what ships in the desktop client: the Rust crates of the server and of the client, and the
npm packages in client-rune/. --check fails when the file is out of date.

Schema:
  {
    "items": [[name, license_idx, short_url, [text_recipe_idx, ...]], ...],
    "licenses": ["MIT", "Apache-2.0 OR MIT", ...],
    "paras": ["paragraph 0", ...],
    "texts": [[para_idx, ...], ...]
  }
"""
import json
import pathlib
import re
import subprocess
import sys
import textwrap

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

KATEX_FONTS = """Copyright (c) 2009-2010 Design Science, Inc.
Copyright (c) 2014-2018 Khan Academy (KaTeX)

""" + (root / "client-rune/assets/fonts/OFL.txt").read_text().split("\n\n", 1)[1].strip()

# Code we adapted, plus data, fonts and icons that ship inside the app.
by_hand = [
    ("T3 Code", "MIT", "https://github.com/pingdotgg/t3code", MIT.format("2026 T3 Tools Inc.")),
    ("Tinybar", "MIT", "https://github.com/ThiloReintjes/tinybar", MIT.format("2026 Tinybar contributors")),
    ("Glisse", "MIT", "https://github.com/0kzh/glisse", MIT.format("2026 Kelvin Zhang")),
    ("Open Computer Use", "MIT", "https://github.com/iFurySt/open-computer-use", MIT.format("2026 Leo")),
    ("Cua Driver", "MIT", "https://github.com/trycua/cua", MIT.format("2025 Cua AI, Inc.")),
    ("yabai", "MIT", "https://github.com/asmvik/yabai", MIT.format("2019 Åsmund Vikane")),
    ("Emojibase", "MIT", "https://emojibase.dev", MIT.format("2017-2019 Miles Johnson")),
    ("Unicode Emoji", "Unicode-3.0", "https://www.unicode.org/emoji/", UNICODE),
    ("Allo", "OFL-1.1", "https://allo.joshpuckett.me", (root / "client-rune/assets/fonts/Allo-OFL.txt").read_text().strip()),
    ("Geist, Noto Sans, Noto Serif, Noto Color Emoji", "OFL-1.1", "https://fonts.google.com", (root / "client-rune/assets/fonts/OFL.txt").read_text().strip()),
    # The formula engine and its fonts, which rune-kit carries as assets and not as crates.
    ("RaTeX", "MIT", "https://github.com/erweixin/RaTeX", MIT.format("erweixin")),
    ("KaTeX Fonts", "OFL-1.1", "https://github.com/KaTeX/KaTeX", KATEX_FONTS),
    ("Solar Icons", "CC-BY-4.0", "https://www.figma.com/community/file/1166831539721848736", ""),
    ("Lucide", "ISC", "https://lucide.dev", LUCIDE),
    ("Simple Icons", "CC0-1.0", "https://simpleicons.org", ""),
    ("Lobe Icons", "MIT", "https://github.com/lobehub/lobe-icons", MIT.format("2023 LobeHub")),
    ("IconMCP", "MIT", "https://iconmcp.com", MIT.format("IconMCP (creativedash)")),
]

DEFAULT_MANIFESTS = (
    (root / "Cargo.toml", "genmubot-server"),
    (root / "client-rune/Cargo.toml", "genmubot-rune"),
)

# The backend bundled in the macOS, Windows and Linux builds.
PLATFORMS = ["aarch64-apple-darwin", "x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu",
             "aarch64-unknown-linux-gnu"]

APACHE_UNFILLED_APPENDIX_RE = re.compile(
    r"\n[ \t]*APPENDIX:\s*How to apply the Apache License to your work\..*?"
    r"(?:Copyright\s*[\[\{]yyyy[\]\}]\s*[\[\{]name of copyright owner[\]\}].*?limitations under the License\.|"
    r"identification within third-party archives\.(?!\s*\n\s*Copyright))",
    re.S,
)

COPYRIGHT_PARA_RE = re.compile(
    r"(?i)(?:©|\(c\)|\bwritten\s+by\b|\bauthors?\s*:|"
    r"\bcopyright\s+(?!notice\b|notices\b|holder\b|holders\b|owner\b|owners\b|"
    r"license\b|law\b|laws\b|and\s+permission\b|statement\b|patent\b|\[yyyy\]|\{yyyy\}))"
)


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
    texts = [t for p in files if (t := p.read_text(errors="replace").strip())]
    if len(texts) > 1:
        human = [t for t in texts if not t.startswith("SPDXVersion:") and "\nSPDXVersion:" not in t]
        if human:
            texts = human
    return tuple(texts)


def rust(platform, manifest, package, local_roots=(root,)):
    manifest = pathlib.Path(manifest)
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--offline",
         "--filter-platform", platform, "--manifest-path", str(manifest)], cwd=manifest.parent))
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
        if p["source"] is None and any(folder.is_relative_to(r) for r in local_roots):
            continue
        yield (p["name"], p["version"], p["license"] or "", p["repository"] or "",
               license_text(folder, p.get("license_file"), (p["source"] or "").startswith("git+")))


def npm(npm_dir=root / "client-rune"):
    paths = subprocess.check_output(
        ["npm", "ls", "--omit=dev", "--all", "--parseable"], cwd=npm_dir, text=True).split()
    for path in paths[1:]:
        p = json.loads((pathlib.Path(path) / "package.json").read_text())
        # Type declarations and pdf.js's Node-only canvas never reach the browser bundle.
        if p["name"].startswith(("@types/", "@napi-rs/")):
            continue
        repo = p.get("repository") or ""
        repo = repo.get("url", "") if isinstance(repo, dict) else repo
        yield (p["name"], p["version"], p.get("license") or "", repo.removeprefix("git+"), license_text(path))


def short_url(url):
    u = url.strip()
    for prefix in ("git+https://", "git+http://", "git://", "http://"):
        if u.startswith(prefix):
            u = "https://" + u[len(prefix):]
            break
    if u.endswith(".git"):
        u = u[:-4]
    if u.startswith("https://github.com/"):
        m = re.fullmatch(r"https://github\.com/([^/]+/[^/#?]+)", u.rstrip("/"))
        if m:
            return m.group(1)
    return u


def _canonicalize_license_text(text):
    text = text.replace("\r\n", "\n").strip()
    text = APACHE_UNFILLED_APPENDIX_RE.sub("", text).strip()
    return re.sub(
        r"(?im)(^[^\n]*(?:copyright|\(c\)|©)[^\n]*)\n(?=[ \t]*Permission is hereby granted\b)",
        r"\1\n\n",
        text,
    )


def _body_para_key(para):
    lines = []
    for line in para.splitlines():
        s = line.strip()
        if len(s) >= 3 and set(s) <= {"="}:
            s = "==="
        elif len(s) >= 3 and set(s) <= {"-"}:
            s = "---"
        lines.append(s)
    key = " ".join(lines)
    key = key.replace("“", '"').replace("”", '"').replace("‘", "'").replace("’", "'").replace("'", '"')
    key = key.replace("http://mozilla.org/MPL/2.0/", "https://mozilla.org/MPL/2.0/")
    key = key.replace("http://www.apache.org/licenses/", "https://www.apache.org/licenses/")
    return re.sub(r"\s+", " ", key).strip()


def _clean_wrapped_prose(para):
    dedented = textwrap.dedent(para.strip("\r\n"))
    return "\n".join(line.rstrip() for line in dedented.splitlines()).strip()


def build(extra_by_hand=(), manifests=DEFAULT_MANIFESTS, *, npm_dir=None, repo_root=None):
    """One list sorted by name; two versions of a library become one entry."""
    found = []
    for entry in [*by_hand, *extra_by_hand]:
        name, license, url, text = entry if len(entry) == 4 else (entry[0], entry[2], entry[3], entry[4])
        raw_files = text if isinstance(text, (list, tuple)) else ((text,) if text else ())
        found.append((name, "", license, url, tuple(t.strip() for t in raw_files if t and t.strip())))
    found.append(("yui540/css-animations", "", "MIT", "https://github.com/yui540/css-animations",
                  ((root / "client-rune/assets/ANIMATIONS.txt").read_text().strip(),)))
    local_roots = {root}
    if repo_root is not None:
        local_roots.add(pathlib.Path(repo_root).resolve())
    resolved_npm_dir = pathlib.Path(npm_dir) if npm_dir is not None else None
    for manifest, package in manifests:
        mpath = pathlib.Path(manifest).resolve()
        local_roots.add(mpath.parent)
        if resolved_npm_dir is None and mpath.parent.name == "client-rune" and (mpath.parent / "package.json").is_file():
            resolved_npm_dir = mpath.parent
        found += sorted({c for p in PLATFORMS for c in rust(p, mpath, package, tuple(local_roots))})
    found += sorted(set(npm(resolved_npm_dir or (root / "client-rune"))))

    licenses, license_idx = [], {}
    paras, verbatim_idx, body_idx = [], {}, {}
    texts, recipe_idx = [], {}
    items = {}

    for name, _version, license, url, files in found:
        item = items.get(name)
        if item is None:
            l_idx = license_idx.get(license)
            if l_idx is None:
                l_idx = len(licenses)
                licenses.append(license)
                license_idx[license] = l_idx
            item = items[name] = [name, l_idx, short_url(url), []]
        for raw_file in files:
            ct = _canonicalize_license_text(raw_file)
            if not ct:
                continue
            para_ids = []
            for raw_p in re.split(r"\n[ \t]*\n+", ct):
                if not raw_p.strip():
                    continue
                if COPYRIGHT_PARA_RE.search(raw_p):
                    vp = "\n".join(line.rstrip() for line in raw_p.strip("\r\n").splitlines()).strip()
                    p_idx = verbatim_idx.get(vp)
                    if p_idx is None:
                        p_idx = len(paras)
                        paras.append(vp)
                        verbatim_idx[vp] = p_idx
                else:
                    key = _body_para_key(raw_p)
                    p_idx = body_idx.get(key)
                    if p_idx is None:
                        p_idx = len(paras)
                        paras.append(_clean_wrapped_prose(raw_p))
                        body_idx[key] = p_idx
                para_ids.append(p_idx)
            if not para_ids:
                continue
            rt = tuple(para_ids)
            r_idx = recipe_idx.get(rt)
            if r_idx is None:
                r_idx = len(texts)
                texts.append(list(rt))
                recipe_idx[rt] = r_idx
            if r_idx not in item[3]:
                item[3].append(r_idx)

    out_items = sorted(items.values(), key=lambda entry: entry[0].lower())
    payload = {"items": out_items, "licenses": licenses, "paras": paras, "texts": texts}
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":")) + "\n"


def check(out=root / "client-rune/credits.json", *, data=None, **build_kwargs):
    out = pathlib.Path(out)
    expected = build(**build_kwargs) if data is None else data
    if not out.exists() or out.read_text() != expected:
        try:
            label = out.relative_to(root)
        except ValueError:
            label = out
        raise SystemExit(f"{label} is out of date; run python3 scripts/credits.py")


def main(out=root / "client-rune/credits.json", extra_by_hand=(), manifests=DEFAULT_MANIFESTS, argv=None, **kwargs):
    argv = sys.argv[1:] if argv is None else argv
    out = pathlib.Path(out)
    data = build(extra_by_hand=extra_by_hand, manifests=manifests, **kwargs)
    if "--check" in argv:
        check(out, data=data)
    else:
        out.write_text(data)


if __name__ == "__main__":
    main()
