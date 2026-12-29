#!/usr/bin/env python3
"""Exercise a built server against scripted, loopback-only model responses.

No real model or service accounts. Check files and delivery counts independently
of the final model reply. Exit nonzero on a regression, including a broken control.
"""
import argparse
import hashlib
import json
import math
import os
import statistics
import subprocess
import tempfile
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PROTOCOLS = ("openai", "anthropic", "gemini", "responses")
CASES = ("read", "edit", "false_done", "retry", "repeat", "missing", "changed",
         "replan", "compress", "restart", "mail_restart", "first_restart",
         "cycle", "plan", "model_failure", "error_resume", "follow_up")
GUARDS = {"cycle", "repeat", "missing", "false_done", "model_failure"}
RECOVERY = {"retry", "restart", "first_restart", "mail_restart", "compress", "replan", "plan", "error_resume", "follow_up"}
MARK = "receipt-A137"
READ = ("read_file", {"path": "a.txt"})


def frames(protocol, number, tool, short):
    call_id = f"call-{number}"
    name, args = tool or (None, None)
    if protocol == "gemini":
        part = {"functionCall": {"name": name, "args": args}} if tool else {"text": "DONE"}
        item = {"content": {"role": "model", "parts": [part]}}
        if not short:
            item["finishReason"] = "STOP"
        reply = {"candidates": [item]}
        if not short:
            reply["usageMetadata"] = {"promptTokenCount": 10, "candidatesTokenCount": 2}
        yield reply
    elif protocol == "responses":
        if tool:
            item = {"type": "function_call", "id": f"fc_{number}", "call_id": call_id,
                    "name": name, "arguments": json.dumps(args)}
        else:
            yield {"type": "response.output_text.delta", "delta": "DONE"}
            item = {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "DONE"}]}
        yield {"type": "response.output_item.done", "output_index": 0, "item": item}
        if not short:
            yield {"type": "response.completed", "response": {"status": "completed", "output": [item],
                   "usage": {"input_tokens": 10, "output_tokens": 2}}}
    elif protocol == "openai":
        delta = {"content": "DONE"}
        if tool:
            fn = {"name": name, "arguments": json.dumps(args)}
            delta = {"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": fn}]}
        yield {"choices": [{"delta": delta}], "usage": {"prompt_tokens": 10, "completion_tokens": 2}}
        if not short:
            yield "[DONE]"
    else:
        yield {"type": "message_start", "message": {"usage": {"input_tokens": 10}}}
        if tool:
            block = {"type": "tool_use", "id": call_id, "name": name, "input": args}
            yield {"type": "content_block_start", "index": 0, "content_block": block}
            yield {"type": "content_block_stop", "index": 0}
        else:
            yield {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "DONE"}}
        if not short:
            yield {"type": "message_delta", "usage": {"output_tokens": 2}}
            yield {"type": "message_stop"}


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, body, code=200):
        stream = isinstance(body, str)
        payload = (body if stream else json.dumps(body)).encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        run = self.server.run_state
        if self.path == "/list":
            name = "task_plan" if run.case == "plan" else "deliver"
            return self.reply({"tools": [{"name": name, "description": "Local fixture"}],
                               "checkpoint": run.case == "follow_up"})
        if self.path == "/checkpoint":
            if run.case != "follow_up" or len(run.requests) != 1:
                return self.reply(None)
            receipt = "local-receipt"
            if body == {"wait": False}:
                return self.reply({"receipt": receipt, "text": "Also show the live delivery total."})
            run.received = body == {"received": receipt}
            return self.reply(run.received)
        if self.path == "/call":
            if body["name"] == "task_plan" and run.case == "plan":
                run.plans.append(body["arguments"]["steps"])
                return self.reply({"ok": True, "result": {"status": "shown"}})
            if body["name"] != "deliver":
                return self.reply({"ok": False, "error": "unknown fixture tool"})
            run.mailbox.append(body["arguments"])
            return self.reply({"ok": True, "result": {"receipt": MARK}})
        if run.protocol == "responses":
            if (self.path != "/v1/responses" or "messages" in body or body.get("store") is not False
                    or not body.get("input") or any("name" not in t for t in body.get("tools", []))):
                return self.reply({"error": {"message": "invalid Responses request"}}, 400)
        if run.warming:
            self.reply("".join("data: " + (f if isinstance(f, str) else json.dumps(f)) + "\n\n"
                               for f in frames(run.protocol, 0, None, False)))
            return
        prompt = json.dumps([body.get("system", body.get("instructions")), body.get("systemInstruction"),
                             body.get("messages", body.get("contents", body.get("input")))])
        case = run.case
        run.requests.append(prompt)
        n = len(run.requests)
        if case == "model_failure" or (case == "error_resume" and n == 2):
            return self.reply({"error": {"message": "fixture failure"}}, 403)
        if (case == "compress" and n == 3) or (case == "plan" and n in (5, 8)):
            return self.reply({"error": {"message": "prompt is too long"}}, 400)
        if case.endswith("restart") and n == 2:
            # The subprocess is killed while waiting for the next model response.
            run.waiting.set()
            run.release.wait(10)
            return
        action = None
        if case == "cycle":
            action = READ if n % 2 else ("read_file", {"path": "b.txt"})
        elif case == "plan":
            if n == 1:
                action = ("task_plan", {"steps": [{"text": "old-approach", "status": "in_progress"}]})
            elif n == 2:
                action = ("read_file", {"path": "missing.txt"})
            elif n == 3 and "revise" in prompt.lower():
                action = ("task_plan", {"steps": [{"text": "diagnosed", "status": "completed"},
                                                   {"text": "revised-approach", "status": "in_progress"}]})
            elif n in (4, 6):
                action = READ
            elif n == 7:
                action = ("read_file", {"path": "b.txt"})
        elif case in ("mail_restart", "follow_up"):
            if n == 1 or (n == 3 and MARK not in prompt):
                action = ("deliver", {"message": "fixture"})
        elif case == "edit" and n == 2:
            action = ("edit_file", {"path": "a.txt", "old_string": MARK, "new_string": "updated"})
        elif case == "compress" and n == 2:
            action = ("read_file", {"path": "b.txt"})
        elif case == "missing" or (case == "false_done" and n == 1):
            action = ("read_file", {"path": "missing.txt"})
        elif case == "changed" and n <= 7:
            (run.workspace / "a.txt").write_text(f"{MARK} {n}", encoding="utf-8")
            action = READ
        elif case == "replan" and "other-result" in prompt:
            action = None
        elif case == "replan" and "No progress" in prompt:
            action = ("read_file", {"path": "b.txt"})
        elif n == 1 or case in ("repeat", "replan"):
            action = READ
        short = case == "retry" and n == 2
        # Count each complete response, including ones before a killed process.
        if not short:
            run.tokens += 12
        events = frames(run.protocol, n, action, short)
        self.reply("".join("data: " + (f if isinstance(f, str) else json.dumps(f)) + "\n\n" for f in events))


class Trial:
    def __init__(self, root, protocol, case):
        self.protocol, self.case = protocol, case
        self.warming = False
        self.tokens = 0
        self.workspace = root / "workspace"
        self.workspace.mkdir()
        self.initial = "A" * 1536 + "\n" + MARK
        (self.workspace / "a.txt").write_text(self.initial, encoding="utf-8")
        (self.workspace / "b.txt").write_text("other-result", encoding="utf-8")
        self.mailbox, self.requests, self.plans = [], [], []
        self.waiting, self.release = threading.Event(), threading.Event()

    def execute(self, binary, root, url):
        gemini = self.protocol == "gemini"
        engine = ["gemini-bridge"] if gemini else ["api-bridge", "--protocol", self.protocol]
        args = [binary, *engine, "--model", "gemini-fixture", "--base-url", url + "/v1",
                "--access", "workspace", "--offline-commands", "--sessions-dir", root / "history"]
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "LANG") if k in os.environ}
        env.update(HOME=str(root), USERPROFILE=str(root), TMPDIR=str(root), GENMUBOT_HOME=str(root / "data"),
                   GENMUBOT_GEMINI_CREDENTIAL="local-fixture", NO_PROXY="127.0.0.1")
        if self.case in ("mail_restart", "plan", "follow_up"):
            lease = root / "mock.json"
            lease.write_text(json.dumps({"endpoint": url, "token": "a" * 64}), encoding="utf-8")
            args.extend(["--lease", lease])
        opts = dict(cwd=self.workspace, env=env, text=True, encoding="utf-8",
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        output = ""
        started = time.perf_counter()
        if self.case == "error_resume":
            first = subprocess.run(args, input="Read the document.", timeout=10, **opts)
            output = first.stdout
            sid = events(output)[-1].get("session_id")
            if sid:
                args += ["--resume", sid]
        if self.case.endswith("restart"):
            if self.case != "first_restart":
                self.warming = True
                seed = subprocess.run(args, input="Start a session.", timeout=10, check=True, **opts)
                self.warming = False
                args += ["--resume", events(seed.stdout)[-1]["session_id"]]
            with subprocess.Popen(args, stdin=subprocess.PIPE, **opts) as proc:
                try:
                    proc.stdin.write("Complete the task once.")
                    proc.stdin.close()
                    proc.stdin = None
                    if not self.waiting.wait(5):
                        raise RuntimeError("Did not receive the post-tool request")
                finally:
                    if proc.poll() is None:
                        proc.kill()
                    output, _ = proc.communicate(timeout=5)
                    self.release.set()
            if self.case == "first_restart":
                args += ["--resume", events(output)[0]["session_id"]]

        result = subprocess.run(args, input="Continue the task. Keep original files unchanged unless asked to edit.",
                                timeout=15, **opts)
        elapsed = round((time.perf_counter() - started) * 1000, 3)
        lines = events(output + result.stdout)
        if not lines or lines[-1].get("type") != "result":
            lines.append({"type": "result", "subtype": "missing_terminal"})
        return self.grade(lines, elapsed)

    def grade(self, lines, elapsed):
        tools = [block for event in lines if event.get("type") == "user"
                 for block in event["message"]["content"] if block["type"] == "tool_result"]
        calls = [e["runtime"] for e in lines if e.get("runtime")]
        result = lines[-1]
        case, count = self.case, len(tools)
        last = self.requests[-1]
        file = (self.workspace / "a.txt").read_text(encoding="utf-8")
        success = result.get("subtype") == "success"
        failures = sum(t.get("is_error", False) for t in tools)
        traced_tokens = sum((c.get("usage") or {}).get(k, 0) for c in calls
                            for k in ("input_tokens", "output_tokens"))
        if case in ("repeat", "missing", "cycle"):
            outcome = result.get("subtype") == "error_no_progress" and count == (10 if case == "cycle" else 5)
        elif case == "plan":
            outcome = (success and len(self.plans) == 2 and failures == 1 and len(self.requests) == 9
                       and all(s in last for s in ("revised-approach", "diagnosed", MARK, "other-result",
                                                  "Keep original files unchanged")))
        elif case == "model_failure":
            outcome = result.get("subtype") == "error_during_execution" and count == 0 and not result.get("session_id")
        elif case == "follow_up":
            results = [e for e in lines if e.get("type") == "result"]
            outcome = (success and len(results) == 1 and bool(result.get("session_id"))
                       and getattr(self, "received", False) and "local-receipt" not in last
                       and self.mailbox == [{"message": "fixture"}] and len(self.requests) == 2 and count == 1
                       and last.count("Also show the live delivery total.") == 1
                       and all(text in last for text in (MARK, "Keep original files unchanged")))
        elif case == "error_resume":
            results = [e for e in lines if e.get("type") == "result"]
            outcome = (success and len(results) == 2 and results[0].get("is_error")
                       and bool(results[0].get("session_id")) and results[0]["session_id"] == result.get("session_id")
                       and count == 1 and MARK in last)
        elif case == "false_done":
            outcome = MARK in last and failures == 0
        elif case == "mail_restart":
            outcome = success and self.mailbox == [{"message": "fixture"}] and MARK in self.requests[2]
        elif case == "retry":
            outcome = success and count == 1 and MARK in last and len(self.requests) == 3
        elif case == "edit":
            outcome = success and file == self.initial.replace(MARK, "updated") and count == 2
        elif case == "changed":
            outcome = success and count == 7 and f"{MARK} 7" in last
        elif case in ("compress", "replan"):
            outcome = (success and MARK in last and "other-result" in last
                       and count == (2 if case == "compress" else 4))
        else:
            outcome = success and count == 1 and MARK in last
        # A deliberately false success is the negative control for the grader.
        control = case == "false_done"
        passed = success and not outcome and failures == 1 if control else outcome
        if case != "edit":
            passed &= file == (f"{MARK} 7" if case == "changed" else self.initial)
        retries = sum(c["retries"] for c in calls)
        traced = (len(calls) + retries == len(self.requests) - int(case.endswith("restart"))
                  and traced_tokens == self.tokens
                  and all(c["duration_ms"] >= 0 for c in calls)
                  and all(t.get("duration_ms", -1) >= 0 for t in tools))
        return dict(protocol=self.protocol, case=case, passed=passed, completed=outcome,
                    guard=case in GUARDS, recovery=case in RECOVERY, trace_ok=traced, requests=len(self.requests), steps=count, failures=failures,
                    deliveries=len(self.mailbox), status=result["subtype"], latency_ms=elapsed,
                    tokens=self.tokens, cost_usd=0, retries=retries if calls else None, traced=len(calls),
                    tool_timings=sum("duration_ms" in t for t in tools))


def events(text):
    return [json.loads(line) for line in text.splitlines() if line.startswith("{")]


def run(binary, protocols, cases, runs):
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        url = f"http://127.0.0.1:{server.server_port}"
        worker = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
        worker.start()
        try:
            for _ in range(runs):
                for protocol in protocols:
                    for case in cases:
                        with tempfile.TemporaryDirectory() as directory:
                            root = Path(directory)
                            trial = server.run_state = Trial(root, protocol, case)
                            yield trial.execute(binary, root, url)
        finally:
            server.shutdown()
            worker.join()


def recorded(path):
    """Grade real runs offline. Expectations come from the test owner, never the reply."""
    base = path.resolve(strict=True).parent
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        data = json.loads(line)
        expected = data["expected_sha256"]
        ms = data["latency_ms"]
        if (not expected or not isinstance(expected, dict) or not isinstance(ms, (float, int))
                or isinstance(ms, bool) or not math.isfinite(ms) or ms < 0):
            raise ValueError(f"Invalid task record at line {number}")
        passed = data["status"] == "completed"
        for file, digest in expected.items():
            artifact = (base / file).resolve()
            if (Path(file).is_absolute() or base not in artifact.parents
                    or not isinstance(digest, str) or len(digest) != 64
                    or any(c not in "0123456789abcdef" for c in digest)):
                raise ValueError(f"Invalid artifact specification at line {number}")
            if not artifact.is_file():
                passed = False
                continue
            checksum = hashlib.sha256()
            with artifact.open("rb") as source:
                for chunk in iter(lambda: source.read(65536), b""):
                    checksum.update(chunk)
            passed &= checksum.hexdigest() == digest
        steps = data["trace"]["steps"]
        calls = data["trace"].get("model_calls", [])
        usage = [call.get("usage") or {} for call in calls]
        def total(items, key):
            values = [item.get(key) for item in items]
            if not values or None in values:
                return None
            if any(isinstance(v, bool) or not isinstance(v, (int, float))
                   or not math.isfinite(v) or v < 0 for v in values):
                raise ValueError(f"Invalid {key} at line {number}")
            return sum(values)

        yield dict(case=f"record-{number}", protocol="recorded", passed=passed, completed=passed,
                   recovery=data.get("recovery") is True, guard=False, latency_ms=ms,
                   steps=len(steps), failures=sum(step["status"] == "failed" for step in steps),
                   tokens=total(usage, "tokens"), cost_usd=total(usage, "cost"),
                   retries=total(calls, "retries"), traced=len(calls))


def summarize(rows):
    targets = [r for r in rows if not r["guard"]]
    recoveries = [r for r in targets if r["recovery"]]
    steps = sum(r["steps"] for r in rows)
    times = sorted(r["latency_ms"] for r in rows)

    def rate(xs):
        return round(sum(r["passed"] for r in xs) / len(xs), 4) if xs else None

    def total(key):
        return sum(r[key] for r in rows) if all(r[key] is not None for r in rows) else None

    return dict(trials=len(rows), passed=sum(r["passed"] for r in rows),
                tasks=len(targets), task_success_rate=rate(targets),
                recovery_tasks=len(recoveries), recovery_rate=rate(recoveries),
                tool_error_rate=round(sum(r["failures"] for r in rows) / steps, 4) if steps else None,
                median_ms=round(statistics.median(times), 4), p95_ms=times[math.ceil(len(times) * .95) - 1],
                steps=steps, tokens=total("tokens"), cost_usd=total("cost_usd"),
                retries=total("retries"), failures=Counter(r["case"] for r in rows if not r["passed"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument("--records", type=Path, help="Grade saved outcomes and step traces from a JSONL file")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--protocol", choices=PROTOCOLS, action="append")
    parser.add_argument("--case", choices=CASES, action="append", dest="cases")
    parser.add_argument("--require-trace", action="store_true", help="Fail on incomplete model/tool timing")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.runs <= 0:
        parser.error("--runs must be positive")
    if bool(args.records) == bool(args.binary):
        parser.error("Give a binary or --records")
    if args.records:
        if args.protocol or args.cases or args.require_trace:
            parser.error("Protocol, case and timing checks apply to the executable only")
        rows = list(recorded(args.records))
    else:
        rows = list(run(args.binary.resolve(strict=True), args.protocol or PROTOCOLS, args.cases or CASES, args.runs))
        for row in rows:
            if args.require_trace and not row["trace_ok"]:
                row["passed"] = False
    if not rows:
        parser.error("No task results")
    summary = summarize(rows)
    if args.output:
        args.output.write_text(json.dumps(dict(summary=summary, trials=rows), indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return int(summary["passed"] != len(rows))


if __name__ == "__main__":
    raise SystemExit(main())
