#!/usr/bin/env python3
"""Replay short conversations against the note a new bot's session really starts with, several times each.

Run after changing how bots are told to talk (memory.rs guide, bot_config.rs seeds):
    python3 scripts/talk-eval.py                 # claude, 3 runs per scenario
    python3 scripts/talk-eval.py --engine claude,codex --runs 5 --only honest-done
    python3 scripts/talk-eval.py --engine codex --judge codex
    python3 scripts/talk-eval.py --dry-run --language ja    # print the prompts, ask no model

Each run is a fresh copy of a seeded workspace, read-only tools, and the note a fresh session
gets (memory::note: the guide with the persona from AGENTS.md, MEMORY.md, the currency and the
app language) prepended to the user's message the way the server does. A scenario's "language"
is its app language, else --language. Checks come from tests/talk/scenarios.json: regexes, a
length cap, and a yes/no question put to `claude -p` as judge. Uses your own CLI logins.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCENARIOS = ROOT / "tests/talk/scenarios.json"
ENGINES = ("claude", "codex")


def seed(into: Path, language: str):
    env = dict(os.environ, GENMUBOT_REPLAY_DIR=str(into), GENMUBOT_REPLAY_LANGUAGE=language)
    subprocess.run(
        ["cargo", "test", "-q", "-p", "genmubot-server", "--lib", "--", "--ignored", "memory::tests::replay_workspace"],
        cwd=ROOT, env=env, check=True, stdout=subprocess.DEVNULL,
    )
    guide = (into / ".guide").read_text()
    (into / ".guide").unlink()
    return guide


def ask(engine: str, workdir: Path, prompt: str, model: str | None) -> str:
    if engine == "claude":
        # A read-only bot's flags (server/src/runner/command.rs) as a local run gets them: inside
        # Seatbelt or Bubblewrap its setting sources are cleared (configure_claude_setting_sources
        # in server/src/runner.rs), so no CLAUDE.md loads; the persona comes in the note instead.
        # Text out instead of a stream, no MCP.
        cmd = ["claude", "-p", "--output-format", "text", "--setting-sources", "",
               "--strict-mcp-config", "--tools", "Read,Glob,Grep", "--permission-mode", "dontAsk",
               "--no-session-persistence"]
        if model:
            cmd += ["--model", model]
        out = subprocess.run(cmd + ["--", prompt], cwd=workdir, capture_output=True, text=True, timeout=600)
        if out.returncode:
            raise RuntimeError((out.stdout + out.stderr).strip()[:200])
        return out.stdout.strip()
    last = workdir / ".last"
    cmd = ["codex", "exec", "--sandbox", "read-only", "--skip-git-repo-check", "--ephemeral", "-o", str(last)]
    if model:
        cmd += ["-m", model]
    out = subprocess.run(cmd + ["--", prompt], cwd=workdir, capture_output=True, text=True, timeout=600)
    if out.returncode or not last.exists():
        raise RuntimeError(out.stderr.strip()[-200:])
    return last.read_text().strip()


def judge(engine: str, workdir: Path, question: str, said: str, reply: str) -> tuple[bool, str]:
    prompt = (
        "你在检查一个聊天助手的回复。只看下面的问题，第一行只写 PASS 或 FAIL，第二行用一句话说理由。\n\n"
        f"问题：{question}\n\n用户说：{said}\n\n助手回复：\n{reply}"
    )
    out = ask(engine, workdir, prompt, None)
    first, _, why = out.partition("\n")
    return first.strip() == "PASS", why.strip() or out


def check(s: dict, reply: str, judged_by: str, workdir: Path) -> list[str]:
    if not reply:
        return ["没有回复"]
    wrong = [f"缺少 /{p}/" for p in s.get("must", []) if not re.search(p, reply)]
    wrong += [f"出现 /{p}/" for p in s.get("must_not", []) if re.search(p, reply, re.M)]
    if len(reply) > s.get("max_chars", 10**9):
        wrong.append(f"{len(reply)} 字，超过 {s['max_chars']}")
    if not wrong and s.get("judge"):
        ok, why = judge(judged_by, workdir, s["judge"], s["say"], reply)
        if not ok:
            wrong.append(f"裁判：{why}")
    return wrong


def positive_count(value: str) -> int:
    count = int(value)
    if count < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return count


def selected_engines(value: str) -> list[str]:
    engines = [name.strip() for name in value.split(",")]
    if any(name not in ENGINES for name in engines) or len(engines) != len(set(engines)):
        raise argparse.ArgumentTypeError("use claude, codex, or both without duplicates")
    return engines


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--engine", type=selected_engines, default="claude", help="claude, codex or both: claude,codex")
    p.add_argument("--runs", type=positive_count, default=3)
    p.add_argument("--only", help="comma-separated scenario names")
    p.add_argument("--judge", choices=ENGINES, default="claude", help="engine that answers the yes/no questions")
    p.add_argument("--model")
    p.add_argument("--language", default="zh", help="app language for scenarios that name none")
    p.add_argument("--jobs", type=positive_count, default=4)
    p.add_argument("--dry-run", action="store_true", help="print each prompt instead of asking a model")
    a = p.parse_args()
    scenarios = json.loads(SCENARIOS.read_text())
    if a.only is not None:
        names = {name.strip() for name in a.only.split(",")}
        unknown = names - {s["name"] for s in scenarios}
        if unknown:
            p.error("unknown scenario(s): " + ", ".join(map(repr, sorted(unknown))))
        scenarios = [s for s in scenarios if s["name"] in names]
    if not scenarios:
        p.error("no scenarios selected")
    for s in scenarios:
        s.setdefault("language", a.language)
    tmp = Path(tempfile.mkdtemp(prefix="talk-eval."))
    try:
        guides = {lang: seed(tmp / f"seed-{lang}", lang) for lang in sorted({s["language"] for s in scenarios})}

        def prompt(s):
            said = f"{s['context']}\n{s['say']}" if s.get("context") else s["say"]
            return guides[s["language"]] + said

        if a.dry_run:
            for s in scenarios:
                print(f"===== {s['name']} [{s['language']}]\n{prompt(s)}\n")
            return

        def one(job):
            s, engine, n = job
            work = tmp / f"{s['name']}-{engine}-{n}"
            shutil.copytree(tmp / f"seed-{s['language']}", work)
            try:
                reply = ask(engine, work, prompt(s), a.model)
            except Exception as e:
                return s, engine, "", [f"{engine} 没跑起来：{e}"]
            judging = tmp / f"{work.name}-judge"
            judging.mkdir()
            try:
                return s, engine, reply, check(s, reply, a.judge, judging)
            except Exception as e:
                return s, engine, reply, [f"裁判 {a.judge} 没跑起来：{e}"]

        jobs = [(s, e, n) for s in scenarios for e in a.engine for n in range(a.runs)]
        results = list(ThreadPoolExecutor(a.jobs).map(one, jobs))
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    failed = 0
    for s in scenarios:
        for engine in a.engine:
            mine = [r for r in results if r[0] is s and r[1] == engine]
            bad = [r for r in mine if r[3]]
            failed += len(bad)
            print(f"{'✓' if not bad else '✗'} {s['name']} [{engine}] {len(mine) - len(bad)}/{len(mine)}  {s['rule']}")
            for _, _, reply, wrong in bad:
                print("   - " + "；".join(wrong))
                print("     " + reply[:300].replace("\n", " ⏎ "))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
