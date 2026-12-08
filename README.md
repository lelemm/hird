![HIRD](docs/images/hird.svg)

# HIRD

Run **Codex and Claude Code** from one window across your computer, SSH servers, and WSL. Agents can delegate work to one another across harnesses and machines. The hub keeps work running when you close the window.

## Install

Get the files from [GitHub Releases](https://github.com/lelemm/hird/releases/latest).

### Windows 10/11 (x64)

Download and run [`hird-setup.exe`](https://github.com/lelemm/hird/releases/latest/download/hird-setup.exe). It installs for your user without administrator rights. Open **HIRD** from the Start menu. To add a WSL distro, go to **Settings → Targets → WSL**.

### Linux desktop (x86_64)

Download [`hird-linux-x86_64.tar.gz`](https://github.com/lelemm/hird/releases/latest/download/hird-linux-x86_64.tar.gz) and [`manifest.json`](https://github.com/lelemm/hird/releases/latest/download/manifest.json) from the same release into one directory. From that directory, run:

```sh
tar -xzf hird-linux-x86_64.tar.gz
./hird-linux-x86_64/install.sh
```

No `sudo`. Then open **HIRD** from your application launcher or run `~/.local/bin/hird`. The release needs glibc 2.35 or later.

### Android 10+ (ARM64)

1. From the [same release as your hub](https://github.com/lelemm/hird/releases), download and open `hird-android-<version>-build.<id>.apk`. The app and hub must have the **same build number**.
2. On the hub, enable **Settings → Android → Allow the Android client over Tailscale**.
3. Connect the phone to the same Tailscale network. Open HIRD and enter the hub's Tailscale name or IP address. The default port is `47380`.

### Linux server or WSL: hub only

Download [`hird-hub-linux-x86_64`](https://github.com/lelemm/hird/releases/latest/download/hird-hub-linux-x86_64), verify its SHA-256 against the release's `manifest.json`, then install and run it under your own account:

```sh
install -D -m 755 hird-hub-linux-x86_64 "$HOME/.local/bin/hird"
"$HOME/.local/bin/hird" hub
```

macOS can be an SSH target; there is no packaged macOS desktop app.

## First launch

On desktop, choose **Use this computer** to run a hub here, or connect to an existing hub. Install and sign in to `codex` or `claude` on each machine where you want agents to run. HIRD installs its own target daemon, `hirdd`, on first connection.

![HIRD desktop showing an orchestration thread and its workers](docs/images/readme/agent-mesh-orchestrator.png)

## Learn more

[Full installation guide](docs/install.md) · [Restore a YAAC profile](docs/install.md#restore-a-yaac-profile) · [Android](docs/14-android.md) · [Agent mesh](docs/10-agent-mesh.md) · [All docs](docs/README.md)

Contributing? Start with [`AGENTS.md`](AGENTS.md).
