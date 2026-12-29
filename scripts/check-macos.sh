#!/bin/sh
# Run from a reviewed checkout on a Mac with a working GPU.
set -eu
cd "$(dirname "$0")/.."
case "$#:${1:-}" in
  0:|1:--packaging) ;;
  *) echo "Usage: $0 [--packaging]" >&2; exit 2 ;;
esac
[ "$(uname -s)" = Darwin ] || { echo "macOS required" >&2; exit 1; }
revision=$(git rev-parse HEAD)
check_source() {
  current=$(git rev-parse HEAD) || exit 1
  changes=$(git status --porcelain) || exit 1
  [ "$current" = "$revision" ] && [ -z "$changes" ] ||
    { echo "Use a clean checkout of $revision" >&2; exit 1; }
}
check_source
echo "Checking macOS at $revision"

# The server tests send requests to localhost:4317. Never use a running instance.
python3 - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 4317))
PY
export GENMUBOT_PORT=4317
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
work=$(mktemp -d "${TMPDIR:-/tmp}/genmubot-mac.XXXXXX")
export HOME="$work" TMPDIR="$work" SCCACHE_SERVER_UDS="$work/cache.sock"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}" CARGO_PROFILE_DEV_DEBUG=0
cleanup() {
  if [ -S "$SCCACHE_SERVER_UDS" ]; then
    sccache --stop-server >/dev/null || :
  fi
  rm -rf "$work"
}
trap cleanup EXIT

python3 scripts/prepare-rune.py
cargo test --locked --manifest-path widget/Cargo.toml
cargo test --locked --manifest-path collab/Cargo.toml
cargo test --locked --manifest-path client-core/Cargo.toml
cargo clippy --locked --manifest-path server/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path server/Cargo.toml
cargo clippy --locked --manifest-path client-rune/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path client-rune/Cargo.toml --lib
cargo test --locked --manifest-path client-rune/Cargo.toml --lib localization_tests -- --ignored --test-threads=1
python3 scripts/compare-rune.py --if-upgraded

if [ "${1:-}" = --packaging ]; then
  export MACOSX_DEPLOYMENT_TARGET=14.0
  for target in aarch64-apple-darwin x86_64-apple-darwin; do
    arch=${target%%-*}
    if [ "$arch" = aarch64 ]; then arch=arm64; fi
    swift build -c release --arch "$arch" --package-path helper/macos --scratch-path "$work/$arch"
    lipo "$work/$arch/release/GenmubotComputerUse" -verify_arch "$arch"
    cargo check --locked --profile dist --target "$target" --manifest-path server/Cargo.toml --bin genmubot
    cargo check --locked --profile dist --target "$target" --manifest-path client-rune/Cargo.toml --bin GenmubotRune
  done
fi
check_source
echo "macOS checks passed at $revision"
