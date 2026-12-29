"""A real loopback server with no user credentials or access to an existing workbench."""

import json
import os
import socket
import subprocess
import time
import urllib.error
import urllib.request
from contextlib import contextmanager


def wait_for(check, label):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError(f"Timeout waiting for {label}")


@contextmanager
def workbench(binary, work):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    headers = {"Content-Type": "application/json", "Origin": origin}
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    tools = work / "bin"
    tools.mkdir(exist_ok=True)
    env = dict(HOME=str(work), GENMUBOT_PORT=str(port), TMPDIR=str(work), PATH=f"{tools}:/usr/bin:/bin",
               LANG="en_US.UTF-8", SHELL="/bin/sh", NO_PROXY="127.0.0.1,localhost",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")
    if os.name == "nt":
        root = os.environ["SystemRoot"]
        env.update(SystemRoot=root, USERPROFILE=str(work), TEMP=str(work), TMP=str(work),
                   APPDATA=str(work / "Roaming"), LOCALAPPDATA=str(work / "Local"),
                   PATH=f"{tools};{root}\\System32;{root}")
    server = subprocess.Popen([binary], cwd=work, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def api(path, data=None, method=None, *, disconnect=False):
        payload = None if data is None else json.dumps(data).encode()
        request = urllib.request.Request(f"{origin}/api/{path}", payload, method=method, headers=headers)
        with opener.open(request, timeout=10) as response:
            if not disconnect:
                return json.load(response)

    def bootstrap():
        assert server.poll() is None, "fixture server exited"
        try:
            return api("bootstrap")
        except urllib.error.URLError:
            return None

    try:
        headers["x-csrf-token"] = wait_for(bootstrap, "server")["csrf_token"]
        yield api, server
    finally:
        server.terminate()
        try:
            server.wait(5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


if __name__ == "__main__":
    import sys
    import tempfile
    from pathlib import Path

    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        with workbench(binary, work) as (api, _):
            bot = api("bots?quiet=true", {"name": "Package test"})
            assert bot["access"] == ("read_only" if os.name == "nt" else "full")
            api("bots/" + bot["id"], {"access": "workspace"}, "PATCH")
        with workbench(binary, work) as (api, _):
            saved = [b for b in api("bots")["bots"] if b["id"] == bot["id"]]
            assert len(saved) == 1 and saved[0]["access"] == "workspace"
    print("Packaged server started and reopened an isolated workbench.")
