# HIRD browser bridge (extension)

HIRD's Chrome/Edge extension for the browser on the target (P638,
[docs/11-preview.md](../docs/11-preview.md#browser-on-the-target)). In a profile the user pairs,
it dials `hirdd` on `127.0.0.1` and lets it drive tabs through `chrome.debugger`. While the
user types in HIRD's address field for that profile, it also searches the profile's history
(`chrome.history.search`, read-only, P737) to suggest addresses.

## Install or update without administrator rights

**HIRD does not publish to any store.** On the target (Windows for WSL), download
`hird-browser-extension-<version>-<id>.zip` and `manifest.json` from the same
[GitHub release](https://github.com/lelemm/hird/releases). Check the zip's name, size and
SHA-256 against the `browser-extension` entry before extracting it. Stop on any mismatch.
[Verification commands and managed browser policies](../docs/install.md#browser-extension)
cover Windows and Linux.

Extract into a folder you control and will keep. In the desired profile, select the folder
containing the extension's own `manifest.json` and `background.js`.

- [Chrome](https://developer.chrome.com/docs/extensions/get-started/tutorial/hello-world) —
  **Extensions** (puzzle piece) → **Manage Extensions** → **Developer mode** → **Load unpacked**.
- [Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions-chromium/getting-started/extension-sideloading) —
  **Settings and more** → **Extensions** → **Manage extensions** → **Developer mode** →
  **Load unpacked** → **Select Folder**.

In HIRD builds with **Settings → Browsers**, request a code for the target. Open **HIRD
browser bridge** from the profile's Extensions menu, paste the code into the popup and click
**Pair**. The code works once and expires after ten minutes.

Updates are manual. Verify the new zip, replace the contents of the same folder, then click
**Reload** on the extension card in `chrome://extensions` or `edge://extensions` in each
profile. The manifest key keeps the id stable and the pairing survives in `chrome.storage.local`.
**Remove** clears it. On managed machines, policy can block developer mode, installation or
debugger access. A store listing could deliver automatic updates. Force installation would
require administrator policy and an update source.

## Build from source

- `src/` is the whole extension, plain JavaScript, no build step of its own.
- `node scripts/build-extension.mjs` writes `dist/extension/hird-browser-extension/` (load it with
  **Load unpacked** in `chrome://extensions` or `edge://extensions`, Developer mode on) and a
  reproducible zip for the release. `HIRD_BUILD_ID` sets the fourth version number.
- The id, `epdphlcmihhcbdglgplobajpclnfkfjk`, comes from the public key in `src/manifest.json`.
  There is no private key: an unpacked or zipped extension does not need one, and a store
  listing would get an id of its own (`hirdd` accepts extra ids through
  `HIRDD_TARGET_BROWSER_EXTENSION_IDS`).
- `test-pairing.json` beside the extension pairs it without the popup; only the daemon's tests
  write one, and the build refuses a `src/` that contains it.

The connection, pairing and the operations it carries out are described in the threat model
([docs/threat-model.md](../docs/threat-model.md#browser-on-the-target)).
