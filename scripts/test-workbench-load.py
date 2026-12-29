#!/usr/bin/env python3
"""Repeat overlapping real workbench turns with deterministic, local model responses."""

import argparse
import json
import math
import runpy
import subprocess
import tempfile
import threading
import time
import uuid
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from http.server import ThreadingHTTPServer
from pathlib import Path

from workbench_fixture import wait_for, workbench

runtime = runpy.run_path(str(Path(__file__).with_name("eval-runtime.py")))


class Model(runtime["Fixture"]):
    def do_GET(self):
        self.reply({"data": [{"id": "fixture-model"}]})

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        # Leave the other Bots unblocked while the first request is in flight.
        if not self.server.running.is_set():
            self.server.running.set()
            if not self.server.release.wait(20):
                return self.reply({}, 503)
        time.sleep(self.server.delay)
        try:
            self.reply(self.server.stream)
        except (BrokenPipeError, ConnectionResetError):
            # The deliberate mid-turn restart closes this connection.
            pass


def rss(pid):
    status = Path(f"/proc/{pid}/status")
    if status.exists():
        return int(status.read_text().split("VmRSS:")[1].split()[0])
    return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)]))


def summary(samples):
    values = sorted(samples)
    return {key: round(values[math.ceil(len(values) * fraction) - 1], 2)
            for key, fraction in (("median", .5), ("p95", .95), ("max", 1))}


def exercise(binary, work, model, rounds, bots):
    timings = defaultdict(list)
    memory = []
    missing = 0

    def measure(kind, function, *args, **kwargs):
        start = time.monotonic()
        result = function(*args, **kwargs)
        timings[kind].append(1000 * (time.monotonic() - start))
        return result

    def send(key, body, **kwargs):
        return measure("send", api, key + "/messages", body, **kwargs)

    def receipt(key, body):
        query = key + "/messages?status=true&request_id=" + body["request_id"]
        return measure("receipt", api, query)

    def chat(key):
        return measure("chat", api, key + "/chat?latest=true")

    def body(text, **kwargs):
        return dict(content=text, request_id=str(uuid.uuid4()), **kwargs)

    def verify(key, pairs):
        def completed():
            results = [receipt(key, packet) for packet, _ in pairs]
            assert [result["task_id"] for result in results] == [task for _, task in pairs]
            statuses = [r["status"] for r in results]
            assert set(statuses) <= {"queued", "running", "completed"}, statuses
            return results if all(s == "completed" for s in statuses) else None

        done = wait_for(completed, "durable task outcomes")
        assert all(not item.get("message", {}).get("queue") for item in done)
        page = chat(key)
        assert not page["queued"]
        visible = [e["task_id"] for e in page["entries"] if e["kind"] == "user_message"]
        expected = [task for _, task in pairs]
        assert [task for task in visible if task in expected] == expected, (visible, expected)

    start = time.monotonic()
    with workbench(binary, work) as (api, server), ThreadPoolExecutor(bots) as pool:
        timings["startup"].append(1000 * (time.monotonic() - start))
        address = f"http://127.0.0.1:{model.server_port}/v1/chat/completions"
        vendor = api("vendors", dict(name="Loopback", engine="codex", base_url=address))["id"]
        keys = []
        for i in range(bots):
            key = "bots/" + api("bots?quiet=true", dict(name=f"Bot {i}", provider="codex", vendor=vendor))["id"]
            api(key, dict(access="full"), "PATCH")
            keys.append(key)

        for turn in range(rounds):
            started = time.monotonic()
            model.running.clear()
            model.release.clear()
            main, *others = keys
            root = body(f"Round {turn}")
            current = send(main, root)["task"]["id"]
            pairs = [(root, current)]
            try:
                assert model.running.wait(15), "model did not start"
                pending = []
                for key in others:
                    item = body(f"Parallel {turn}")
                    pending.append((key, item, pool.submit(send, key, item)))
                for index in range(3):
                    packet = body(f"Update {turn}-{index}", expected_task=current)
                    # Drop the response on the wire. Another client recovers from the receipt.
                    send(main, packet, disconnect=True)
                    ack = receipt(main, packet)
                    assert ack["status"] == "queued"
                    assert "content" not in ack.get("message", {})
                    replay = send(main, packet)
                    assert replay["task"]["id"] == ack["task_id"]
                    if any(not m.get("queue") or m.get("follow_up") != current
                           for m in (ack.get("message", {}), replay["message"])):
                        missing += 1
                    pairs.append((packet, ack["task_id"]))
                assert [m["task"] for m in chat(main)["queued"]] == [t for _, t in pairs[1:]]
            finally:
                model.release.set()
            checks = [pool.submit(verify, key, [(item, future.result()["task"]["id"])])
                      for key, item, future in pending]
            verify(main, pairs)
            for check in checks:
                check.result()
            timings["burst"].append(1000 * (time.monotonic() - started))
            memory.append(rss(server.pid))
            keys.append(keys.pop(0))

    start = time.monotonic()
    with workbench(binary, work) as (api, _):
        timings["restart"].append(1000 * (time.monotonic() - start))
        verify(main, pairs)
        assert send(main, pairs[-1][0])["task"]["id"] == pairs[-1][1]
        verify(main, pairs)

        # Restart once more, this time while the first turn is still running. It must
        # not be re-executed, and none of the accepted updates may vanish with it.
        model.running.clear()
        model.release.clear()
        active = body("Interrupted")
        task = send(main, active)["task"]["id"]
        assert model.running.wait(15), "no turn to interrupt"
        waiting = []
        for index in range(3):
            packet = body(f"Carry over {index}", expected_task=task)
            waiting.append((packet, send(main, packet)["task"]["id"]))
        assert [m["task"] for m in chat(main)["queued"]] == [t for _, t in waiting]

    model.release.set()
    with workbench(binary, work) as (api, _):
        result = receipt(main, active)
        assert result["status"] == "interrupted" and result["task_id"] == task, result
        verify(main, waiting)
        assert send(main, active)["task"]["id"] == task
        assert receipt(main, active)["status"] == "interrupted"
        verify(main, waiting)

    bursts = timings["burst"]
    span = max(1, rounds // 10)
    print(json.dumps(dict(rounds=rounds, bots=bots, messages=(bots + 3) * rounds,
                          interrupted=1, resumed=len(waiting), first=summary(bursts[:span]), last=summary(bursts[-span:]),
                          missing_delivery=missing, ms={k: summary(v) for k, v in timings.items()},
                          rss_kib=dict(first=memory[0], mid=memory[rounds // 2], last=memory[-1], peak=max(memory)))))
    assert not missing, "the server lost follow-up state on receipt or replay"


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("binary", type=Path)
    args.add_argument("--rounds", type=int, default=2)
    args.add_argument("--bots", type=int, default=3)
    args.add_argument("--delay-ms", type=int, default=25)
    options = args.parse_args()
    if options.rounds < 1 or options.bots < 2 or options.delay_ms < 0:
        args.error("need at least 1 round, 2 Bots and nonnegative latency")
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
        model.running = threading.Event()
        model.release = threading.Event()
        model.release.set()
        model.delay = options.delay_ms / 1000
        model.stream = "".join("data: " + (f if isinstance(f, str) else json.dumps(f)) + "\n\n"
                               for f in runtime["frames"]("openai", 0, None, False))
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            exercise(options.binary.resolve(strict=True), Path(tmp).resolve(), model, options.rounds, options.bots)
        finally:
            model.release.set()
            model.shutdown()


if __name__ == "__main__":
    main()
