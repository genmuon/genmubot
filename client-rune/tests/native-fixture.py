#!/usr/bin/env python3
"""Launch the Rune client and its server in an isolated profile, with a local account stand-in.

No credential environment, proxy, or real account is inherited. The server finds installed model
CLIs, but they start with an empty home and keychain, so they are signed out.
The local service also answers as a model with one fixed reply; its address is printed as `model_url`.
"""
import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import threading
import time
from urllib.parse import urlencode, urlsplit

parser = argparse.ArgumentParser()
parser.add_argument("--client", required=True, type=Path)
parser.add_argument("--server", required=True, type=Path)
parser.add_argument("--directory", required=True, type=Path)
parser.add_argument("--port", type=int, default=4429)
parser.add_argument("--existing-account", action="store_true")
parser.add_argument("--client-arg", action="append", default=[], help="An explicit Rune tooling argument; use --client-arg=--native for options")
args = parser.parse_args()
directory = args.directory.resolve()
marker = directory / "rune-offline-fixture.json"
if directory.exists() and not marker.exists():
    raise SystemExit("Refusing to reuse a directory not created by this offline fixture.")
directory.mkdir(parents=True, exist_ok=True)
bindir = directory / "bin"
bindir.mkdir(exist_ok=True)
profile = directory / "profile"
home = directory / "home"
home.mkdir(exist_ok=True)
data = profile / ".genmubot/data"
data.mkdir(parents=True, exist_ok=True)

# The server links the login keychain into its profile unless one is there.
(profile / "Library/Keychains").mkdir(parents=True, exist_ok=True)
git = shutil.which("git")
if git:
    link = bindir / "git"
    if not link.exists():
        link.symlink_to(git)
with sqlite3.connect(data / "usage.sqlite3") as db:
    db.execute("CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,at INTEGER NOT NULL,value TEXT NOT NULL) WITHOUT ROWID")
    db.execute("INSERT OR REPLACE INTO meta VALUES('prices',?,'{}')", [int(time.time())])
with sqlite3.connect(data / "genmubot.sqlite3") as db:
    db.execute("CREATE TABLE IF NOT EXISTS app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL)")
    db.execute("INSERT OR REPLACE INTO app_settings VALUES('rates',?)", [json.dumps({"at": int(time.time()), "rates": {"USD": 1, "JPY": 155, "CNY": 7}})])
marker.write_text(json.dumps({"purpose": "offline_native_acceptance", "port": args.port, "real_accounts": False}, indent=2) + "\n")


class AccountFixture(BaseHTTPRequestHandler):
    desktop = {}

    def log_message(self, fmt, *values):
        with (directory / "account-requests.log").open("a") as log:
            log.write(f"{self.command} {self.path}\n")

    def respond(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urlsplit(self.path).path
        if path in ("/fixture-google", "/fixture-apple") and self.desktop:
            self.desktop["code"] = path.removeprefix("/fixture-")
            self.send_response(303)
            self.send_header("Location", self.desktop["redirect_uri"] + "?" + urlencode({
                "code": self.desktop["code"], "state": self.desktop["state"],
            }))
            return self.end_headers()
        if self.path == "/api/v2/sdk/auth/configuration":
            return self.respond(200, {"email_code_enabled": True, "terms_version": "qa-terms", "privacy_version": "qa-privacy"})
        if self.path == "/v1/remote/desktop/hosts":
            return self.respond(200, {"hosts": []})
        if path == "/v1/models":
            return self.respond(200, {"object": "list", "data": [{"id": "fixture-model", "object": "model"}]})
        self.respond(404, {})

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or "{}")
        if self.path == "/api/v1/sdk/initialize":
            return self.respond(200, {"initialization_token": "fixture-init"})
        if self.path == "/api/v1/sdk/auth/refresh":
            if data.get("refresh_token") != "fixture-refresh":
                return self.respond(401, {"code": "GSDK-INVALID-CREDENTIALS"})
            return self.respond(200, self.session())
        if self.path == "/api/v2/sdk/auth/desktop/start":
            self.desktop.clear()
            self.desktop.update(data)
            return self.respond(200, {"url": f"http://127.0.0.1:{self.server.server_port}/fixture-{data.get('provider')}"})
        if self.path == "/api/v2/sdk/auth/desktop/exchange":
            verifier = data.get("code_verifier", "").encode()
            challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier).digest()).decode().rstrip("=")
            if data.get("code") != self.desktop.get("code") or challenge != self.desktop.get("code_challenge"):
                return self.respond(400, {"code": "GSDK-INVALID-CREDENTIALS"})
            provider = self.desktop.pop("code")
            return self.signed_in("fixture-rune-" + provider)
        if self.path == "/api/v2/sdk/auth/attempts" and data.get("email") == "rune@example.invalid":
            return self.respond(200, {"attempt": {"id": "qa", "email_hint": "r***@example.invalid"}, "caller_proof": "fixture-proof"})
        if self.path == "/api/v2/sdk/auth/attempts/qa/resend":
            return self.respond(200, {})
        if self.path == "/api/v2/sdk/auth/attempts/qa/verify":
            status = 200 if data.get("code") == "123456" else 422
            return self.respond(status, {"next_step": "complete"})
        if self.path == "/api/v2/sdk/auth/attempts/qa/complete":
            if not args.existing_account and data.get("consent", {}).get("accepted") is not True:
                return self.respond(409, {"code": "GSDK-AUTH-CONSENT-REQUIRED"})
            return self.signed_in("fixture-rune")
        if self.path == "/api/v1/sdk/auth/logout":
            return self.respond(200, {})
        if self.path == "/v1/chat/completions":
            return self.reply("This is a scripted reply.")
        self.respond(404, {})

    def reply(self, text):
        chunk = {"id": "fixture", "object": "chat.completion.chunk", "model": "fixture-model"}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for choice, usage in (({"delta": {"role": "assistant", "content": text}, "finish_reason": None}, None),
                              ({"delta": {}, "finish_reason": "stop"}, {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2})):
            self.wfile.write(f"data: {json.dumps(chunk | {'choices': [{'index': 0} | choice], 'usage': usage})}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def signed_in(self, account):
        return self.respond(200, {"outcome": "authenticated", "authentication": {
            "genmu_account": {"genmu_id": account, "contact": {"email": "rune@example.invalid"}},
            "session": self.session(),
        }})

    def session(self):
        # Refresh v1 returns this Session at the top level; sign-in v2 nests it.
        now = datetime.now(timezone.utc)
        return {"access_token": "fixture-access", "refresh_token": "fixture-refresh",
                "expires_at": (now + timedelta(hours=1)).isoformat(),
                "refresh_expires_at": (now + timedelta(days=1)).isoformat()}


cloud = ThreadingHTTPServer(("127.0.0.1", 0), AccountFixture)
threading.Thread(target=cloud.serve_forever, daemon=True).start()
cloud_url = f"http://127.0.0.1:{cloud.server_port}"
environment = {
    "PATH": str(bindir),
    # The client hands this home to its server as the place of the person's own CLI chats, sign-ins
    # and usage, so it is an empty one. The server's HOME is the separate explicit profile below.
    "HOME": str(home),
    # The inspection socket saves pictures only under the temporary directory.
    "TMPDIR": str(directory),
    "LANG": "zh_CN.UTF-8",
    "GENMUBOT_RUNE_HOME": str(profile),
    "GENMUBOT_PORT": str(args.port),
    "GENMUBOT_SERVER": str(args.server.resolve(strict=True)),
    "GENMU_SDK_URL": cloud_url,
    "GENMU_PRODUCT_CODE": "fixture-product",
    "GENMU_PRODUCT_KEY": "fixture-public-key",
    "GENMUBOT_REMOTE_URL": cloud_url,
    "GENMUBOT_MARKET_URL": cloud_url,
}
with (directory / "client.log").open("a") as log:
    process = subprocess.Popen([str(args.client.resolve(strict=True)), *args.client_arg], env=environment, stdout=log, stderr=subprocess.STDOUT)
    print(json.dumps({"pid": process.pid, "port": args.port, "model_url": cloud_url + "/v1"}), flush=True)
    try:
        raise SystemExit(process.wait())
    except KeyboardInterrupt:
        process.terminate()
        raise SystemExit(process.wait(timeout=10))
