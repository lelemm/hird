# HIRD browser bridge (extension)

HIRD's Chrome/Edge extension for the browser on the target (P638,
[docs/11-preview.md](../docs/11-preview.md#browser-on-the-target)). In a profile the user pairs,
it dials `hirdd` on `127.0.0.1` and lets it drive tabs through `chrome.debugger`.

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
