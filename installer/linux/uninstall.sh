#!/bin/sh
# Removes a YAAC install made by install.sh for the current user (docs/17-updates.md rule 6,
# docs/install.md). It stops the hub on this computer through the app (`yaac hub --retire`),
# removes only the files listed in $XDG_DATA_HOME/yaac/installed-files, and keeps settings,
# hubs and agent data unless --purge is given and confirmed.
set -eu

usage() {
    cat <<'EOF'
usage: uninstall.sh [--purge [--yes]]

Stops the hub on this computer, if there is one, and removes the files install.sh added.
Settings, saved hubs, conversations and target credentials are kept.

  --purge   also delete YAAC's settings and data on this computer (asks first)
  --yes     with --purge: do not ask
EOF
}

purge=0
yes=0
for arg in "$@"; do
    case $arg in
        --purge) purge=1 ;;
        --yes | -y) yes=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done

die() { printf 'uninstall.sh: %s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }

[ "$(id -u)" -ne 0 ] || die "run this as the user YAAC was installed for, not as root."
[ -n "${HOME:-}" ] || die "HOME is not set."

data=${XDG_DATA_HOME:-$HOME/.local/share}
config=${XDG_CONFIG_HOME:-$HOME/.config}
data_dir=${YAAC_DATA_DIR:-$data/yaac}
config_dir=${YAAC_CONFIG_DIR:-$config/yaac}
list=$data/yaac/installed-files
unit_dir=$config/systemd/user
unit=$unit_dir/yaac-hub.service
login_entry=$config/autostart/yaac-hub.desktop
if [ -n "${YAAC_RUNTIME_DIR:-}" ]; then
    socket=$YAAC_RUNTIME_DIR/hub.sock
elif [ -n "${XDG_RUNTIME_DIR:-}" ]; then
    socket=$XDG_RUNTIME_DIR/yaac/hub.sock
else
    socket=$data_dir/run/hub.sock
fi

if [ "$purge" -eq 1 ] && [ "$yes" -eq 0 ]; then
    say "--purge deletes YAAC's settings and data on this computer:"
    say "  $config_dir"
    say "  $data_dir"
    say "This includes saved hubs, conversations kept by a hub here, and target credentials."
    if [ ! -t 0 ]; then
        die "not asking without a terminal; run again with --purge --yes to confirm."
    fi
    printf 'Type "delete" to confirm: '
    read -r answer || answer=
    [ "$answer" = delete ] || die "nothing was removed."
fi

# --- Files install.sh put here --------------------------------------------------------------

bin=
if [ -f "$list" ]; then
    bin=$(grep '^/.*/bin/yaac$' "$list" | head -n 1 || true)
fi
[ -n "$bin" ] || bin=$HOME/.local/bin/yaac

# --- The hub on this computer ---------------------------------------------------------------

has_systemd() {
    command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1
}

hub_here=0
if [ -e "$unit" ] || [ -e "$login_entry" ] || [ -S "$socket" ]; then
    hub_here=1
fi
hub_stopped=1
if [ "$hub_here" -eq 1 ] && [ ! -f "$data_dir/moved.json" ]; then
    # The app owns the hub, its systemd user unit and its login entry. Retire (as removing
    # This PC) checkpoints the hub, stops it, marks it not wanted here and removes its unit,
    # rollback unit and drop-ins; `autostart off` then makes sure nothing starts it at login.
    # Data is kept; agents on the targets keep running.
    if [ -x "$bin" ] && "$bin" hub --retire; then
        say "Stopped the hub on this computer; its data was kept."
    else
        say "The app could not retire the hub here; stopping it directly."
        hub_stopped=0
    fi
    if [ -x "$bin" ]; then
        "$bin" autostart off >/dev/null || true
    fi
fi
# Fallback for what the app could not remove (or an install without its binary): only the
# unit files YAAC writes. A user's own drop-ins stay.
if [ -e "$unit" ] || [ -e "$unit_dir/yaac-hub-rollback.service" ]; then
    if has_systemd; then
        systemctl --user disable --now yaac-hub.service >/dev/null 2>&1 || true
        systemctl --user disable yaac-hub-rollback.service >/dev/null 2>&1 || true
        hub_stopped=1
    fi
    rm -f -- "$unit" "$unit_dir/yaac-hub-rollback.service" \
        "$unit_dir/yaac-hub.service.d/60-yaac-rollback.conf" \
        "$unit_dir/yaac-hub.service.d/90-yaac-keep-agents.conf"
    rmdir -- "$unit_dir/yaac-hub.service.d" 2>/dev/null || true
    if [ -n "${XDG_RUNTIME_DIR:-}" ]; then
        rm -f -- "$XDG_RUNTIME_DIR/systemd/user/yaac-hub.service.d/50-yaac-update.conf"
    fi
    if has_systemd; then
        systemctl --user daemon-reload >/dev/null 2>&1 || true
    fi
    say "Removed the hub's systemd user unit: $unit"
fi
if [ -e "$login_entry" ]; then
    rm -f -- "$login_entry"
    say "Removed the hub's login entry: $login_entry"
fi
if [ "$hub_stopped" -eq 0 ] && [ -S "$socket" ]; then
    say "A hub may still be running here (its socket is $socket). Quit it before using this computer's data again."
    if [ "$purge" -eq 1 ]; then
        die "not purging while a hub may be running; the program files were left in place too."
    fi
fi

removed=0
if [ -f "$list" ]; then
    # Only these names are ever removed, whatever the list says.
    while IFS= read -r path; do
        case $path in
            '#'* | '') continue ;;
        esac
        case $path in
            /*/bin/yaac | /*/applications/yaac.desktop | /*/hicolor/scalable/apps/yaac.svg | /*/yaac/uninstall.sh) ;;
            *) say "Skipping $path: not a file install.sh writes."; continue ;;
        esac
        if [ -f "$path" ] || [ -L "$path" ]; then
            rm -f -- "$path"
            say "Removed $path"
            removed=1
        fi
    done <"$list"
    rm -f -- "$list"
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$data/applications" 2>/dev/null || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -f -t "$data/icons/hicolor" 2>/dev/null || true
    fi
else
    say "No $list: install.sh did not install YAAC for this user, so no program files were removed."
fi

# --- Data -----------------------------------------------------------------------------------

if [ "$purge" -eq 1 ]; then
    rm -rf -- "$config_dir" "$data_dir"
    say "Deleted $config_dir and $data_dir."
else
    # The installed-files list and uninstaller are gone; an empty data directory left behind
    # by install.sh alone goes too.
    rmdir -- "$data/yaac" 2>/dev/null || true
    if [ -e "$config_dir" ] || [ -e "$data_dir" ]; then
        say "Kept your settings and data in $config_dir and $data_dir (run with --purge to delete them)."
    fi
fi
if [ -d "${YAAC_HOME:-$HOME/.yaac}" ]; then
    say "Kept ${YAAC_HOME:-$HOME/.yaac}: the agent daemon a hub uses to run agents on this computer, maybe a hub elsewhere. Delete it by hand if no hub uses this computer as a target."
fi
say "Hubs on other computers were not touched; remove YAAC there on each computer."
if [ "$removed" -eq 1 ]; then
    say "YAAC was removed."
fi
