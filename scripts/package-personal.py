"""Package the two public release binaries. Run from the repository root."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tarfile
import tempfile

import bump
from public_content import check_directory

# Check the actual server target before labeling a native build.
TARGETS = {
    "macos-arm64": ("aarch64-apple-darwin", "dmg"),
    "macos-x64": ("x86_64-apple-darwin", "dmg"),
    "windows-x64": ("x86_64-pc-windows-msvc", "zip"),
    "linux-x64": ("x86_64-unknown-linux-gnu", "tar.gz"),
    "linux-arm64": ("aarch64-unknown-linux-gnu", "tar.gz"),
}
NAME = "Genmubot Personal"


def run(*args):
    subprocess.run(args, check=True)


def mac_bundle(stage, build, version, arch):
    app = stage / (NAME + ".app")
    binaries = app / "Contents/MacOS"
    resources = app / "Contents/Resources"
    resources.mkdir(parents=True)
    shutil.copy("LICENSE", resources)
    with (app / "Contents/Info.plist").open("wb") as stream:
        plistlib.dump({
            "CFBundleExecutable": "GenmubotRune",
            "CFBundleIconFile": "Genmubot.icns",
            "CFBundleIdentifier": "com.genmuon.genmubot.personal",
            "CFBundleName": NAME,
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": version,
            "CFBundleVersion": version,
            "LSMinimumSystemVersion": "14.0",
            "NSHighResolutionCapable": True,
        }, stream)
    icons = stage.parent / "Genmubot.iconset"
    icons.mkdir()
    for size in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            pixels = str(size * scale)
            suffix = "@2x" if scale == 2 else ""
            run("sips", "-z", pixels, pixels, "client-rune/assets/icon-512.png",
                "--out", icons / f"icon_{size}x{size}{suffix}.png")
    run("iconutil", "-c", "icns", icons, "-o", resources / "Genmubot.icns")

    # Never select a local signing identity for a public source build.
    helper = binaries / "bin/Genmubot Computer Use.app"
    helper_bin = helper / "Contents/MacOS/GenmubotComputerUse"
    helper_bin.parent.mkdir(parents=True)
    shutil.copy("helper/macos/Info.plist", helper / "Contents")
    run("swift", "build", "-c", "release", "--package-path", "helper/macos",
        "--scratch-path", build / "swift")
    shutil.copy(build / "swift/release/GenmubotComputerUse", helper_bin)
    run("strip", "-S", helper_bin)
    for binary in (binaries / "GenmubotRune", binaries / "bin/genmubot", helper_bin):
        run("lipo", binary, "-verify_arch", arch)
    for item in (helper, binaries / "bin/genmubot", app):
        run("codesign", "--force", "--sign", "-", item)
    run("codesign", "--verify", "--deep", "--strict", app)
    (stage / "Applications").symlink_to("/Applications")


def unowned(entry):
    """An archive names no account of the computer that built it."""
    entry.uid = entry.gid = 0
    entry.uname = entry.gname = "root"
    return entry


def debian_package(folder, asset, version, arch):
    root = folder.parent.parent / "deb"
    (root / "DEBIAN").mkdir(parents=True)
    (root / "DEBIAN/control").write_text(f"""Package: genmubot-personal
Version: {version}
Architecture: {arch}
Maintainer: Genmuon <genmuon@users.noreply.github.com>
Section: utils
Priority: optional
Depends: libc6 (>= 2.35), libgcc-s1, libfontconfig1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcb1, libwayland-client0, libdbus-1-3, libvulkan1
Recommends: bubblewrap, mesa-vulkan-drivers | vulkan-icd, xdg-utils
Homepage: https://github.com/genmuon/genmubot
Description: Genmubot Personal desktop client and local server
""")
    (root / "opt").mkdir()
    folder.rename(root / "opt/genmubot-personal")
    apps = root / "usr/share/applications"
    apps.mkdir(parents=True)
    desktop = apps / "genmubot-personal.desktop"
    desktop.write_text(f"""[Desktop Entry]
Type=Application
Name={NAME}
Exec=/opt/genmubot-personal/GenmubotRune
Icon=genmubot-personal
StartupWMClass=genmubot
Terminal=false
Categories=Utility;
""")
    icons = root / "usr/share/icons/hicolor/512x512/apps"
    icons.mkdir(parents=True)
    shutil.copy("client-rune/assets/icon-512.png", icons / "genmubot-personal.png")
    # The client's notifications ask for the icon by its own name.
    pixmaps = root / "usr/share/pixmaps"
    pixmaps.mkdir()
    shutil.copyfile(icons / "genmubot-personal.png", pixmaps / "genmubot.png")
    doc = root / "usr/share/doc/genmubot-personal"
    doc.mkdir(parents=True)
    shutil.copy("LICENSE", doc / "copyright")
    run("dpkg-deb", "--root-owner-group", "-Zxz", "-z3", "--build", root, asset)


def package(platform, output):
    target, extension = TARGETS[platform]
    build = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    release = build / "dist" if (build / "dist").is_dir() else build / "release"
    suffix = ".exe" if extension == "zip" else ""
    version = next(bump.found())[2]
    output.mkdir(parents=True, exist_ok=True)
    base = f"Genmubot-Personal-{platform}"
    asset = output / f"{base}.{extension}"

    with tempfile.TemporaryDirectory() as temp:
        stage = Path(temp) / "image"
        mac = extension == "dmg"
        folder = stage / (NAME + ".app/Contents/MacOS" if mac else NAME)
        (folder / "bin").mkdir(parents=True)
        client = folder / ("GenmubotRune" + suffix)
        server = folder / "bin" / ("genmubot" + suffix)
        shutil.copy(release / client.name, client)
        shutil.copy(release / server.name, server)
        info = json.loads(subprocess.check_output([server, "--build-info"]))
        if info["target"] != target or info["version"] != version:
            raise SystemExit(f"Expected {target} {version}, got {info}")
        if os.getenv("GITHUB_ACTIONS") and (info["dirty"] or info["revision"] != os.environ["GITHUB_SHA"]):
            raise SystemExit(f"Unexpected source revision: {info}")
        if mac:
            mac_bundle(stage, build, version, target.split("-")[0].replace("aarch64", "arm64"))
            check_directory(stage)
            run("hdiutil", "create", "-volname", NAME, "-srcfolder", stage,
                "-format", "UDZO", "-fs", "HFS+", asset)
            run("hdiutil", "verify", asset)
        else:
            shutil.copy("LICENSE", folder)
            if extension == "zip":
                for executable in (server, client):
                    if b"VCRUNTIME140.dll\0" in executable.read_bytes():
                        raise SystemExit(f"{executable} needs the Visual C++ runtime, which Windows "
                                         "does not include; build with -C target-feature=+crt-static")
                # What a copy without an installation shows on its notifications.
                shutil.copy("client-rune/assets/icon-192.png", folder / "genmubot.png")
                check_directory(stage)
                # Both downloads carry exactly the same files.
                shutil.make_archive(str(output / base), "zip", stage, NAME)
                run("ISCC.exe", f"/DSourceFolder={folder}", f"/DAppVersion={version}",
                    f"/O{output.resolve()}", f"/F{base}", "scripts/package-personal.iss")
            else:
                for executable in (server, client):
                    if "not found" in subprocess.check_output(["ldd", executable], text=True):
                        raise SystemExit(f"Missing shared library for {executable}")
                check_directory(stage)
                with tarfile.open(output / f"{base}.tar.gz", "w:gz") as archive:
                    archive.add(stage / NAME, NAME, filter=unowned)
                arch = "amd64" if platform == "linux-x64" else "arm64"
                debian_package(folder, output / f"{base}.deb", version, arch)
    print(asset)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=TARGETS)
    parser.add_argument("--output", type=Path, default=Path("dist/personal"))
    args = parser.parse_args()
    package(args.platform, args.output)
