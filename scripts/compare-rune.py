"""Paired macOS comparison of two committed desktop builds, from an isolated TMPDIR."""
import argparse
import csv
import json
import math
import os
from pathlib import Path
import re
import shutil
from statistics import median
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SCENES = ("chat,long-chat,loaded-chat,settings,github-widget,mail-inbox,"
          "team-roster,folder-500,repositories-1000,pulls-200,team-shared-chat")
GPU = ("flow-scroll", "flow-lit-scroll", "solid-scroll", "clay-scroll", "flow-input")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def pin(rev):
    manifest = tomllib.loads(git("show", rev + ":client-rune/Cargo.toml"))
    pin = manifest["package"].get("metadata", {}).get("rune")
    if pin is None:
        return manifest["dependencies"]["rune"]["rev"]
    patch = git("rev-parse", rev + ":client-rune/rune.patch")
    return pin["rev"] + "+" + patch[:12]


def build(rev, directory, env):
    directory.mkdir()
    with subprocess.Popen(["git", "archive", rev], cwd=ROOT, stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-xf", "-"], cwd=directory, stdin=archive.stdout, check=True)
        if archive.wait():
            raise RuntimeError("git archive failed for " + rev)
    prepare = directory / "scripts/prepare-rune.py"
    if prepare.is_file():
        subprocess.run([sys.executable, prepare], cwd=directory, env=env, check=True)
    client = directory / "client-rune"
    # Both builds use the same offscreen driver. Older clients predate spatial nodes.
    probe = (ROOT / "client-rune/src/liquid/frame_probe.rs").read_text()
    if "rune-render-core =" not in (client / "Cargo.toml").read_text():
        probe = probe.replace("ui.set_spatial_nodes(rt.spatial_nodes());", "")
    if "fn register_title_font(" not in (client / "src/app_spec.rs").read_text():
        probe = probe.replace("crate::app_spec::register_title_font(&state.language);", "")
    # Match the desktop host. Older CPU fixtures duplicated the static font bytes.
    cpu = client / "src/perf_ime_stress_tests.rs"
    cpu.write_text(cpu.read_text().replace("rt.add_font(font);", "rt.add_static_font(font);"))
    tests = client / "src/liquid/tests.rs"
    if 'include!("frame_probe.rs")' not in tests.read_text():
        with tests.open("a") as source:
            source.write('\ninclude!("frame_probe.rs");\n')
    (tests.parent / "frame_probe.rs").write_text(probe)
    result = subprocess.check_output([
        "cargo", "test", "--locked", "--profile", "dist", "--no-run", "--lib",
        "--manifest-path", "client-rune/Cargo.toml", "--message-format=json-render-diagnostics",
    ], cwd=directory, env=env, text=True)
    binary, = [m["executable"] for m in map(json.loads, result.splitlines()) if m.get("executable")]
    # Cargo may otherwise replace the first executable when linking the second.
    shutil.copy2(binary, directory / "bench")
    return directory / "bench"


def measure(binary, client, env):
    metrics = {}
    for test in ("desktop_frame_budget", "compare_rune_offscreen"):
        result = subprocess.run(["/usr/bin/time", "-l", binary, test, "--ignored",
                                 "--nocapture", "--test-threads=1"], cwd=client, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180)
        log = result.stdout
        if result.returncode or "1 passed; 0 failed" not in log:
            raise RuntimeError(log[-3000:])
        rss = int(re.search(r"(\d+)\s+maximum resident set size", log)[1])
        metrics[test + " RSS MiB"] = rss / 1048576
        if test == "desktop_frame_budget":
            rows = re.findall(r"frame,([^,\s]+),(\d+),([\d.]+),([\d.]+),[\d.]+,[\d.]+,(\d+)", log)
            nodes = {name: int(n) for name, n, *_ in rows}
            if (sorted(row[0] for row in rows) != sorted(SCENES.split(",")) or min(nodes.values()) < 1
                    or not nodes["pulls-200"] > nodes["github-widget"] > nodes["chat"]
                    or min(nodes["settings"], nodes["loaded-chat"]) <= nodes["chat"]):
                raise RuntimeError(f"Missing desktop content: {nodes}")
            for name, _, p50, p95, misses in rows:
                metrics[name + " p50"] = float(p50)
                metrics[name + " p95"] = float(p95)
                metrics[name + " over 8.33ms"] = int(misses)
            continue
        for name in GPU:
            check = re.search(rf"verified,{name},(\d+),(\d+),(true|false),(true|false)", log)
            frames = [tuple(map(float, row)) for row in re.findall(
                rf"real,{name},(\d+),([\d.]+),([\d.]+),([\d.]+)", log)]
            if (not check or min(int(check[1]), int(check[2])) < 1
                    or (check[3] == "true") != name.startswith("flow")
                    or (check[4] == "true") != name.endswith("scroll")
                    or [f[0] for f in frames] != list(range(120))
                    or not all(0 < cpu <= submit <= read for _, cpu, submit, read in frames)):
                raise RuntimeError(f"Invalid {name} output: {check}, {len(frames)} frames")
            for index, stage in enumerate(("update", "submit", "readback"), 1):
                times = sorted(f[index] for f in frames)
                for percentile in (50, 95, 99):
                    metrics[f"{name} {stage} p{percentile}"] = times[math.ceil(len(times)*percentile/100)-1]
                metrics[f"{name} {stage} max"] = times[-1]
                misses = streak = longest = 0
                for frame in frames:
                    late = frame[index] > 1000 / 120
                    misses += late
                    streak = streak + 1 if late else 0
                    longest = max(longest, streak)
                metrics[f"{name} {stage} over 8.33ms"] = misses
                metrics[f"{name} {stage} consecutive misses"] = longest
    return metrics


def compare(builds, env, rounds, output):
    samples = [[], []]
    for i in range(rounds + 1):
        for side in ((1, 0) if i % 2 == 0 else (0, 1)):
            data = measure(*builds[side], env)
            if i:  # Discard one full warm-up per build.
                samples[side].append(data)
    if output:
        with output.open("x", newline="") as file:
            writer = csv.writer(file)
            writer.writerow(["build", "round", "metric", "value"])
            for side, series in zip(("before", "after"), samples):
                for number, data in enumerate(series, 1):
                    writer.writerows((side, number, key, value) for key, value in data.items())
    print(f"Median [min,max] over {rounds} pairs in ms unless labeled. GPU times are cumulative.")
    for key in samples[0][0]:
        a, b = ([r[key] for r in series] for series in samples)
        delta = f"{median(b)/median(a)-1:+.1%}" if median(a) else "-"
        slower = sum(y > x for x, y in zip(a, b))
        flag = " review" if slower == rounds else ""
        print(f"{key:38} {median(a):7.3f} [{min(a):.3f},{max(a):.3f}] -> "
              f"{median(b):7.3f} [{min(b):.3f},{max(b):.3f}] {delta:>7} slower {slower}/{rounds}{flag}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default=os.getenv("RUNE_COMPARE_BASE"), help="reviewed baseline commit (defaults to the merge base with origin/main)")
    parser.add_argument("--if-upgraded", action="store_true", help="skip an unchanged Rune pin")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--csv", type=Path, help="new file for per-round metrics")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    head = git("rev-parse", "HEAD")
    if args.base:
        base = git("rev-parse", "--verify", "--end-of-options", args.base + "^{commit}")
    else:
        try:
            base = git("merge-base", "origin/main", head)
            if base == head:
                base = git("rev-parse", "HEAD^1")
        except subprocess.CalledProcessError:
            if not args.if_upgraded:
                parser.error("fetch origin/main and its history or supply --base")
            print("No comparison base. Fetch origin/main or set RUNE_COMPARE_BASE to a local commit.")
            return
    if args.if_upgraded and pin(base) == pin(head):
        return
    print(f"Genmubot {base} -> {head}, Rune {pin(base)} -> {pin(head)}", flush=True)
    with tempfile.TemporaryDirectory(prefix="rune-compare-") as tmp:
        root = Path(tmp)
        env = dict(os.environ)
        for key in list(env):
            if key.startswith(("GENMUBOT_SCENE_", "RUNE_GPU_BACKEND", "RUNE_ALLOW_NO_GPU")):
                del env[key]
        env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
        env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
        env.setdefault("CARGO_TARGET_DIR", str(root / "target"))
        env.setdefault("GENMUBOT_PORT", "46891")
        env.update(HOME=tmp, TMPDIR=tmp, GENMUBOT_SCENE_PANEL="appearance",
                   GENMUBOT_BENCH_SCENES=SCENES, RUST_MIN_STACK="16777216")
        builds = []
        for rev, name in ((base, "before"), (head, "after")):
            directory = root / name
            builds.append((build(rev, directory, env), directory / "client-rune"))
        compare(builds, env, args.rounds, args.csv)


if __name__ == "__main__":
    main()
