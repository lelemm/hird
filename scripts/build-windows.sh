#!/bin/sh
# Builds the Windows hird.exe on Linux (or WSL) into dist/windows/.
#
#   scripts/build-windows.sh            release build, all default features
#   scripts/build-windows.sh --demo     window-only build (no hub), for UI work
#
# Needs, all user-space or already on a typical Ubuntu:
#   - Rust 1.95 or later through rustup, with the x86_64-pc-windows-gnu target (added here if missing)
#   - CMake and Ninja, to build bundled Opus
#   - the MinGW-w64 cross toolchain: x86_64-w64-mingw32-gcc and -windres
#     (Ubuntu: the gcc-mingw-w64-x86-64 and binutils-mingw-w64-x86-64 packages)
#   - Node.js 22 and npm, to bundle the hirdd daemon that the hub uploads to WSL targets
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
target=x86_64-pc-windows-gnu
out="$root/dist/windows"
features=""
case "${1:-}" in
  --demo) features="--no-default-features --features glow" ;;
  "") ;;
  *) echo "usage: $0 [--demo]" >&2; exit 2 ;;
esac

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
  PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null || { echo "cargo not found (install Rust with rustup)" >&2; exit 1; }
command -v x86_64-w64-mingw32-gcc >/dev/null || {
  echo "x86_64-w64-mingw32-gcc not found: install the MinGW-w64 cross compiler" >&2
  exit 1
}
if ! rustup target list --installed | grep -qx "$target"; then
  rustup target add "$target"
fi

# One build id for everything this build makes (scripts/build-id.sh): the exe (window and
# hub) and the daemon bundle it embeds. A caller that already has one (CI, the release
# workflow) passes it in HIRD_BUILD_ID, and build-id.sh hands it back without counting.
HIRD_BUILD_ID=$("$root/scripts/build-id.sh")
export HIRD_BUILD_ID

# The hub embeds the daemon bundle it installs on WSL targets.
if [ -z "$features" ]; then
  (cd "$root/daemon" && { [ -d node_modules ] || npm ci; } && npm run --silent build)
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
# shellcheck disable=SC2086 # $features is a list of words
cargo build --release --locked --target "$target" -p hird-app --features preview $features

mkdir -p "$out"
cp "$CARGO_TARGET_DIR/$target/release/hird.exe" "$out/hird.exe"
if [ -z "$features" ]; then
  cp "$root/daemon/dist/hirdd.mjs" "$out/hirdd.mjs"
fi
printf '%s\n' "$HIRD_BUILD_ID" >"$out/build-id"
# The icon build.rs drew for the exe's resources, for the installer (installer/hird.iss).
# (Cargo has laid build-script output out as build/hird-app-<hash>/out and build/hird-app/<hash>/out.)
case "$CARGO_TARGET_DIR" in /*) ;; *) CARGO_TARGET_DIR="$PWD/$CARGO_TARGET_DIR" ;; esac
icon=$(find "$CARGO_TARGET_DIR/$target/release/build" -path '*hird-app*' -name hird.ico -printf '%T@ %p\n' 2>/dev/null | sort -rn | head -n 1 | cut -d' ' -f2-)
if [ -n "$icon" ]; then cp "$icon" "$out/hird.ico"; fi
size=$(wc -c <"$out/hird.exe")
echo "built $out/hird.exe ($size bytes), build $HIRD_BUILD_ID"
sha256sum "$out/hird.exe"
