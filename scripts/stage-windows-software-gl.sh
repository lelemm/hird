#!/bin/sh
# Stage the single pinned WGL driver and its notices for Inno Setup.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
stage=${1:?usage: stage-windows-software-gl.sh <installer source directory>}
version=26.3.1
archive="mesa-llvmpipe-x64-$version.7z"
archive_sha=08145a3717e0c1be0d97b74b53070f14eb39cb2f7de22f84fe20d1a581299c12
driver_sha=7b3235a70bf390d6b15cd3877fa63d3bd303117f162a329ce48f7af5068a4b3b
dest="$stage/renderers/mesa-$version"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

curl -fsSL --retry 3 -o "$tmp/$archive" \
    "https://github.com/mmozeiko/build-mesa/releases/download/$version/$archive"
printf '%s  %s\n' "$archive_sha" "$tmp/$archive" | sha256sum -c -
bsdtar -xOf "$tmp/$archive" opengl32.dll > "$tmp/opengl32.dll"
printf '%s  %s\n' "$driver_sha" "$tmp/opengl32.dll" | sha256sum -c -

mkdir -p "$dest"
cp "$root/installer/mesa-$version/"*.txt "$dest/"
cp "$tmp/opengl32.dll" "$dest/opengl32.dll"
