#!/bin/sh
# Installs or upgrades the HIRD desktop window for the current user (docs/17-updates.md rule 6,
# docs/install.md). No root. It writes four files and a list of them:
#   ~/.local/bin/hird
#   $XDG_DATA_HOME/applications/hird.desktop        (Exec is the binary's absolute path)
#   $XDG_DATA_HOME/icons/hicolor/scalable/apps/hird.svg
#   $XDG_DATA_HOME/hird/uninstall.sh
#   $XDG_DATA_HOME/hird/installed-files              (what uninstall.sh removes)
# The copied uninstall.sh keeps working after the extracted archive is deleted. It never
# touches settings, stores or other data, and never creates or starts a hub. The window's own
# updater (P436) later updates the binary, launcher and icon in place.
set -eu

usage() {
    cat <<'EOF'
usage: ./install.sh [--no-verify]

Installs HIRD for this user from the extracted release archive, or upgrades an existing
install. If manifest.json and hird-linux-x86_64.tar.gz are next to this directory (or in it),
the archive's size and SHA-256 are checked against the manifest first.

  --no-verify   skip the manifest check even when a manifest is present
EOF
}

verify=1
for arg in "$@"; do
    case $arg in
        --no-verify) verify=0 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done

die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }

[ "$(id -u)" -ne 0 ] || die "run this as the user who will use HIRD, not as root."
[ -n "${HOME:-}" ] || die "HOME is not set."

src=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
for f in hird hird.desktop hird.svg uninstall.sh; do
    [ -f "$src/$f" ] || die "$src/$f is missing; run install.sh from the extracted hird-linux-x86_64 directory."
done

bin_dir=$HOME/.local/bin
bin=$bin_dir/hird
data=${XDG_DATA_HOME:-$HOME/.local/share}
desktop=$data/applications/hird.desktop
icon=$data/icons/hicolor/scalable/apps/hird.svg
list=$data/hird/installed-files
uninstaller=$data/hird/uninstall.sh

# --- Check the archive against manifest.json (docs/17-updates.md rule 5) -------------------

# Prints "<size> <sha256> <version>" of the Linux desktop archive's manifest entry.
manifest_entry() {
    if command -v python3 >/dev/null 2>&1; then
        python3 -I - "$1" <<'EOF'
import json, sys
with open(sys.argv[1], encoding="utf-8") as f:
    m = json.load(f)
for a in m.get("artifacts", []):
    if a.get("component") == "desktop-linux-x86_64" and a.get("name") == "hird-linux-x86_64.tar.gz":
        print(a["size"], a["sha256"], a["version"])
        break
EOF
    elif command -v jq >/dev/null 2>&1; then
        jq -r '.artifacts[] | select(.component == "desktop-linux-x86_64" and .name == "hird-linux-x86_64.tar.gz") | "\(.size) \(.sha256) \(.version)"' "$1" | head -n 1
    else
        return 3
    fi
}

expected_version=
if [ "$verify" -eq 1 ]; then
    manifest=
    archive=
    for d in "$src" "$src/.."; do
        [ -z "$manifest" ] && [ -f "$d/manifest.json" ] && manifest=$d/manifest.json
        [ -z "$archive" ] && [ -f "$d/hird-linux-x86_64.tar.gz" ] && archive=$d/hird-linux-x86_64.tar.gz
    done
    if [ -n "$manifest" ] && [ -n "$archive" ]; then
        set +e
        entry=$(manifest_entry "$manifest")
        status=$?
        set -e
        if [ "$status" -eq 3 ]; then
            die "python3 or jq is needed to read $manifest. Install one, or check the archive by hand (see docs/install.md) and run ./install.sh --no-verify."
        fi
        { [ "$status" -eq 0 ] && [ -n "$entry" ]; } || die "$manifest has no entry for hird-linux-x86_64.tar.gz."
        # shellcheck disable=SC2086 # split "<size> <sha256> <version>"
        set -- $entry
        want_size=$1 want_sha=$2 expected_version=$3
        size=$(wc -c <"$archive" | tr -d ' ')
        [ "$size" = "$want_size" ] || die "$archive is $size bytes; the manifest says $want_size. Nothing was installed."
        command -v sha256sum >/dev/null 2>&1 || die "sha256sum is needed to check the archive."
        sha=$(sha256sum "$archive" | cut -d ' ' -f 1)
        [ "$sha" = "$want_sha" ] || die "the SHA-256 of $archive does not match the manifest. Nothing was installed."
        say "Checked $archive against $manifest (HIRD $expected_version)."
    else
        say "No manifest.json and archive beside this directory: the archive was not checked."
        say "  To check it, put the release's manifest.json next to hird-linux-x86_64.tar.gz and run this again."
    fi
fi

new_version=$("$src/hird" --version 2>/dev/null) ||
    die "$src/hird does not run on this system (it needs x86_64 Linux with glibc 2.35 or later)."
if [ -n "$expected_version" ] && [ "$new_version" != "hird $expected_version" ]; then
    die "$src/hird reports \"$new_version\"; the manifest says hird $expected_version."
fi

old_version=
if [ -f "$bin" ]; then
    old_version=$("$bin" --version 2>/dev/null || printf 'an unknown build')
fi

# --- Install --------------------------------------------------------------------------------

# Copies $1 to $2 with mode $3 by renaming a temporary copy over it, so a running window and
# a concurrent in-app update never see a partial file.
put() {
    mkdir -p -- "$(dirname -- "$2")"
    tmp=$2.install.$$
    cp -- "$1" "$tmp"
    chmod "$3" "$tmp"
    mv -f -- "$tmp" "$2"
}

# The launcher runs the binary by absolute path: a session's PATH (Hyprland's, for one) often
# lacks ~/.local/bin. No other argument is ever added (no --hub). Desktop-entry quoting
# applies when the path has characters other than these.
case $bin in
    *[!A-Za-z0-9/._+-]*)
        exec_line=$(printf '%s' "$bin" | sed -e 's/[\\"`$]/\\\\&/g' -e 's/%/%%/g')
        exec_line="Exec=\"$exec_line\""
        ;;
    *) exec_line="Exec=$bin" ;;
esac
grep -q '^Exec=' "$src/hird.desktop" || die "$src/hird.desktop has no Exec line."
entry_tmp=$(mktemp)
trap 'rm -f "$entry_tmp"' EXIT
awk -v line="$exec_line" '/^Exec=/ { print line; next } { print }' "$src/hird.desktop" >"$entry_tmp"

put "$src/hird" "$bin" 755
put "$entry_tmp" "$desktop" 644
put "$src/hird.svg" "$icon" 644

# The list lives in HIRD's data directory, which the hub keeps private.
if [ ! -d "$data/hird" ]; then
    (umask 077 && mkdir -p -- "$data/hird")
fi
list_tmp=$list.install.$$
{
    printf '# Written by HIRD install.sh; uninstall.sh removes these files and nothing else.\n'
    printf '%s\n' "$bin" "$desktop" "$icon" "$uninstaller"
} >"$list_tmp"
put "$src/uninstall.sh" "$uninstaller" 755
mv -f -- "$list_tmp" "$list"

# Menus and icon themes pick up the new files sooner with fresh caches, where the tools exist.
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$data/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t "$data/icons/hicolor" 2>/dev/null || true
fi

# An upgrade lets the new build bring a wanted local hub's login start (its systemd user unit,
# or the XDG entry) up to date. It does nothing for a computer without a hub here, and never
# starts or restarts a hub.
if [ -n "$old_version" ] && [ -d "${HIRD_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/hird}" ]; then
    "$bin" autostart sync >/dev/null 2>&1 ||
        say "Note: \"$bin autostart sync\" failed; open HIRD to bring the hub's login start up to date."
fi

# --- Report ---------------------------------------------------------------------------------

if [ -n "$old_version" ]; then
    say "Upgraded HIRD from $old_version to $new_version."
else
    say "Installed $new_version."
fi
say "  $bin"
say "  $desktop"
say "  $icon"
say "Settings, hubs and agent data were not touched."
if [ -n "$old_version" ]; then
    say "An open HIRD window keeps its build until you restart it."
    if command -v systemctl >/dev/null 2>&1 &&
        systemctl --user is-active --quiet hird-hub.service 2>/dev/null; then
        say "The hub on this computer keeps running its build; a newer window offers Update HIRD on this computer."
    fi
fi
say ""
say "Start HIRD from your application launcher, or run: $bin"
case :${PATH:-}: in
    *:"$bin_dir":*) ;;
    *) say "($bin_dir is not on your PATH; the launcher does not need it.)" ;;
esac
say "To remove HIRD later: $uninstaller (keeps your data unless you add --purge)."
