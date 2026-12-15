"""Offline acceptance tests for the task record grader."""
import hashlib
import json
import runpy
import tempfile
import unittest
from pathlib import Path

grader = runpy.run_path(str(Path(__file__).with_name("eval-runtime.py")))


class Records(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.records = Path(folder.name) / "tasks.jsonl"
        self.expected = {"page.html": hashlib.sha256(b"ready").hexdigest()}
        self.record = dict(status="completed", recovery=True, latency_ms=37, expected_sha256=self.expected,
                           trace={"steps": [{"status": "failed"}, {"status": "done"}],
                                  "model_calls": [{"retries": 1, "usage": {"tokens": 12, "cost": 0.5}}]})

    def grade(self, *tasks):
        self.records.write_text("".join(json.dumps(item) + "\n" for item in tasks), encoding="utf-8")
        return grader["summarize"](list(grader["recorded"](self.records)))

    def test_require_completion_and_every_expected_artifact(self):
        path = self.records.with_name("page.html")
        for content in (None, b"wrong", b"ready"):
            if content:
                path.write_bytes(content)
            result = self.grade(self.record, dict(self.record, status="interrupted"))
            self.assertEqual(result["recovery_rate"], 0.5 if content == b"ready" else 0)
            self.assertEqual(result["cost_usd"], 1)
            self.assertEqual(result["tokens"], 24)
            self.assertEqual(result["retries"], 2)
            self.assertEqual(result["tool_error_rate"], 0.5)
        self.expected["missing"] = "0" * 64
        self.assertEqual(self.grade(self.record)["passed"], 0)

    def test_missing_trace_fields_stay_unknown(self):
        for calls in ([], [{}], [{"usage": {}}]):
            trace = {"steps": [], "model_calls": calls}
            result = self.grade(self.record, dict(self.record, trace=trace))
            for key in ("tokens", "cost_usd", "retries"):
                self.assertIsNone(result[key])

    def test_reject_invalid_contracts(self):
        for expected in ({}, {"../outside": "a" * 64}, {"page.html": "bad"}):
            with self.assertRaises(ValueError):
                self.grade(dict(self.record, expected_sha256=expected))


if __name__ == "__main__":
    unittest.main()
