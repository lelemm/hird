#!/bin/sh
# Tests installer/linux/install.sh and uninstall.sh in a temporary HOME: install, upgrade,
# manifest checks, uninstall (hub retired through the app, data kept) and --purge.
#
#   scripts/test-linux-install.sh                 # with a stand-in hird binary
#   scripts/test-linux-install.sh <archive-dir>   # also install the real extracted archive
#
# Nothing outside the temporary directory is read or changed: the XDG and HIRD variables are
# reset, and `systemctl` is a stub that only records its arguments.
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
real=${1:-}
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf 'ok - %s\n' "$*"; }
exists() { [ -e "$1" ] || fail "$1 is missing"; }
absent() { [ ! -e "$1" ] || fail "$1 should not exist"; }

# A HOME with a space, so quoting is exercised everywhere.
export HOME="$root/home dir"
mkdir -p "$HOME"
unset XDG_DATA_HOME XDG_CONFIG_HOME XDG_RUNTIME_DIR XDG_CACHE_HOME XDG_STATE_HOME \
    HIRD_DATA_DIR HIRD_CONFIG_DIR HIRD_RUNTIME_DIR HIRD_HOME
stubs=$root/stubs
mkdir -p "$stubs"
cat >"$stubs/systemctl" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$root/systemctl.log"
EOF
chmod +x "$stubs/systemctl"
export PATH="$stubs:$PATH"

data=$HOME/.local/share
config=$HOME/.config
bin=$HOME/.local/bin/hird
desktop=$data/applications/hird.desktop
icon=$data/icons/hicolor/scalable/apps/hird.svg
list=$data/hird/installed-files

# An extracted release archive with a stand-in binary that reports $1 and records `hub` calls.
make_release() {
    dir=$root/release-$1/hird-linux-x86_64
    mkdir -p "$dir"
    cat >"$dir/hird" <<EOF
#!/bin/sh
case "\$1" in
  --version) echo "hird $1" ;;
  hub|autostart) printf '%s\n' "\$*" >>"$root/hub.log" ;;
  *) exit 64 ;;
esac
EOF
    chmod 755 "$dir/hird"
    cp "$repo/installer/linux/hird.desktop" "$repo/installer/linux/hird.svg" \
        "$repo/installer/linux/install.sh" "$repo/installer/linux/uninstall.sh" "$dir/"
    tar -czf "$root/release-$1/hird-linux-x86_64.tar.gz" -C "$root/release-$1" hird-linux-x86_64
    archive=$root/release-$1/hird-linux-x86_64.tar.gz
    size=$(wc -c <"$archive" | tr -d ' ')
    sha=$(sha256sum "$archive" | cut -d ' ' -f 1)
    cat >"$root/release-$1/manifest.json" <<EOF
{
  "schema": 1,
  "artifacts": [
    { "name": "hird-hub-linux-x86_64", "component": "hub-linux-x86_64", "version": "$1",
      "size": 1, "sha256": "00" },
    {
      "name": "hird-linux-x86_64.tar.gz",
      "component": "desktop-linux-x86_64",
      "version": "$1",
      "size": $size,
      "sha256": "$sha"
    }
  ]
}
EOF
    printf '%s\n' "$dir"
}

v1=$(make_release 0.1.0+100)
v2=$(make_release 0.1.0+101)

# --- install -------------------------------------------------------------------------------

out=$("$v1/install.sh")
printf '%s\n' "$out" | grep -q 'Checked .*manifest.json (HIRD 0.1.0+100)' || fail "install did not check the manifest: $out"
printf '%s\n' "$out" | grep -q 'Installed hird 0.1.0+100' || fail "install did not report: $out"
[ "$("$bin" --version)" = "hird 0.1.0+100" ] || fail "wrong binary installed"
exists "$icon"
exists "$data/hird/uninstall.sh"
grep -qx "Exec=\"$bin\"" "$desktop" || fail "Exec is not the quoted absolute path: $(grep Exec "$desktop")"
! grep -q -- '--hub' "$desktop" || fail "the launcher passes --hub"
grep -qx 'Icon=hird' "$desktop" || fail "the launcher lost its icon"
[ "$(grep -vc '^#' "$list")" = 4 ] || fail "installed-files should list 4 files"
[ "$(stat -c %a "$data/hird")" = 700 ] || fail "the data directory is not private"
absent "$config"
absent "$root/hub.log"
pass "install"

# Without spaces the Exec line is bare.
plain=$root/plain
mkdir -p "$plain"
HOME=$plain "$v1/install.sh" >/dev/null
grep -qx "Exec=$plain/.local/bin/hird" "$plain/.local/share/applications/hird.desktop" || fail "bare Exec line"
HOME=$plain "$plain/.local/share/hird/uninstall.sh" >/dev/null
absent "$plain/.local/bin/hird"
pass "install and uninstall without spaces in HOME"

# --- upgrade, keeping data -----------------------------------------------------------------

mkdir -p "$config/hird"
echo keep >"$config/hird/settings.json"
echo keep >"$data/hird/store.db"
out=$("$v2/install.sh")
printf '%s\n' "$out" | grep -q 'Upgraded HIRD from hird 0.1.0+100 to hird 0.1.0+101' || fail "upgrade not reported: $out"
[ "$("$bin" --version)" = "hird 0.1.0+101" ] || fail "upgrade did not replace the binary"
[ "$(cat "$config/hird/settings.json")" = keep ] || fail "settings touched"
[ "$(cat "$data/hird/store.db")" = keep ] || fail "data touched"
[ "$(grep -c '^Exec=' "$desktop")" = 1 ] || fail "duplicate Exec lines"
grep -qx 'autostart sync' "$root/hub.log" || fail "upgrade did not let the app sync the hub's login start"
"$v2/install.sh" >/dev/null
[ "$(grep -vc '^#' "$list")" = 4 ] || fail "reinstall changed installed-files"
pass "upgrade and reinstall"

# --- manifest mismatches install nothing ---------------------------------------------------

bad=$root/release-bad
cp -r "$root/release-0.1.0+100" "$bad"
sed -i 's/"sha256": "[0-9a-f]\{64\}"/"sha256": "'"$(printf '0%.0s' $(seq 64))"'"/' "$bad/manifest.json"
if "$bad/hird-linux-x86_64/install.sh" >"$root/bad.out" 2>&1; then fail "a bad SHA-256 installed"; fi
grep -q 'SHA-256' "$root/bad.out" || fail "no SHA-256 error: $(cat "$root/bad.out")"
[ "$("$bin" --version)" = "hird 0.1.0+101" ] || fail "a failed check changed the install"
"$bad/hird-linux-x86_64/install.sh" --no-verify >/dev/null
[ "$("$bin" --version)" = "hird 0.1.0+100" ] || fail "--no-verify did not install"
"$v2/install.sh" >/dev/null
pass "manifest check"

# --- uninstall keeps data, retires the hub through the app ---------------------------------

mkdir -p "$config/systemd/user/hird-hub.service.d" "$config/autostart"
echo '[Service]' >"$config/systemd/user/hird-hub.service"
echo '[Service]' >"$config/systemd/user/hird-hub-rollback.service"
echo '[Service]' >"$config/systemd/user/hird-hub.service.d/90-hird-keep-agents.conf"
echo '[Unit]' >"$config/systemd/user/hird-hub.service.d/60-hird-rollback.conf"
echo '[Service]' >"$config/systemd/user/hird-hub.service.d/10-mine.conf"
echo '[Desktop Entry]' >"$config/autostart/hird-hub.desktop"
echo mine >"$HOME/.local/bin/other-tool"
mkdir -p "$HOME/.hird"
out=$("$data/hird/uninstall.sh")
[ "$(tail -n 2 "$root/hub.log" | tr '\n' ,)" = 'hub --retire,autostart off,' ] ||
    fail "the hub was not retired and its login start removed through the app: $(cat "$root/hub.log")"
grep -q 'disable --now hird-hub.service' "$root/systemctl.log" || fail "the unit was not disabled"
absent "$bin"
absent "$desktop"
absent "$icon"
absent "$list"
absent "$data/hird/uninstall.sh"
absent "$config/systemd/user/hird-hub.service"
absent "$config/systemd/user/hird-hub-rollback.service"
absent "$config/systemd/user/hird-hub.service.d/90-hird-keep-agents.conf"
absent "$config/systemd/user/hird-hub.service.d/60-hird-rollback.conf"
exists "$config/systemd/user/hird-hub.service.d/10-mine.conf"
absent "$config/autostart/hird-hub.desktop"
exists "$HOME/.local/bin/other-tool"
exists "$HOME/.hird"
[ "$(cat "$config/hird/settings.json")" = keep ] || fail "uninstall removed settings"
[ "$(cat "$data/hird/store.db")" = keep ] || fail "uninstall removed data"
printf '%s\n' "$out" | grep -q 'Hubs on other computers were not touched' || fail "no note on remote hubs: $out"
"$data/hird/uninstall.sh" 2>/dev/null && fail "uninstall.sh should be gone"
pass "uninstall"

# Uninstalling twice (with the archive's copy) is harmless.
"$v2/uninstall.sh" >/dev/null
pass "uninstall again"

# --- purge ---------------------------------------------------------------------------------

"$v2/install.sh" >/dev/null
if "$data/hird/uninstall.sh" --purge </dev/null >"$root/purge.out" 2>&1; then
    fail "--purge without a terminal or --yes went ahead"
fi
exists "$bin"
exists "$data/hird/store.db"
"$data/hird/uninstall.sh" --purge --yes >/dev/null
absent "$bin"
absent "$config/hird"
absent "$data/hird"
exists "$HOME/.hird"
pass "purge"

# --- the real archive, when given ----------------------------------------------------------

if [ -n "$real" ]; then
    rm -rf "$HOME"
    mkdir -p "$HOME"
    "$real/install.sh"
    "$bin" --version
    grep -qx "Exec=\"$bin\"" "$desktop" || fail "real archive: Exec line"
    "$data/hird/uninstall.sh"
    absent "$bin"
    pass "real archive $real"
fi
