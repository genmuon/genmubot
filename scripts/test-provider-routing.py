#!/usr/bin/env python3
"""Exercise the coordinator, provider selection and bridge in an isolated personal server."""

import json
import runpy
import shlex
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid
from http.server import ThreadingHTTPServer
from pathlib import Path

runtime = runpy.run_path(str(Path(__file__).with_name("eval-runtime.py")))


class Provider(runtime["Fixture"]):
    def do_GET(self):
        self.reply({"data": [{"id": "fixture-model"}]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        if self.path.startswith("/primary/") and self.server.refusal:
            self.server.pending.set()
            if not self.server.release.wait(10):
                return
            status = self.server.refusal
            code = {400: "invalid_model", 429: "insufficient_quota", 503: "upstream_error"}[status]
            try:
                return self.reply({"error": {"code": code, "message": code}}, status)
            except (BrokenPipeError, ConnectionResetError):
                return  # Stopped while waiting for this response.
        protocol = "anthropic" if self.path.endswith("/messages") else (
            "responses" if self.path.endswith("/responses") else "openai"
        )
        frames = runtime["frames"](protocol, 0, None, False)
        self.reply("".join("data: " + (f if isinstance(f, str) else json.dumps(f)) + "\n\n" for f in frames))


def wait_for(check, label):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError(f"Timeout waiting for {label}")


def exercise(binary, work, upstream):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    headers = {"Content-Type": "application/json", "Origin": origin}
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    tools = work / "bin"
    tools.mkdir()
    env = dict(HOME=str(work), GENMUBOT_PORT=str(port), TMPDIR=str(work), PATH=f"{tools}:/usr/bin:/bin",
               LANG="en_US.UTF-8", SHELL="/bin/sh", NO_PROXY="127.0.0.1,localhost",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")
    server = subprocess.Popen([binary], cwd=work, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    calls = upstream.calls

    def api(path, data=None, method=None):
        payload = None if data is None else json.dumps(data).encode()
        request = urllib.request.Request(f"{origin}/api/{path}", payload, method=method, headers=headers)
        with opener.open(request, timeout=10) as response:
            return json.load(response)

    def bootstrap():
        assert server.poll() is None, "fixture server exited"
        try:
            return api("bootstrap")
        except urllib.error.URLError:
            return None

    def vendor(name, engine, path):
        address = f"http://127.0.0.1:{upstream.server_port}/{name}{path}"
        return api("vendors", dict(name=name, engine=engine, base_url=address))["id"]

    def bot(engine, source, backups=None):
        opts = dict(name="Fixture " + source, provider=engine, vendor=source)
        key = api("bots?quiet=true", opts)["id"]
        api(f"bots/{key}", dict(access="full", backups=backups or []), "PATCH")
        return key

    def turn(key, prompt, refusal=0, interrupt=None, expected="completed"):
        calls.clear()
        upstream.refusal = refusal
        upstream.pending.clear()
        if interrupt:
            upstream.release.clear()
        sent = api(f"bots/{key}/messages", dict(content=prompt, request_id=str(uuid.uuid4())))
        path = "tasks/" + sent["task"]["id"]
        if interrupt:
            try:
                assert upstream.pending.wait(10), "the primary never started"
                interrupt(path)
            finally:
                upstream.release.set()

        def terminal():
            events = api(path + "/events")["events"]
            if events and events[-1]["kind"] in ("failed", "error", "stopped", "interrupted", "completed"):
                return events

        events = wait_for(terminal, prompt)
        print(prompt, events[-1]["kind"], [path for path, _ in calls], flush=True)
        assert events[-1]["kind"] == expected, prompt
        return [e["data"]["vendor"] for e in events if e["kind"] == "fallback"]

    try:
        headers["x-csrf-token"] = wait_for(bootstrap, "server")["csrf_token"]
        first = vendor("primary", "codex", "/v1/chat/completions")
        second = vendor("backup", "claude", "/v1/messages")

        def installed(engine="claude"):
            return next(r["installed"] for r in api("bootstrap")["runners"] if r["id"] == engine)

        assert not installed("codex") and not installed(), "run in isolation without Claude Code or Codex"
        key = bot("codex", first, ["vendor:" + second])
        assert not turn(key, "Start")
        assert [path for path, _ in calls] == ["/primary/v1/chat/completions"]
        assert not turn(key, "Continue")
        assert "Start" in json.dumps(calls[0][1])
        # Simulate a moved workbench that only brought its visible conversation.
        saved, = (work / ".genmubot" / "data" / "api-sessions").rglob("*.json")
        saved.unlink()
        assert not turn(key, "Missing checkpoint")
        assert "Continue" in json.dumps(calls[0][1])
        assert turn(key, "Outage", 503) == [second]
        assert calls[-1][0] == "/backup/v1/messages" and "Continue" in json.dumps(calls[-1][1])
        assert not turn(key, "Recovered")
        assert "Outage" in json.dumps(calls[0][1])
        assert turn(key, "Quota", 429) == [second]
        assert len(calls) == 2
        assert not turn(key, "Invalid model", 400, expected="failed")
        assert len(calls) == 1
        assert not turn(key, "Stopped", 503, lambda path: api(path + "/stop", {}), "stopped")
        assert len(calls) == 1
        assert not turn(key, "Resume after stop") and len(calls) == 1

        def remove(_):
            api(f"bots/{key}", {"backups": []}, "PATCH")

        assert not turn(key, "Revoked", 503, remove, "failed")
        assert all(path.startswith("/primary/") for path, _ in calls)

        key = bot("codex", vendor("wire", "codex", "/v1/responses"))
        assert not turn(key, "Explicit Responses")
        assert calls[0][0] == "/wire/v1/responses" and "input" in calls[0][1]

        key = bot("claude", vendor("switch", "claude", "/anthropic"))
        assert not turn(key, "Before CLI") and len(calls) == 1
        cli = tools / "claude"
        record = work / "invocations"
        cli.write_text(FAKE_CLI.replace("@record", shlex.quote(str(record))))
        cli.chmod(0o700)
        wait_for(installed, "CLI install")
        assert not turn(key, "Start CLI") and not calls
        args = record.read_text()
        assert "Before CLI" in args and "Start CLI" in args and "--resume" not in args
        assert not turn(key, "Resume CLI") and "--resume fixture-cli" in record.read_text()
        cli.unlink()
        wait_for(lambda: not installed(), "CLI removal")
        assert not turn(key, "Return to API") and len(calls) == 1
        assert "Resume CLI" in json.dumps(calls[0][1]) and "DONE-CLI" in json.dumps(calls[0][1])
    finally:
        upstream.release.set()
        server.terminate()
        try:
            server.wait(5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


FAKE_CLI = r"""#!/bin/sh
case " $* " in
    *" --version "*) echo '2.1.200 (Claude Code)'; exit 0;;
    *" --output-format "*) ;;
    *) exit 1;;
esac
case " $* " in *" --input-format "*) IFS= read -r first;; esac
printf '%s\n' "$*" "$first" >> @record
printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture-cli"}' \
    '{"type":"assistant","message":{"content":[{"type":"text","text":"DONE-CLI"}]}}' \
    '{"type":"result","subtype":"success","is_error":false,"session_id":"fixture-cli","result":"DONE-CLI"}'
"""


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as service:
        service.calls = []
        service.refusal = 0
        service.pending = threading.Event()
        service.release = threading.Event()
        service.release.set()
        threading.Thread(target=service.serve_forever, daemon=True).start()
        try:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp).resolve(), service)
        finally:
            service.shutdown()
