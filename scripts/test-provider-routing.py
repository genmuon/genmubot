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

# The same catalogue is visible via both API formats. Older entries only have an ID.
MIXED = {
    "claude-opus-5-5": ("messages", []),
    "gpt-6.3-astra": ("chat/completions", []),
    "relay-alias": ("responses", ["openai-response"]),
    "gpt-mapped": ("messages", ["anthropic"]),
    "claude-mapped": ("chat/completions", ["openai"]),
    "gpt-single": ("messages", []),
    "claude-single": ("chat/completions", []),
    "gpt-responses": ("responses", []),
    "multi": ("responses", ["openai", "openai-response"]),
    "gpt-missing": (None, []),
    "gpt-declared": (None, ["anthropic"]),
}


class Provider(runtime["Fixture"]):
    def do_GET(self):
        if self.path.startswith("/refresh/"):
            return self.reply({"data": [{"id": m} for m in self.server.available]})
        if self.path.startswith(("/single/", "/only-responses/", "/alias/")):
            name = "other-model" if self.path.startswith("/alias/") else "gpt-only"
            return self.reply({"data": [{"id": name}]})
        if self.path.startswith(("/mixed/", "/v1/")):
            if self.server.catalogue:
                bearer = self.headers.get("Authorization") == "Bearer fixture-key"
                messages = self.headers.get("x-api-key") == "fixture-key"
                assert bearer != messages
                self.server.probes.append("codex" if bearer else "claude")
                if self.server.probes[-1] != self.server.catalogue:
                    return self.reply({}, 401)
            return self.reply({"data": [
                {"id": model, "supported_endpoint_types": types} if types else {"id": model}
                for model, (_, types) in MIXED.items()
            ]})
        self.reply({"data": [{"id": "fixture-model"}]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        if self.path.startswith("/only-responses/") and not self.path.endswith("/responses"):
            return self.reply({}, 404)
        if self.path.startswith("/alias/") and not self.path.endswith("/messages"):
            return self.reply({}, 404)
        if self.path.startswith(("/mixed/", "/v1/")):
            endpoint = MIXED[body["model"]][0]
            if not endpoint or self.path not in ("/mixed/v1/" + endpoint, "/v1/" + endpoint):
                return self.reply({"error": {"type": "not_found_error"}}, 404)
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
        form = dict(name=name, engine=engine, base_url=address)
        if name == "mixed":
            form["api_key"] = "fixture-key"
        return api("vendors", form)["id"]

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

        for expected, prefix in (("codex", "/mixed/v1"), ("claude", "")):
            upstream.catalogue = expected
            upstream.probes = []
            address = f"http://127.0.0.1:{upstream.server_port}{prefix}"
            calls.clear()
            saved = api("vendors", {"base_url": address, "api_key": "fixture-key"})
            assert saved["name"] == "127.0.0.1" and saved["engine"] == expected
            assert upstream.probes == (["codex"] if expected == "codex" else ["codex", "claude"])
            assert not calls and "fixture-key" not in json.dumps(saved)
            key = bot(expected, saved["id"])
            before = len(upstream.probes)
            for model in ("claude-opus-5-5", "gpt-6.3-astra", "claude-opus-5-5"):
                api(f"bots/{key}", {"model": model}, "PATCH")
                assert not turn(key, f"Auto {expected} {model}")
                assert [(p, b["model"]) for p, b in calls] == [((prefix or "/v1") + "/" + MIXED[model][0], model)]
            assert len(upstream.probes) == before
            calls.clear()
            api("vendors/" + saved["id"], {"base_url": address, "name": "Renamed"}, "PATCH")
            assert not calls and upstream.probes[before:] == [expected]
        upstream.catalogue = None

        mixed = {}
        for default in ("claude", "codex"):
            key = mixed[default] = bot(default, vendor("mixed", default, "/v1"))
            previous = None
            for model in ("claude-opus-5-5", "gpt-6.3-astra", "claude-opus-5-5",
                          "relay-alias", "gpt-mapped", "claude-mapped"):
                api(f"bots/{key}", {"model": model}, "PATCH")
                prompt = f"Use {model}"
                assert not turn(key, prompt)
                assert [(p, b["model"]) for p, b in calls] == [("/mixed/v1/" + MIXED[model][0], model)]
                if previous:
                    assert previous in json.dumps(calls[0][1])
                previous = prompt

        for default, model, paths in [
            ("claude", "gpt-single", ["chat/completions", "messages"]),
            ("codex", "claude-single", ["messages", "chat/completions"]),
            ("claude", "gpt-responses", ["chat/completions", "messages", "responses"]),
            ("claude", "multi", ["chat/completions", "responses"]),
        ]:
            key = mixed[default]
            api(f"bots/{key}", {"model": model}, "PATCH")
            assert not turn(key, f"Single protocol {model}")
            assert [(p, b["model"]) for p, b in calls] == [("/mixed/v1/" + p, model) for p in paths]

        for model, paths in [
            ("gpt-missing", ["chat/completions", "messages", "responses"]),
            ("gpt-declared", ["messages"]),
        ]:
            key = mixed["claude"]
            api(f"bots/{key}", {"model": model}, "PATCH")
            assert not turn(key, f"Missing {model}", expected="failed")
            assert [(p, b["model"]) for p, b in calls] == [("/mixed/v1/" + p, model) for p in paths]

        pinned = bot("claude", vendor("mixed", "claude", "/v1/messages"))
        api(f"bots/{pinned}", {"model": "gpt-6.3-astra"}, "PATCH")
        assert not turn(pinned, "Explicit Messages stays explicit", expected="failed")
        assert [p for p, _ in calls] == ["/mixed/v1/messages"]

        upstream.available = ["gpt-old", "gpt-new"]
        source = vendor("refresh", "codex", "/v1")
        existing = bot("codex", source)
        assert not turn(existing, "Before refresh")
        assert calls[-1][1]["model"] == "gpt-old"
        upstream.available = ["gpt-new"]
        address = f"http://127.0.0.1:{upstream.server_port}/refresh/v1"
        api("vendors/" + source, {"base_url": address}, "PATCH")
        assert not turn(existing, "After refresh")
        assert [(p, b["model"]) for p, b in calls] == [("/refresh/v1/chat/completions", "gpt-new")]
        assert "Before refresh" in json.dumps(calls[-1][1])

        # A single family or an opaque model ID must not make the request
        # depend on the presence of an unrelated local subscription.
        custom = []
        for name, paths in [
            ("single", ["chat/completions"]),
            ("only-responses", ["chat/completions", "responses"]),
            ("alias", ["chat/completions", "responses", "messages"]),
        ]:
            prefix = f"/{name}/v1"
            saved = api("vendors", {"base_url": f"http://127.0.0.1:{upstream.server_port}{prefix}"})
            assert saved["key_optional"] and not saved["has_key"]
            custom.append((bot(saved["engine"], saved["id"]), [prefix + "/" + p for p in paths]))
        custom.append((bot("codex", vendor("exact", "codex", "/v1/responses")), ["/exact/v1/responses"]))

        def check_custom(stage):
            for key, paths in custom:
                assert not turn(key, stage + " " + paths[0])
                assert [p for p, _ in calls] == paths
                if stage == "Installed":
                    assert "Clean" in json.dumps(calls[-1][1])

        check_custom("Clean")
        # This executable is discoverable but cannot answer. An API source
        # serving both families must not switch transports halfway through.
        codex = tools / "codex"
        codex.write_text("#!/bin/sh\ncase \"$*\" in *--version*) echo 'codex-cli 1.0'; exit 0;; esac\nexit 2\n")
        codex.chmod(0o700)
        wait_for(lambda: installed("codex"), "Codex install")
        check_custom("Installed")
        key = mixed["codex"]
        for model in ("claude-opus-5-5", "gpt-6.3-astra", "claude-opus-5-5"):
            api(f"bots/{key}", {"model": model}, "PATCH")
            assert not turn(key, "With CLI installed " + model)
            assert [p for p, _ in calls] == ["/mixed/v1/" + MIXED[model][0]]
        codex.unlink()

        key = bot("claude", vendor("switch", "claude", "/anthropic"))
        assert not turn(key, "Before CLI") and len(calls) == 1
        cli = tools / "claude"
        record = work / "invocations"
        cli.write_text(FAKE_CLI.replace("@record", shlex.quote(str(record))))
        cli.chmod(0o700)
        wait_for(installed, "CLI install")
        api(f"bots/{mixed['claude']}", {"model": "claude-opus-5-5"}, "PATCH")
        assert not turn(mixed["claude"], "With Claude CLI installed")
        assert [p for p, _ in calls] == ["/mixed/v1/messages"] and not record.exists()
        assert not turn(key, "Start CLI") and not calls
        args = record.read_text()
        assert "Before CLI" in args and "Start CLI" in args and "--resume" not in args
        assert not turn(key, "Resume CLI") and "--resume fixture-cli" in record.read_text()
        cli.unlink()
        wait_for(lambda: not installed(), "CLI removal")
        assert not turn(key, "Return to API") and len(calls) == 1
        assert "Resume CLI" in json.dumps(calls[0][1]) and "DONE-CLI" in json.dumps(calls[0][1])

        # A terminal sign-out must invalidate both login and model caches.
        token = work / ".gemini" / "antigravity-cli" / "antigravity-oauth-token"
        token.parent.mkdir(parents=True, exist_ok=True)
        token.touch()
        agy = tools / "agy"
        agy.write_text("""#!/bin/sh
case "$1" in
    --version) echo 1.5.0 ;;
    models)
        echo x >>"$HOME/model-checks"
        test -e "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" || exit 1
        printf 'sample-model\\tSample Model\\n' ;;
esac
""")
        agy.chmod(0o700)
        wait_for(lambda: installed("antigravity"), "Antigravity install")

        def agy_ready():
            row = next(r for r in api("providers")["providers"] if r["id"] == "antigravity")
            assert row["signed_in"] == bool(row["models"])
            return row["signed_in"]

        assert agy_ready() and agy_ready()
        assert (work / "model-checks").read_text() == "x\n"
        token.unlink()
        assert not agy_ready()
        token.touch()
        assert agy_ready()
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
        service.catalogue = None
        service.refusal = 0
        service.pending = threading.Event()
        service.release = threading.Event()
        service.release.set()
        threading.Thread(target=service.serve_forever, daemon=True).start()
        try:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp).resolve(), service)
        finally:
            service.shutdown()
