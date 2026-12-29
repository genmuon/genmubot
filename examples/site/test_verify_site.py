"""Exercise the read-only site check without contacting a host."""
import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import verify_site


class SiteCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "news").mkdir()
        (self.root / "news/index.html").write_bytes(b"New article")
        (self.root / "banner.webp").write_bytes(b"new" * 40000)
        self.sha = "f" * 40
        self.flags = ["--root", str(self.root), "--origin", "https://site.example.org",
                      "news/index.html", "banner.webp"]
        self.client = self.enterContext(patch("verify_site.HTTPSConnection")).return_value

    def replies(self, last, status=200):
        first, second = io.BytesIO(b"New article"), io.BytesIO(last)
        first.status, second.status = 200, status
        self.client.getresponse.side_effect = [first, second]

    def test_all_files_are_checked_and_no_proof_is_emitted_without_a_public_commit(self):
        for proof in [False, True]:
            self.replies(b"new" * 40000)
            output = io.StringIO()
            args = ["--public-commit", self.sha] if proof else []
            with redirect_stdout(output):
                verify_site.main(self.flags + args)
            self.assertEqual(output.getvalue(), f"public-readback={self.sha}\n" if proof else "")
            requests = self.client.request.call_args_list[-2:]
            self.assertEqual([r.args[:2] for r in requests], [("GET", "/news/"), ("GET", "/banner.webp")])

    def test_older_partial_redirected_and_missing_files_cannot_assert_readback(self):
        for data, status in [(b"old", 200), (b"new", 200), (b"new" * 40000, 302),
                             (b"new" * 40000, 404), (b"new" * 40001, 200)]:
            self.replies(data, status)
            output = io.StringIO()
            with redirect_stdout(output), self.assertRaises(SystemExit):
                verify_site.main(self.flags + ["--public-commit", self.sha])
            self.assertEqual(output.getvalue(), "")

    def test_requires_a_single_https_origin_and_explicit_local_build_files(self):
        (self.root / "link").symlink_to(self.root / "banner.webp")
        for origin in ["http://site.example.org", "https://site.example.org/?q=x",
                       "https://member@site.example.org", "https://site.example.org/other"]:
            with self.assertRaises(SystemExit):
                verify_site.main(["--root", str(self.root), "--origin", origin, "banner.webp"])
        for path in ["../banner.webp", "news/../banner.webp", "/banner.webp", "link", "news", "missing"]:
            with self.assertRaises(SystemExit):
                verify_site.main(self.flags[:4] + [path])
        self.client.request.assert_not_called()


if __name__ == "__main__":
    unittest.main()
