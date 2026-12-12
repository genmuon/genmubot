#!/bin/sh
# Builds "Genmubot Computer Use.app" beside genmubot. macOS keeps
# Accessibility and Screen Recording grants for a real signing identity across rebuilds; an ad-hoc
# signature loses them.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/../../target/release}
identity=$(security find-identity -v -p codesigning | sed -n 's/.*"\(.*\)"$/\1/p' | head -n 1)

swift build -c release --package-path "$here"
bundle() {
  app="$out/$1.app"
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS"
  cp "$here/.build/release/$2" "$app/Contents/MacOS/"
  cp "$here/$3" "$app/Contents/Info.plist"
  codesign --force --sign "${identity:--}" "$app"
  echo "$app (signed by ${identity:-ad-hoc})"
}
bundle "Genmubot Computer Use" GenmubotComputerUse Info.plist
