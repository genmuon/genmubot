"""Package stand-in programs without the platform's own tools and check what the downloads carry."""
import contextlib
import json
import os
from pathlib import Path
import re
import runpy
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile

import bump

personal = runpy.run_path(str(bump.ROOT / "scripts/package-personal.py"))


def client_uses(path, pattern):
    """The name the client's own source has for something."""
    return re.search(pattern, (bump.ROOT / "client-rune/src" / path).read_text(encoding="utf-8"))[1]


class PersonalPackages(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)

    def call(self, name, *args):
        function = personal[name]
        with contextlib.chdir(bump.ROOT), mock.patch.dict(function.__globals__, run=lambda *_: None):
            function(*args)

    def deb(self):
        folder = self.work / "image/Genmubot Personal"
        folder.mkdir(parents=True)
        self.call("debian_package", folder, self.work / "unused.deb", "1.0.0", "amd64")
        return self.work / "deb"

    def package(self, platform, suffix, program):
        target = personal["TARGETS"][platform][0]
        info = json.dumps({"target": target, "version": next(bump.found())[2]})
        (self.work / "dist").mkdir(exist_ok=True)
        for name in ("GenmubotRune", "genmubot"):
            (self.work / "dist" / (name + suffix)).write_bytes(program)
        with (
            mock.patch.dict(os.environ, CARGO_TARGET_DIR=str(self.work), GITHUB_ACTIONS=""),
            mock.patch("subprocess.check_output", return_value=info),
        ):
            self.call("package", platform, self.work / "out")

    def windows(self, imports):
        self.package("windows-x64", ".exe", b"MZ %b\0" % imports)

    def test_the_linux_archive_names_no_account_of_its_builder(self):
        self.package("linux-x64", "", b"\x7fELF")
        with tarfile.open(self.work / "out/Genmubot-Personal-linux-x64.tar.gz") as copy:
            owners = {(entry.uid, entry.gid, entry.uname, entry.gname) for entry in copy}
            names = copy.getnames()
        self.assertEqual(owners, {(0, 0, "root", "root")})
        self.assertIn("Genmubot Personal/bin/genmubot", names)

    def test_a_windows_program_brings_its_c_runtime(self):
        self.windows(b"KERNEL32.dll")
        with self.assertRaisesRegex(SystemExit, "genmubot.exe needs the Visual C"):
            self.windows(b"VCRUNTIME140.dll")

    def test_the_windows_zip_brings_the_icon_of_its_notifications(self):
        self.windows(b"KERNEL32.dll")
        icon = client_uses("desktop/notifications.rs", r'folder\.join\("(.+?)"\)')
        with zipfile.ZipFile(self.work / "out/Genmubot-Personal-windows-x64.zip") as copy:
            self.assertTrue(copy.read(f"Genmubot Personal/{icon}").startswith(b"\x89PNG"))

    def test_the_deb_names_what_is_only_opened_at_run_time(self):
        control = (self.deb() / "DEBIAN/control").read_text().splitlines()
        fields = dict(line.split(": ", 1) for line in control)
        self.assertIn("libxkbcommon-x11-0", fields["Depends"].split(", "))
        self.assertIn("bubblewrap", fields["Recommends"].split(", "))

    def test_the_start_menu_shortcut_carries_the_notification_id(self):
        icons = (bump.ROOT / "scripts/package-personal.iss").read_text(encoding="utf-8").split("[Icons]")[1]
        app_id = client_uses("desktop/notifications.rs", r'const APP_ID: &str = "(.+?)"')
        self.assertIn(f'AppUserModelID: "{app_id}"', icons)

    def test_a_linux_desktop_finds_the_names_the_client_uses(self):
        share = self.deb() / "usr/share"
        personal["check_directory"](share.parent.parent)
        entry = (share / "applications/genmubot-personal.desktop").read_text().splitlines()
        self.assertIn("StartupWMClass=" + client_uses("app.rs", r'set_app_id\("(.+?)"\)'), entry)
        icon = client_uses("desktop/notifications.rs", r'"Genmubot",\s+0u32,\s+"(.+?)"')
        self.assertTrue((share / f"pixmaps/{icon}.png").is_file(), "notifications have no icon")


if __name__ == "__main__":
    unittest.main()
