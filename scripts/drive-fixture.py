#!/usr/bin/env python3
"""Press, type and take pictures in a running client through its inspection socket.

  drive-fixture.py SOCKET                      list what can be pressed or typed into
  drive-fixture.py SOCKET new-bot =hello       wait for the element with key `new-bot`, press it, then type `hello`
  drive-fixture.py SOCKET --snap OUT.png       save a picture to a new file inside the launcher's --directory
  drive-fixture.py SOCKET --size 480x800       resize the window
  drive-fixture.py SOCKET --quit               close the app and its server
"""
import json
import socket
import sys
import time


def main(path, steps):
    connection = socket.socket(socket.AF_UNIX)
    connection.settimeout(30)
    connection.connect(path)
    stream = connection.makefile("rw")
    count = 0

    def call(method, optional=False, **params):
        nonlocal count
        count += 1
        stream.write(json.dumps({"jsonrpc": "2.0", "id": count, "method": method, "params": params}) + "\n")
        stream.flush()
        for line in stream:
            reply = json.loads(line)
            if reply.get("id") == count:
                if "error" in reply and not optional:
                    sys.exit(f"{method} {params}: {reply['error']['message']}")
                return reply.get("result")
        sys.exit("the app closed the connection")

    def settle(seconds=1.5):
        # A window in the background draws a frame only when asked, so ask until the change is drawn.
        until = time.monotonic() + seconds
        frame = call("windows")["frame"]
        while time.monotonic() < until:
            frame = call("wait", frame=frame + 1, timeout=5)["frame"]

    def controls(node):
        if isinstance(node, dict):
            if node.get("key") and node.get("label") and node.get("role") in ("button", "textbox", "checkbox", "switch", "link", "menuitem", "tab"):
                yield node["key"], node["role"], node["label"]
            node = list(node.values())
        if isinstance(node, list):
            for child in node:
                yield from controls(child)

    steps = iter(steps)
    listed = True
    for step in steps:
        listed = False
        if step == "--snap":
            print(call("snap", path=next(steps))["path"])
        elif step == "--size":
            width, height = next(steps).split("x")
            call("window.resize", width=int(width), height=int(height))
        elif step == "--quit":
            call("quit", confirm=True)
            return
        elif step.startswith("="):
            call("input", event={"type": "type", "text": step[1:]})
        else:
            call("wait", key=step, timeout=20)
            call("action", optional=True, key=step, action="scrollIntoView", revision=call("find", key=step)["revision"])
            call("input", event={"key": step})
        settle()
    if listed:
        settle()
        for key, role, label in dict.fromkeys(controls(call("tree"))):
            print(f"{key}\t{role}\t{label}")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2:])
