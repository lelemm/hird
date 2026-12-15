# 11 — Web preview

A web server running on a target — usually a dev server with hot reload (Vite, webpack, Next.js)
that an agent is changing — can be seen live inside HIRD. The page and its hot-reload socket
travel over the target's one connection (invariant 1); nothing new is opened to the target.

Design status: **Confirmed** (P318–P323). The owner asked for the feature on 2026-11-24 and chose CEF
in off-screen mode, with DevTools in a separate window. A browser that runs on the target and
is cast as frames is **Decided** (P622–P625): see [Browser on the target](#browser-on-the-target).

```
preview (CEF request context, fixed SOCKS proxy) ──SOCKS5──▶ hub 127.0.0.1:<proxy> ──tunnel streams──▶ hirdd ──TCP──▶ target 127.0.0.1:<port>
system browser (Open in browser)   ──TCP────▶ hub 127.0.0.1:<forward> ──┘
```

The embedded preview loads the server's **own URL** (`http://localhost:5173/`): its request
context sends **every** request to a SOCKS5 proxy the hub runs for the thread's target (P323), so
the page sees the network exactly as the target does and keeps its real origin,
no local port has to match, and two targets serving the same port never collide. The system
browser cannot use that proxy, so **Open in browser** uses a plain forwarded port instead.
Both end in the same `tunnel/open`.

## Tunnel (HIRD protocol)

A tunnel is a raw TCP connection from the hub to a port on the target, forwarded byte for byte.
HTTP, WebSockets and server-sent events all pass through without HIRD understanding them.

| Method | Direction | Purpose |
| --- | --- | --- |
| `tunnel/open` | host → daemon | `{ port, host?, initialCredit }` → `{ stream, initialCredit }`. `hirdd` connects to `host:port` **on the target** (default `127.0.0.1`; any host name or address, resolved on the target — the tunnel reaches what the target user's own shell reaches, no more; P323). Answers once the TCP connection is up; `connection_refused` (no server on that port) and `invalid_params` are ordinary errors. The one stream number carries data both ways. |
| *(data frames)* | both | The bytes, on `stream`, under credit. Each direction has its own credit, granted by its receiver with `stream/credit`, exactly as for uploads. |
| `tunnel/close` | notification, both | `{ stream, reason? }`. Either end closing its socket closes the tunnel; the other end closes its socket and forgets the stream. |
| `preview/ports` | host → daemon | → `{ ports: [ { port, host, pid?, command?, cwd? } ] }`: TCP ports listening on loopback or any address on the target, owned by the target user. `cwd` is the listening process's working directory when it can be read, so the window can match a port to a project folder. Bulk response. |

- Tunnel data is **bulk** class and never delays control traffic ([03](03-protocol.md#scheduling-and-flow-control)).
- Tunnels are not journaled, not replayed, and never retried (invariants 8 and 10 do not apply:
  a tunnel changes no state). When the connection drops, every tunnel on it closes; the browser
  reconnects by itself (hot-reload clients do) once the target is back.
- `hirdd` caps open tunnels per connection (256) and closes any stream whose socket errors.
  It accepts any host name or address (an IPv6 literal with or without brackets) and resolves
  names itself, on the target; `localhost` is pinned to `127.0.0.1` and `::1`. It rejects with
  `invalid_params` only what cannot name a TCP host: empty, over 253 characters, a path, `@`,
  whitespace or control characters. A name that does not resolve is `connection_failed`.
- The optional `features` list in the `initialize` result advertises `portForward`; an absent
  entry disables previews without probing the target. A daemon without these methods answers `method_not_found`; the dialect folds that into a
  missing **`portForward`** target feature, and the window then shows no preview controls for
  that target. Nothing outside the dialect looks at a version.
- Port discovery: `/proc/net/tcp` and `/proc/net/tcp6` (state `0A` LISTEN) with inode → pid via
  `/proc/<pid>/fd` on Linux and WSL; `lsof -nP -iTCP -sTCP:LISTEN` on macOS; `netstat -ano`
  (or `Get-NetTCPConnection`) on Windows. It runs only when asked. Ports of `hirdd`, of the Codex
  daemon and other HIRD-owned processes are left out.

## Hub (attach protocol)

The hub owns every listener (invariant 14). The window never talks to the target directly.

| Method | Purpose |
| --- | --- |
| `hub/preview/proxy` | `{ target }` → `{ socksPort }`. A SOCKS5 server (no authentication; `CONNECT` only) on `127.0.0.1`, bound to one target. Each `CONNECT` (IPv4, IPv6, or a host name, which is passed on unresolved — SOCKS5 address type 3 — and resolved on the target) becomes one `tunnel/open` to that host and port on the target. Asking again for the same target returns the same server. |
| `hub/preview/proxyClose` | `{ target }`. Stops it and closes its connections. |
| `hub/preview/open` | `{ target, port, host? }` → `{ url, localPort }`. A plain forward for the system browser: binds `127.0.0.1` on a free port (the same number as the target's when it is free, else any) and returns `http://127.0.0.1:<localPort>/`. Opening the same target and port again returns the same listener. |
| `hub/preview/close` | `{ target, port }`. Stops the listener and closes its connections. |
| `hub/preview/list` | → an array of open proxies and forwards: `{ target, kind: "proxy" \| "forward", port?, localPort, connections }`. |

- Every connection accepted on a forward, and every `CONNECT` on a proxy, becomes one
  `tunnel/open` on that target's connection. While the target is not connected, an accepted connection is closed at once.
- The target's connection state exposes support as `daemon.portForward`. Creating a listener
  requires a connected target with this feature. The hub reports `target_offline` or
  `capability_missing` otherwise. Closing and listing listeners also work while their targets
  are offline, as does requesting the port of an existing listener. A SOCKS `CONNECT` takes
  any destination (P323); the hub refuses only a name that cannot be a host (empty, over 255
  bytes, whitespace or control characters) with `0x02`, as it does when the target rejects
  the destination (`invalid_params`). Refused by the target server: `0x05`. Other tunnel-open
  failures (including a name the target cannot resolve): `0x01`. `hub/preview/open` takes the
  same hosts.
- A listener lives until it is closed, its target is removed, or the hub exits. It is not
  persisted.
- One forward per port, so in the system browser each server is its own origin.
- Everything binds loopback only. Chromium cannot authenticate to a SOCKS proxy, so anyone on
  the host can use a proxy or forward while it is open, as with `ssh -D` and `ssh -L`; that is
  accepted and stated here. A proxy reaches what the target reaches; it never reaches the host's
  own network.

## Window

Available on desktop. Tabs, their state and
the browser host are managed once, in the Rust controller; a front end only draws a tab's frames
and sends input back (see [The browser host](#the-browser-host)).

The Rust window controller keeps the tab list, active tab, split ratio, and full-screen flag in memory under the complete target/thread key. It obtains a proxy asynchronously on the first navigation. The new-tab page needs only port discovery. A failed proxy request leaves the address editable.

### Opening the browser

- A **+** button in the title bar, just left of **Minimize**, opens a small menu with **Browser** and, on targets that support it, [**Files**](12-files.md).
- **Browser** splits the main area: the chat on the left, the browser on the right, a draggable
  divider between them. If the thread already has a browser area, it is shown and focused, and a
  new tab is added.
- The browser area belongs to **the thread** (the chat instance) that is open: each thread has
  its own tabs. Switching to another thread shows that thread's browser area, or none; switching
  back shows its tabs as they were. Tabs are not kept across a restart of the window.

### The browser area

- **Tabs** along its top: favicon, title (ellipsised), close; a **+** after the last tab offers Browser and Files; there is no limit. Middle-click closes a tab. Closing the last tab closes the area
  and the chat takes the whole width again.
- **Toolbar** under the tabs: back, forward, reload (stop while loading), the address field
  (shows the page's own URL, e.g. `http://localhost:5173/`; editable; Enter navigates; a bare
  `5173` or `:5173` means `http://localhost:5173/`), **Open in browser**, **Inspect**, and
  **Full screen**.
- **Full screen** hides the chat: the browser takes the whole container (the sidebar and title
  bar stay). The button becomes **Restore**, which brings the split back at the width it had.
  Hold Ctrl and press Tab to highlight the next tab in the full-screen switcher. Releasing Ctrl
  selects it. Escape closes the switcher and keeps the current tab. The binding is in Settings.
- A new tab with no address shows the thread target's **discovered ports** (below) as a list to
  pick from, and the address field.
- `localhost`, `127.0.0.1` and `[::1]` in a tab mean **the thread's target**, never the host:
  they go through the hub's proxy for that target. So does every other address: a tab sees the
  network from the target, never from the host (P323), so an agent driving a tab reaches nothing
  its shell on that target cannot already reach.
- A tab driven by an agent shows a small agent mark (the harness logo) beside its title while
  the agent acts on it.
- Ctrl-clicking an HTTP or HTTPS link opens it in the UI host's default browser. Loopback links
  use the target's existing forward. On an isolated HTML tab, Ctrl-click asks **Open in your
  browser?**, shows the HTTP(S) URL and focuses **Cancel**. Only confirming opens the link,
  even when **Network** is off. The page's context menu follows the host UI theme.

### Isolated HTML tabs (P364, P593)

Opening a generated HTML artifact or an HTML file snapshot in the integrated browser shows the
original filename and a row of two checkboxes in the egui browser header.

- **JavaScript** allows the document to run scripts. With Network off, inline scripts can run.
- **Network** allows remote styles, images, fonts, media and connections through the thread
  target's proxy. Remote scripts require both permissions. Chromium still applies its usual
  mixed-content and CORS rules.

Both settings start off, and each checked control uses the accent color. They are independent
and belong to the current tab for its lifetime in the window. The user can reach each
control with Tab and change it with Space. The browser keeps the same tab and reloads the
snapshot in a fresh CEF browser and request context. It attempts to restore the document's
scroll position after loading. **Reload** and automatic browser-host recovery use the tab's
current permissions. Reopening the file in a new tab starts with both off.

The document retains its sandboxed opaque origin with either permission on. It cannot read
other tab storage, use HIRD's private browser pages, navigate the integrated tab to another
site or open `file:` URLs. The snapshot is the only file the native resource handler serves.
The resource filter blocks file and internal browser schemes and allows remote HTTP(S) and
WebSocket subresources only with Network on. The isolated context uses a deliberately
unreachable proxy when Network is off. The agent's `browser_*` tools have no permission
commands. `browser_eval` on an isolated HTML tab requires JavaScript to be on.

#### Desktop verification

Use a matching CEF adapter on Arch Linux or Windows. Open a tall
`.html` or `.htm` snapshot containing an inline script and visibly different remote CSS and
JavaScript from a server reachable through the target. The [native probe](../crates/hird-preview/README.md#tests)
exercises the four permission combinations at the CEF pipe.

- Tab to each checkbox, press Space and check that focus and the selected tab stay in place.
  Verify the accent checkmark and that changing one permission preserves the other.
- Try both off, JavaScript only, Network only, then both on. The inline script needs
  JavaScript, the stylesheet needs Network, and the remote script needs both.
- Scroll partway down before a toggle. Check the position after reload with scripts enabled
  and disabled. Verify that switching tabs preserves permissions and reopening the same
  document starts off/off. Ordinary web tabs and non-HTML artifacts have no checkboxes.
- With both on, verify that ordinary clicks and script navigation cannot leave the snapshot,
  another tab's cookies and local storage are unavailable, and a file URL cannot read a
  neighboring file. Check page Inspect. Ctrl-click an HTTPS link with Network off and verify
  that only **Open** launches it and **Cancel** starts focused. Verify that Ctrl-click filters
  links with other schemes.

### Ports

While a thread's browser area is visible (or the new-tab page is open), the window asks
`preview/ports` on its target about every 5 s (never while hidden, and never when the target
lacks `portForward`). Ports whose `cwd` is inside the thread's project folder are listed first.

### DevTools

DevTools open in their own top-level window: F12 in a tab, **Inspect** in the toolbar, or
**Inspect element** in the page's right-click menu (opened on that element). One per tab, titled
"DevTools — <tab title> · <machine>"; opening again focuses it; closing the tab closes it.

### Without the browser host

When the browser host exits unexpectedly, the window starts a fresh host and reloads each open
tab at its last address. The browser retries with an increasing delay if the host keeps exiting.
In a build without the `preview` feature or CEF runtime, **Browser** in the + menu is disabled.
**Open in browser** can still forward a target server to the host's default browser.

## Agents

Every tool below is one `browser/call { threadId, action }`. The daemon derives the thread id
from the authenticated attachment, never from the tool's arguments. The hub adds its
connection’s `target` when forwarding `hub/browser/call { target, threadId, action }` to the
window, which looks each tab up only inside that target and thread's browser area. Requests
and results use the same `kind` tag; a tab id is an opaque string from `list` or `open`. An
element is named by `ref` (from the latest snapshot) or `selector` (CSS, first match), not both.

| Kind | Action fields | Result fields |
| --- | --- | --- |
| `list` | — | `tabs: [{ tab, url, title, loading }]` |
| `open` | `url` (a URL, `host:port` or bare port) | `{ tab, url, title, loading }` after the load (bounded) |
| `close` | `tab` | — |
| `navigate` | `tab`, and `url` or `history: "back" \| "forward" \| "reload"` | `{ tab, url, title, loading }` after the load (bounded) |
| `snapshot` | `tab` | `tree` (accessible text) |
| `screenshot` | `tab, selector?, format?` (`png`, the default, or `jpeg`) | `data` (base64), and from hosts that have them `format` and `observation` ([computer use](#computer-use-p734)) |
| `click` | `tab`, and `ref`, `selector`, or `x, y` (viewport CSS pixels) | — |
| `pointerClick` | as `click`, plus `button?` (`left`, `right`, `middle`), `count?` (1–3), and the pointer options | `picture?` |
| `move` | `tab, x, y`, pointer options | `picture?` |
| `scroll` | `tab, x, y, dx, dy` (CSS pixels; positive is down and right), pointer options | `picture?` |
| `drag` | `tab, path` (2–100 points), `button?`, pointer options | `picture?` |
| `type` | `tab, text, ref?, selector?, clear?` (no element: the focused one) | — |
| `press` | `tab, key, ref?, selector?` (`Enter`, `Tab`, `Escape`, `ArrowDown`, `F5`, `Control+a`, …) | — |
| `eval` | `tab, expression` (a promise is awaited) | `value` (JSON; `null` for `undefined`) |
| `console` | `tab, cursor?` | `entries: [{ level, text }], cursor` |
| `network` | `tab, cursor?` | `entries: [{ url, method, status?, durationMs?, error? }], cursor` |

The window carries the calls out in its controller (`crates/hird-app/src/preview_agent.rs`),
on desktop through the DevTools protocol of each tab inside the browser host:

- `open` adds the tab after the thread's tabs without changing the active tab, so the user's
  view does not switch (a thread's first tab does open its browser area). A tab an agent drives
  is started and kept rendering while hidden, so screenshots and input work, but it is not shown.
- `open` and `navigate` wait for the load: done when the page has loaded, or after 1.5 s idle;
  at most 20 s, after which the tab is returned with `loading: true`.
- `snapshot` is an outline of the page (roles, names, values, `[ref=eN]` on interactive
  elements, at most about 200 kB). A sensitive field never shows its value, only
  `sensitive filled` or `sensitive empty` (P731): a password input, or a field whose
  `autocomplete` names a password, a one-time code or a payment card (`current-password`,
  `new-password`, `one-time-code`, `cc-number`, `cc-csc`, `cc-exp`, `cc-exp-month`,
  `cc-exp-year`). A ref stays the same for the element's life; a ref to an
  element no longer on the page is an error asking for a new snapshot.
- `click` scrolls the element into view and dispatches mouse events at its centre; `type`
  focuses it and inserts text (`clear` replaces the current value); `press` dispatches the key
  down and up. These are real input events, as from the user.
- Errors in the page (no element matches, an exception in `eval`) and a refused DevTools command
  are returned to the agent as tool errors; nothing is retried. A call is answered within 25 s;
  the hub gives up at 30 s.
- While an agent acts on a tab, and for 3 s after, the tab shows the agent's harness logo
  (`BrowserTab.agent`, the provider kind).
- A window built without the browser host answers `method_not_found`, so the hub offers the
  call to another window.
- A page dialog (`alert`, `confirm`) blocks the page until the user answers it; an agent's
  call on that tab waits and then times out. Agents never answer page dialogs.

The hub sends a browser call to the thread's selected host when a capable client has
registered (see [Host selection](#host-selection-confirmed-p444)). The legacy window fallback
applies to clients that have not registered the browser-host capability.

A window registers only after its browser engine's runtime check passed. A window whose
engine cannot start (a CEF runtime file missing, a build without the browser host) never
registers and **declines** every agent call it is offered with `method_not_found`, so the hub
offers it to the next window or answers `no_window` (P746). The reason stays in the user's side
pane; an agent never sees it. A tab's own error (a document it cannot show) does not count: only the
engine's startup check does.

The daemon immediately reports `no_window` if no host is attached. The hub can return
the same error when it has no window. When no paired profile can serve either, the agent is
told what to do, naming its machine: "No browser is available for this thread: pair a browser
profile on ‹machine› (HIRD Settings → Browsers) and keep it open, or open a HIRD window whose
browser works." (P746) Successful results use bulk priority and must fit
one protocol message frame, including JSON and base64 overhead. Screenshots require confirmed
effective image support and reach the harness as MCP `image` content with MIME type `image/png`
or `image/jpeg`; a picture with an observation is preceded by a text block describing it.

An agent can use its own thread's browser through tools `hirdd` serves to the harness, like the
mesh tools ([10](10-agent-mesh.md)):

| Tool | Does |
| --- | --- |
| `browser_open` | Opens a tab in the calling thread's browser area (opening the area if needed), at a URL or a port; returns the tab id. Does not switch the user's view or take focus. |
| `browser_list` | The thread's tabs: id, URL, title, loading. |
| `browser_close` | Closes a tab. |
| `browser_navigate` | URL, back, forward, reload; waits for the load to finish (bounded). |
| `browser_screenshot` | A PNG (device pixels) or JPEG (CSS pixels) of a tab or an element, returned as an image to harnesses that take images, with its observation ([computer use](#computer-use-p734)). |
| `browser_snapshot` | The page's accessible text tree, with references the actions below can use. |
| `browser_click` · `browser_type` · `browser_press` | Act on an element (by snapshot reference or CSS selector) or at coordinates. A click may use the right or middle button, be a double or triple click, and hold modifier keys. |
| `browser_move` · `browser_scroll` · `browser_drag` | Hover at a point, turn the wheel over a point, or press, move through a path and release ([computer use](#computer-use-p734)). |
| `browser_eval` | Run JavaScript in the page and return its JSON result. |
| `browser_console` | Console messages and uncaught exceptions since a cursor. |
| `browser_network` | Failed and recent requests (URL, method, status, timing) since a cursor. |

- An agent only ever sees and drives **its own thread's** tabs. The user's tabs and the agent's
  are the same tabs: the user can watch, take over with the mouse, or close them.
- The calls travel hirdd → hub → window as host requests (`browser/call`, `hub/browser/call`); the window's controller
  carries them out on the browser host. When no window process is running (the user quit it), a
  tool answers "No HIRD window is open; the browser needs one" — it does not start a window.
- The hub prefers a window showing the calling thread and offers the call to another attached
  window if the first reports `method_not_found`.
- Actions are recorded in the transcript as the tool calls they are; nothing is hidden from the
  user, and no tool answers an approval or a question (invariant 13).
- Console, exception and network buffers are kept per tab, bounded (about 1 000 entries each),
  from the moment the tab opens, whether DevTools is open or not.

## The browser host

CEF runs in a separate **browser host** process started by the window controller on the first tab and exited when the last tab closes (CEF must be initialised on a
process's main thread and cannot be started again after shutdown, so it cannot live inside the
window process). Each tab's frames are written to **shared memory** (BGRA, with dirty
rectangles); a pipe carries commands, input, and notifications (URL, title, loading, cursor,
popups, context menus, dialogs, console). The egui window draws a frame as a texture. Automation uses the DevTools protocol of each tab inside the host.

### Desktop voice calls

A desktop voice call opens a separate, offscreen browser host using the installed CEF
runtime. The Linux desktop uses the same isolated call host as Windows when the CEF runtime is installed.
Its private pipe accepts only the call page and its controls. The host serves that
page from memory at `https://hird-call.invalid/call` in a fresh request context. Only the
page's main frame can request microphone audio. The normal browser host retains its
target's SOCKS and WebRTC policy.

The call page uses Chromium's WebRTC capture, playback and audio processing. It sends the
complete offer and readiness or failure events over the pipe. The controller sends the
answer and mute commands back over that pipe. Closing the page releases its microphone
track and peer. No frame surfaces are exported for the call page. See the
[voice call contract](plan/voice-call.md).

### CEF details

- Off-screen rendering: `OnPaint` buffers (BGRA) are copied, dirty rectangles only, into an egui
  texture, and only the window showing that preview is asked to repaint. Works with every
  renderer (glow, wgpu, software). The GPU path (`OnAcceleratedPaint`) is a later optimisation.
- Input is forwarded from egui: mouse move, buttons, wheel, keys and characters, IME composition,
  focus; CEF's cursor changes set the egui cursor. `<select>` popups are drawn over the page at
  the rectangle CEF gives. The page's context menu, `alert`/`confirm`/`prompt` and file choosers
  are drawn by HIRD. In egui the shared dialog host titles a script prompt with its origin,
  shows its message and adds a field for `prompt`. OK is the default. Esc cancels `confirm`
  and `prompt`, or acknowledges `alert`.
- **Each tab has its own request context** (in-memory, so cookies and storage of two
  tabs never mix). The host keeps its own process data in a disposable session directory. Its proxy is set at runtime to `socks5://127.0.0.1:<socksPort>` for **all** hosts
  (fixed servers, bypass list `<-loopback>` so Chromium's implicit loopback bypass is removed
  and nothing goes direct). DNS for every host is resolved by the proxy, on the target. The
  same context sets `webrtc.ip_handling_policy` to `disable_non_proxied_udp`, so WebRTC cannot
  open UDP sockets from the host; a tab whose context refuses either preference is not opened.
  The values are `wire::proxy_settings` and `wire::WEBRTC_POLICY`, unit-tested in
  `hird-preview`.
- The Linux integration probe verifies an HTTP page and its WebSocket through a test SOCKS5
  endpoint, checks the pixels changed by a WebSocket message, and opens windowed DevTools
  from the windowless browser. CEF 156 accepts the manual proxy preference in
  `OnRequestContextInitialized`. Chromium applies its implicit localhost bypass to PAC URLs
  regardless of the PAC contents. [Chromium proxy documentation](https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md)
- Linux starts `hird --hird-browser-host`. The Chromium subprocesses re-enter the same binary
  with `--type=…`. Windows uses the CEF distribution's sandbox bootstrap executable and its
  matching HIRD adapter DLL. Both platforms run the native CEF message loop on the **helper**
  main thread. A control-pipe reader posts commands to that thread. The egui thread has no CEF
  loop, IPC reads or shutdown waits.
- Each view and select popup has its own file-backed shared BGRA mapping. The host sends dirty
  rectangles and pauses writes to that mapping until the controller releases its frame. If a
  paint occurs in the meantime the next available frame refreshes the entire surface. A hidden
  view calls `WasHidden`; showing it requests a fresh paint.
- The helper enables the Runtime and Network DevTools domains per tab. CDP responses retain the
  caller's id. Console messages, exceptions and network events have sequence cursors and bounded
  buffers per tab. No remote debugging listener is needed.
- The Rust binding is Tauri's `cef` 156.7.0 with CEF 156.0.31. The native adapter is built
  separately, so a normal HIRD build does not require the CEF SDK. Binary distributions and
  reproducible smoke tests are described in the [crate guide](../crates/hird-preview/README.md).

<a id="android-proposed-p380-and-p444"></a>
<a id="android-webview-p380"></a>

### Android (P380 and P444)

**Confirmed (P380).** Android runs one system **WebView** per live browser tab. The shared Rust
controller owns the tab list, selection, address and agent tool calls. **+ → Browser** opens the
same new-tab ports list and toolbar in the Android side pane. At compact width the tab replaces
the chat. At expanded width the divider splits the side pane and the chat. **Full screen** hides
the chat.

```
WebView ── loopback HTTP(S) / WebSocket ──▶ phone-local SOCKS ── attach ──▶ hub ── tunnel/open ──▶ target
WebView ── public HTTP(S) ──▶ Android network
```

- **Preview tunnel.** WebView's proxy rules send loopback names, loopback literals and
  link-local literals to the Rust controller's SOCKS endpoint bound to phone loopback. The
  page keeps its original URL and origin, including the port. Relative requests and hot
  reload use the same rules. Other hosts use Android's network resolution. Each SOCKS
  connection uses `hub/preview/tunnel { target, host, port, initialCredit }` with
  `hub/preview/tunnelClose` and the attach connection's credit and data frames. The hub
  opens `tunnel/open` on the target's existing connection (invariants 1 and 14).
- **One hub and target live on the phone.** The WebView proxy applies to the process.
  Switching hubs or to a browser tab on another target destroys the old WebViews before
  applying a new proxy. The controller keeps their addresses so the pages can reload when
  shown again. Agent calls on a suspended tab return a message telling the user where to open
  its browser. The phone's SOCKS listener is loopback-only and unauthenticated, as in P380.
- **Profiles and permissions.** Cookies and site storage belong to a WebView profile keyed by
  hub and target. A single-profile WebView clears all browsing data and awaits completion
  before loading a different hub or target. The browser requires proxy override, reverse
  bypass, document-start messaging, and either profiles or full browsing-data deletion.
  It blocks file and content URLs, denies device
  permissions and mixed content, and disables browser WebRTC in documents. A file chooser
  grants the page the URIs the user picks. HTTP(S) downloads ask for confirmation and use the
  Android share sheet for the completed file. **Open in browser** hands public URLs to
  Android's system browser. DevTools are desktop-only under P374.
- **Agent tools.** `list` and `close` run in the controller. `open` and `navigate` return
  after a bounded load. `snapshot`, `click`, `type`, `press`, `screenshot` and `eval`
  use the same tab ids and selector/ref rules as desktop. The WebView host uses native input
  events for click and key presses, awaits promises in eval and renders viewport screenshots
  as PNG. Console entries and available request timing/status are reported with cursors.
  Android network capture uses WebView callbacks and document Resource Timing, whose
  cross-origin and cache limitations apply.

### Host selection (Confirmed, P444)

The hub chooses one attached, browser-capable client for each target and thread. A phone or PC
window takes the host when the user opens or selects the thread, types, sends, answers a request,
or interacts with its transcript, side pane or browser. Repaints, notifications arriving in the
background and a thread becoming visible after reattach leave the host as it was.

A thread without input on a capable attached client follows the host of its `spawnedBy` parent.
If there is no parent host, the hub uses the capable attached client with the latest user input
anywhere. With no input history, any capable attached client can host.

**Browser on phone** or **Browser on PC** appears in the phone's browser and in the side pane's
**+** menu on both platforms. The switch moves the host immediately. The next interaction with
that thread on the other device moves it back.

A handoff closes loaded browser tabs on the previous host. The new host starts with its own
browser state, with separate page ids, history and cookies. Files and terminals stay on the
client that opened them. An in-flight call on the previous host returns an error and is never
replayed. When a host detaches, the hub resolves the thread again from the remaining clients.

Clients register their capability, watch their selected thread, and report user input and manual
switches with `hub/browser/host`. Clients debounce input on the existing attach link without
requesting a repaint. The hub sends `hub/browser/hostChanged` when placement changes. Agent calls
and results keep the existing `hub/browser/call` contract.

<a id="browser-on-the-target"></a>

## Browser on the target (P622, P638)

**Decided by the owner (2026-12-11 and 2026-12-12).** The point is *possibility*, not speed:
reaching what opens only from inside a managed machine, under its own policies, with the
browser profiles the user **already has** there. HIRD reaches them through its own Chrome/Edge
**extension**, installed in the profiles the user chooses, and HIRD manages the profiles that
have it. There is no HIRD-owned profile as the default and no DevTools launch switch: the
user's managed profiles refuse those (spike, item 4). Agents' `browser_*` tools work through it
too, with no window or phone attached. egui and Android draw the same thing from the shared
controller. Nothing may need an administrator or raise a firewall prompt. The extension ships
in the GitHub release ([installation and updates](install.md#browser-extension)).

**Built** (slice 1): the extension, `hirdd`'s side (listener, pairing, the browser × profile
list, opening a profile, agents' tools) and the protocol. **Built** (slice 2): the cast and input
in the shared controller and egui, the profile choice in the **+** menu and the Commander, and
**Settings → Browsers**. **Built** (slice 3): [Android](14-android.md#browser-on-the-target-p622-p625-p638-p680-p681) uses the same profile choices, settings, permission cards and cast model. **Built** (slice 4): the extension ships as a reproducible zip in every
GitHub release, listed in `manifest.json` ([install](install.md#browser-extension)). Text marked
*Proposed details* is HIRD's recommendation where the owner did not decide; the measurements
behind this design <a id="verify-before-building"></a>are in the [spike](research/browser-on-target-spike.md#the-extension-design-p638-2026-12-12).

```
the user's browser profile ── HIRD extension ── WebSocket, dialled ──▶ hirdd on 127.0.0.1 ══ the target's one connection ══▶ hub ── attach ──▶ egui · Android
   (chrome.debugger on a tab)                  (pairing secret,         (listens only while
                                                extension origin)        a profile is paired)
```

### What it changes

| | Local host (CEF, WebView) | Browser on target |
| --- | --- | --- |
| Which browser | HIRD's own engine on the PC or phone | The user's own Chrome, Edge, Chromium or Brave on the target, in a profile they paired, with its sign-ins and its machine's policies |
| An agent's `browser_*` tools with no client attached | "No HIRD window is open" | Carried out by `hirdd` in a paired profile: listing tabs unasked, anything else once the user allowed that thread (P680) |
| Network | The PC's or the phone's (target-local addresses through HIRD's tunnel) | Everything leaves from the target, as that browser always does |
| What a page sees | An ordinary browser | `navigator.webdriver` is false (spike). HIRD suppresses native passkeys while attached (P730). The user sees the browser's bar "… started debugging this browser · Cancel" while HIRD drives a tab |
| A tap or a scroll | Handled on the device | A round trip on the link (about 1 s on a 1 Mbit/s phone link; spike) |

### Passkeys while HIRD drives a tab (P730)

HIRD cannot display or operate an operating-system passkey or security-key prompt in a cast.
While HIRD's debugger is attached, the tab uses an empty DevTools virtual authenticator
environment and its pages see WebAuthn as unavailable. This applies to agent-driven and cast
tabs, including child frames. Public-key credential requests reject with `NotAllowedError`
so a site can offer another sign-in method. The cast shows one notice when a request is blocked.

Releasing the debugger restores native authentication. On browser-side **Cancel** or debugger
loss, Chromium removes the virtual environment, and the document shim expires within ten
seconds; a new document has the normal APIs immediately. Use the site's available in-page
methods, or sign in on the target if the organisation requires a passkey or security key.
This uses the existing debugger permission and needs a browser with flat child debugger
sessions (Chromium 125 or newer). An older paired extension still casts through its existing
attach operation. HIRD shows a notice to update that extension to enable suppression.

<a id="browsers-and-profiles-p623"></a>

### Browsers and profiles (P623, as decided on 2026-12-12)

`hirdd` lists the target's Chromium-family browsers and the profiles of each, as browser ×
profile, like the Terminal's shells (owner). A **WSL target lists the Windows side's
browsers**, a Windows target Windows', a Linux target its own (owner). Built:

- Browsers: Microsoft Edge, Google Chrome, Chromium and Brave, found by their data folder or
  their program (`daemon/src/browser/profiles.ts`). A WSL target asks Windows once, through
  interop, for the user's `%LOCALAPPDATA%` and program folders; that is a program `hirdd` runs
  on its own machine, not a channel to the target (invariant 1).
- Profiles come from the browser's `Local State`, `Default` first, with their names.
- **Whether the extension is installed** in a profile is read from the profile's preferences.
  HIRD never reads cookies, passwords or history, and never copies a profile.
- **Which profile a connected extension is.** An extension cannot name its profile. Each
  profile's extension keeps a random instance id in its own storage and announces it; `hirdd`
  finds that id in `<profile>/Local Extension Settings/<extension id>/` to learn the folder.
  A paired profile it cannot place is listed under **Other paired profiles**.
- **Opening a profile that is not running** (`targetBrowser/open`): `hirdd` starts the browser
  with `--profile-directory=<dir>` and no other switch; a running browser opens that profile in
  its own process. Its extension connects by itself (1–3 s in the spike).

### Pairing and the loopback listener (P638)

- The user asks HIRD to **pair a browser profile** (`targetBrowser/pair`). HIRD shows a one-time code, `hird:<port>:<secret>`, valid 10 minutes, which
  the user pastes into the extension's popup in that profile. A browser started with an
  extension page as its address does not open it, so there is no automatic pairing; the paste is
  also the user's explicit consent for that profile.
- `hirdd` listens on **127.0.0.1 and ::1 only**, and only while a profile is paired or a code is
  waiting. The port is chosen at the first pairing and kept, because the extension stores it.
  Binding loopback needs no administrator and raises no Windows Firewall prompt (spike).
- The WebSocket upgrade is refused unless `Origin` is HIRD's extension
  (`chrome-extension://epdphlcmihhcbdglgplobajpclnfkfjk`; more ids, for a store listing, through
  `HIRDD_TARGET_BROWSER_EXTENSION_IDS`).
- Both sides then prove they hold the secret, by HMAC-SHA256 over the other's nonce: `hirdd`
  first, so something else on the port learns nothing, then the extension. While pairing, the
  extension names the code by a hash of it, never the code. Pairing turns the one-time code into
  a secret for that profile alone, kept in `~/.hird/target-browser.json` (user-only).
- After that the extension carries out only `hirdd`'s tab, window and debugger operations, and
  sends their events. It believes nothing from a socket before that socket's server proved the
  secret: not a `ready`, not new credentials, not a call. Forgetting a pairing
  (`targetBrowser/unpair`) disconnects the profile and refuses it from then on; the extension
  keeps its copy until the user chooses **Forget** in its popup, because a refusal comes before
  any proof and could come from something that is not HIRD.
- **Keeping the connection.** `hirdd` pings every 20 s (WebSocket traffic keeps an MV3 service
  worker alive), and the extension's 30-second alarm re-dials after a worker suspend or a
  `hirdd` restart; it backs off from 1 s to 30 s.
  Events that happen while it is away are lost, so on reconnect `hirdd` lists the profile's
  tabs before serving another call: agent tabs closed meanwhile are forgotten, the rest take
  their current address, title and loading state.
- **WSL.** `hirdd` in the distro listens on loopback there. In WSL's default NAT mode WSL's own
  relay listens on Windows' 127.0.0.1 for that port and carries the Windows browser's
  connection; in mirrored mode the loopback is shared (spike). No address beyond loopback is
  needed anywhere.

### Agents' browser tools through it

- **Which browser an agent's call reaches (P746, replacing "a window first").** `hirdd`
  carries out `browser/call` in a paired profile on the agent's own machine when the thread
  uses one or drives tabs there, or when a paired profile is connected — for a WSL target, a
  profile on the Windows side, whose extension reaches `hirdd` through WSL's loopback relay. A
  window serves the thread only when no paired profile is connected, or when the user chose
  **Use this device's browser instead** for it (kept in `target-browser-threads.json` as
  `null`, which older `hirdd`s skip); if the hub then answers `no_window`, a connected profile
  serves it after all. A thread's state says `servesAgents` while its agents' calls go to a
  profile without the user's choice, so the **+** menu offers **Use this device's browser
  instead** then too (asked again when the profiles change); choosing it closes the agents' tabs there, as any handoff does.
- **Permission (P680, decided by the owner on 2026-12-12).** With no permission, an agent may
  list the tabs of the paired profiles on its own machine: their titles and addresses, and an
  id for each, nothing else. Anything more needs the user's permission for that thread and that
  profile: opening, navigating, reading the page, a picture, clicking, typing, keys, scripts,
  console, network, closing. `hirdd` asks in the agent's thread with a **browser permission**
  request (`browserPermission`) naming the browser, the profile, the machine and what the agent
  asked to do; it is an ordinary HIRD request: journaled before anything else, counted in
  *Needs you*, drawn by egui and Android from the shared controller, answered only by the user
  (never by HIRD, never by another agent's message, and not by HIRD in a never-ask mode, since
  it is not a harness tool approval), and it holds neither the thread nor its composer (P600).
  Nothing runs before the answer; a tool call waits 40 s and then tells the agent the request is
  still open, and a later answer is told to the agent.
- **The grant** is for that thread and that profile, and lasts until the user revokes it
  (Settings → Browsers lists the threads holding one, each with **Revoke**;
  `targetBrowser/revoke`) or forgets the profile. A worker does not inherit its parent's grant.
  A denial is remembered for the turn it answered, so the agent is not asked again at once. The
  answer is journaled before the grant is written: a crash between the two leaves no grant, and
  the agent is asked again.
- **Which profile an agent's new tab uses, and which one HIRD asks about (P749).** A profile the
  thread may use comes first: the one chosen for the thread's browser if it holds a grant, else
  any granted one. When such a profile is paired but not connected right now, the call waits up
  to 30 s for its extension to reconnect and otherwise says so, naming it; it never takes a
  profile the thread may not use instead. Without any grant, HIRD asks about the thread's chosen
  profile, else the first paired profile in the order they were paired, skipping one the user
  refused this thread while another is left. Which window is in front never decides it. The
  card says why it asks about this profile and which one the next try would ask about, and a
  refusal tells the agent that calling `browser_open` again asks about the other profile.
  Refusals are kept in memory: a restarted `hirdd` asks again.
- **A tab holding another extension's frame (P750, decided by the owner on 2026-12-14).**
  Chromium refuses `chrome.debugger` on a tab whose page holds a frame of another extension
  ("Cannot access a chrome-extension:// URL of different extension"), and detaches HIRD when
  such a frame appears after HIRD attached (measured on Edge 158, Linux: attaching before the
  frame and auto-attaching to iframes do not help). Password managers and assistants add such
  frames. When an agent's call on an existing tab hits it, HIRD opens the tab's address at once
  in a new HIRD tab. A call that only reads (snapshot, screenshot, console, network) runs there
  and its result begins by saying so and naming the new tab. A call that acts is **not**
  replayed on a page the agent has not seen: the agent is told the new tab and to look at it
  first; if the browser took the tab away after the action had sent input, a load or its script,
  its outcome on the old tab is `outcome_unknown`. The once is spent only when a new tab really
  opened. This happens once per thread and origin: the next refusal on that origin is
  said in words, and a reopened tab refused too is closed (HIRD opened it; the user's own tabs
  are never closed). While the user has taken control of a tab, an action on it stays refused
  and nothing opens; a read (snapshot, screenshot) still may open the new tab and run there, since
  it changes nothing on the page (P735). A new tab from `browser_open` that is refused is said in words. The user's
  cast does the same once per tab (Show again does not open more): the address opens in a new
  tab of the thread, shown in the tab strip, with a notice saying why; if that tab is refused
  too, HIRD closes it and the notice says so.
- With a grant, an agent may also drive a tab the user opened in that profile; from then on it
  is that thread's tab (owner, 2026-12-12). The user's own tabs and casts need no grant: only
  agents' tools ask. A tab another thread drives stays that thread's.
- The tools behave as in the window's browser: the same page scripts
  (`daemon/src/browser/page-scripts.ts`, kept equal to the window's by a test), the same
  addresses, key names, load wait (20 s bound, 1.5 s grace) and messages. Tab ids start with
  `tb-` and name the profile, the browser run and the browser's tab: a tab keeps its id when
  `hirdd` restarts, and after the browser restarts (when Chrome may give old ids to other tabs)
  every tab gets a new id and no thread owns it until it drives it again.
- **A new tab is an inactive tab in one of the profile's windows** (P733; it replaces P635's
  window per tab): the focused window, else one that is not minimized, else the one with the
  most tabs. The selected tab of that window stays selected, and the window is not raised. With
  no window, or when the browser puts the tab elsewhere or in front, it gets a window of its
  own, unfocused, as before; a request the browser did not answer is reported to the caller (the
  tab may exist) and never followed by a window. It opens blank, gets `chrome.debugger`, console and network
  watching, and then loads the address, so the page's first requests are seen. An extension
  with the `tabGroup` feature (P736) puts it in that window's tab group named **HIRD**, made
  when missing and found again by its name, grey; grouping neither selects the tab nor raises
  the window. An older extension leaves it ungrouped. HIRD never groups, ungroups or moves the
  user's own tabs. The user sees
  the tab in the tab strip and the debugging bar; Cancel on the bar detaches, and the next tool
  call attaches again.
- **Focus emulation while used** (P732, P733): while a cast shows the tab, and while an agent
  acts on it and for 3 s after, the tab has DevTools focus emulation on, so though it is not
  the selected tab (or its window is covered or minimized) it draws, runs its timers and
  animation frames, and takes input. The rest of the time it is an ordinary background tab.
  The browser drops it with the debugger.

### What a managed machine may forbid (spike, Edge 158)

`DeveloperToolsAvailability = 2` lets the extension connect but every attach fails ("Cannot
attach to this target"). `ExtensionInstallBlocklist = *` and `ExtensionSettings` blocking the
`debugger` permission keep it from loading. `ExtensionInstallTypeBlocklist = command_line`
blocks the spike's command-line load. Developer mode restrictions can prevent **Load unpacked**.
The policy documentation says `DeveloperToolsAvailability`'s default (0) disallows DevTools
"in the context of extensions installed by enterprise policy", which may refuse
`chrome.debugger` to a **force-installed** copy. **Unverified until it runs on the owner's
Intune-managed Cloud PC**, as is everything about that machine.

### Computer use (P734)

***Proposed** (2026-12-14).* Agents work a page by its pictures as well as by its outline: they
look, then point, click, scroll and drag where they saw something. The tools stay typed (no
script console), all input is the browser's own trusted input (`Input.dispatchMouseEvent`), and
everything falls under the same P680 grant as the other tools. No extension permission is added
and the extension is not reloaded.

- **Pointer tools.** `browser_click` takes `button` (`left`, `right`, `middle`), `count` (1–3)
  and `modifiers` (`alt`, `control`, `meta`, `shift`); a double click is two press and release
  pairs with click counts 1 and 2, so the page sees `dblclick` and a word is selected.
  `browser_move` hovers (`:hover` applies). `browser_scroll` sends a wheel of `dx, dy` CSS pixels
  over a point. `browser_drag` moves to the first point, presses, moves through the rest with
  the button held in steps of at most 24 px, 16 ms apart, and releases at the last point.
  A plain left click still travels as `click`; a click with any of the new options travels as
  `pointerClick`, which a host that predates it refuses (`method_not_found`) and the tool reports
  as "this browser can only do a plain left click", never as a different click.
- **Pictures with an observation.** Every screenshot from a host that has them carries an
  observation: an id (`o1`, `o2`, … per tab), the tab, the main frame's document (`loaderId`),
  the address, the visible page's size and scroll position in CSS pixels, the captured area's
  origin and size in viewport CSS pixels, and the image's size in pixels (read from the image
  itself); `image / area` is the scale. `format: "jpeg"` is drawn at CSS size, one image pixel
  per CSS pixel (quality 80); PNG stays at device pixels. The agent receives the image after a
  line describing it.
- **How a picture is taken.** A page that is not drawn (an inactive tab, a covered or minimized
  window) may never answer `Page.captureScreenshot`; on Edge on Windows it did not, at a scrolled
  position, within 30 s. So the visible page's picture is one fresh frame of a short screencast
  (started, one frame taken and acknowledged, stopped), which such a page still produces. The
  frame shows the whole viewport with its scrollbars; its own size in CSS pixels is the
  picture's area. With a screen scale above 1 a first frame tells that size and a JPEG is asked
  for at it. When a client's cast is streaming the tab (its frames are drawn, and a second
  screencast would take them over), or no frame comes within 5 s, or the picture is of an
  element, `Page.captureScreenshot` is used, also bounded by 5 s: "The page did not draw a
  picture in time".
- **A zoomed-out page.** A page laid out wider than a phone's screen (a cast to the phone
  emulates its viewport) is shown zoomed out. Input takes the page's CSS pixels; screencast
  frames and the DevTools overlay are in viewport pixels. A picture's area is the visual
  viewport in CSS pixels (the frame's size divided by the page's scale), so its pixels still map
  exactly; a JPEG of such a page is then smaller than its CSS size, and the observation's
  scale says so.
- **Acting on a picture.** A pointer action that names `observation` takes its points in that
  picture's pixels and maps them to the page exactly. Before anything is sent, the page is read
  again (its scroll position and size on the page's own thread, in a HIRD isolated world that
  page script cannot alter: `Page.getLayoutMetrics` reports the last drawn frame, which an
  undrawn page on Windows did not update after it scrolled): if it loaded a new document, moved to another address (also within the document),
  resized, scrolled or zoomed since the picture, the action is refused, nothing is done, and the
  error says what changed ("the page scrolled from 0,0 to 0,400") and to take a new picture.
  Nothing is guessed. Points outside the picture or the visible page are refused. Without
  `observation`, points are viewport CSS pixels of the page as it is. `observe: true` returns a
  new JPEG picture after the action, once the page has stopped scrolling (at most 1 s), so an
  agent that scrolls does not need another call. HIRD keeps 16 pictures per tab.
- **The agent's input is its own** (`daemon/src/browser/agent-input.ts`), separate from the
  replay of the user's input in a cast (P625, which is unchanged). A tab's agent actions run one
  at a time. Each input event waits for the browser's answer; a page that does not draw holds
  input, so after 150 ms the page is nudged with a one-pixel picture (as the cast does), and
  after 5 s the event's outcome is unknown. Then the tool fails with `outcome_unknown` ("it may
  or may not have happened; it was not sent again"), and the agent is told to look before
  acting again (invariant 10). A press is recorded before it is sent, so when an action fails,
  is cancelled, or its press is uncertain, its button is released, waiting at most 1 s: no
  button is left down. An action is cancelled when its tab closes, the browser's bar detaches
  HIRD, another thread takes the tab, or the user takes control (below).
- **In the window's browser** the same input kinds work (sent at once, without pacing); it does
  not keep pictures, so it refuses `observation` and `observe` in words and returns PNG
  without an observation. A host that predates all this (an older window, the Android WebView
  host) answers `method_not_found` and the tool says the browser does not support it yet.
- Masking (P731) is unchanged: a picture shows what the browser draws (password inputs are drawn
  masked), and no new tool reads text from the page.

### The agent's cursor and Take control (P735)

***Proposed** (2026-12-14); Take control **decided by the owner** (2026-12-14).* A person
watching, in a HIRD cast or at the tab itself, sees where an agent points.

- **Drawn by the browser.** `hirdd` draws HIRD's arrow (dark, with a light edge; grey while a
  button is held) with the DevTools overlay, `Overlay.highlightQuad` with a concave quad, through
  the debugger the extension already holds: no extension permission, no reload. It adds nothing
  to the page's DOM, takes no part in hit-testing, and is invisible to the page's script. It is
  in the tab as drawn and therefore in the cast's frames, also with the window covered,
  minimized or on another workspace (verified headed, Edge 158 on X11), so one arrow serves the
  physical tab and the cast. A headed browser also puts it in `Page.captureScreenshot`, so it
  is taken away while the agent's own picture is taken and drawn again after: an agent never
  sees its own cursor in an observation. (Headless Edge leaves it out of screenshots anyway.)
- **Movement.** Before an action's first move the arrow glides from where it was (ease-out,
  80–300 ms by distance, 16 ms steps); the real input waits for the glide, never more than
  300 ms. During a drag it follows each held move without waiting, and turns grey while pressed.
  The glide is skipped, and nothing is drawn, when nobody can see the tab: no client casts it
  and it is not the selected tab of a window that is not minimized (read through `tabs.get` and
  `windows.get`, at most once a second).
- **Lifetime.** `DOM.enable` and `Overlay.enable` are on only while the arrow is shown. It is
  taken away, and both are turned off, 3 s after the agent's last action, at once when the
  action is cancelled (Take control, tab closed, another thread took the tab), and by the
  browser itself when the debugger detaches (Cancel on its bar, or `hirdd` going away, which
  makes the extension detach every tab). A navigation drops it; the next action draws it again.
- **In the cast, when frames do not show it.** When the cast runs on stills (the screencast is
  silent, [frames](#frames)), stills do not carry the overlay; `castState.agent.cursor` then
  gives its position in CSS pixels and the client draws the same arrow, gliding 120 ms, painting
  only while it moves. Positions go at most every 50 ms and only when they change.
- **Take control** (owner's decision). While an agent uses the tab, both clients show a band:
  "An agent is using this tab" with **Take control**. Taking control stops the agent's action in
  flight (its button is released, bounded), takes the arrow away, and refuses the agent's input
  on that tab ("The user has taken control of this tab. Ask them in the thread to hand it back;
  nothing was done") until the user presses **Hand back**. While the user has control, the agent's
  pointer input, keys, typing, navigation and `browser_eval` (a script can do what a click can)
  are refused with those words, and so is a `browser_screenshot` of an element (finding it
  scrolls the page); it may still read: `browser_snapshot` (sensitive fields masked, P731), a
  `browser_screenshot` of the visible page, `browser_console`, `browser_network`,
  `browser_list`. An action waiting for its turn when the user takes control does not run.
- **The two never interleave.** While an agent action is in flight and the user has not taken
  control, the user's input in the cast does not reach the page, except the release of a button,
  finger or key the user already holds down there: that always goes through, so nothing of the
  user's stays held. This is decided when each sample is delivered (after the cast's playout
  delay), so a press still waiting in the cast's queue when the agent starts does not reach the
  page either. The viewport still follows the pane. An agent action does not start while the
  user holds a press in a cast, delivered or still queued: it waits up to 2 s for them to let go,
  then is refused ("The user is pressing in this tab … nothing was done"). The thread's own Stop ends the turn as
  before. Nothing is taken over silently: moving the mouse over the cast does not stop the agent.
- **Pictures never show the arrow.** While any agent picture is being taken (two may overlap: a
  `browser_screenshot` and the picture after an action), nothing is drawn; the arrow is drawn
  again only when the last picture is done.
- An older `hirdd` sends no `agent` state, and the client shows no band; an older client ignores
  it, and the agent's input still stops while it acts.
- Verified on Windows (Edge 159, VM) and on the Android emulator (API 36, over Tailscale to a
  private hub); not verified: a physical phone, the user's own DevTools open on the same tab
  (both overlays would draw).

<a id="with-a-window-or-headless-p624"></a><a id="frames"></a><a id="input-p625"></a>

### In the window (slice 2)

- **Host and the + menu.** Beside the browser host rows (P444), the **+** menu of a thread's
  browser area has a heading **Browsers on <machine>** listing the paired profiles there as
  "Browser · profile", like the Terminal's shells. Choosing one makes the thread's browser use
  it (`targetBrowser/use`), opens the profile on the machine first if it is not running there
  (`targetBrowser/open`), and opens a new tab whose address the user types. A profile that is
  neither connected nor openable reads "Not running on the machine". **Use this device's
  browser instead** stops using it and closes the thread's tabs there. **Pair a browser
  profile…** opens Settings → Browsers.
- **A link in the transcript** can open straight into a profile here: its menu's **Open in
  ‹machine›** rows (P747, [07](07-ui.md)) do what choosing the profile in the **+** menu does, and
  then open the link in the new tab once the profile is connected. `targetBrowser/use` now
  records the thread's new profile before it closes the old profile's tabs, so a tab opened
  right after it lands in the new profile.
- Opening **the Commander** requests the selected machine's profiles. **Browser on the
  machine…** (`browser-on-machine`) shows a loading message until they arrive, then lists
  the same profiles as the **+** menu.
- **Settings → Browsers**: per target, the browser × profile list with whether the extension is
  installed, paired and connected; **Pair a browser profile** shows the one-time code with
  **Copy** and how long it lasts; per paired profile **Open** (when not running) and **Forget**,
  and under it the threads whose agents may use it, each with **Revoke** (P680).
- Choosing a profile for a thread does not let its agents use it: they ask in the thread like
  any other (P680). The user's own actions in the cast need no such permission (owner,
  2026-12-12).
- **The tabs** of the thread there appear in its browser area, the user's and its agents'
  (an agent's added without changing the user's view). Each tab follows its own profile's
  connection, even before the user chooses a profile. Closing one closes it on the target.
  On reattaching to the hub, the window refreshes profiles and tabs on first use. After
  `hirdd` restarts it restores the thread's tabs when their profile reconnects.
- **One cast per tab, in the client that shows it.** The window casts only the visible
  thread's active target tab; a tab no longer drawn is uncast at the end of that frame. The
  JPEG is decoded off the UI thread, and the frame is acknowledged once it is drawn.
- **On the desktop picture path (P748).** A window that draws desktop pictures asks the hub
  for the cast's pictures (`hub/targetBrowser/pictures`, [18](18-desktop.md)). The hub then
  takes the cast's JPEG frames itself: it decodes each off its loop into a screen, marks the
  64 × 64 tiles that changed, and the desktop encoder sends only those, with the desktop's
  adaptive tiles (lossless where the page is still), paced fragments and acknowledgements.
  The viewer may hold three pictures not yet drawn. The hub acknowledges each frame to `hirdd`
  once it has decoded it, whatever the viewer is doing: the browser captures the next while a
  picture crosses the link, a newer frame replaces one still waiting, and each picture carries
  the newest screen (holding the acknowledgement while the viewer was busy made every picture
  about 120 ms old on a 1 Mbit/s link). On a slow link the pictures in motion are lean
  ([18](18-desktop.md), decision `cast-slow-link`).
  **Lossless at rest** (decision `cast-lossless-at-rest`, the owner's choice): while the hub
  draws the cast as pictures it asks `hirdd` for a lossless picture once the page settles
  (`targetBrowser/castLossless`, where `hirdd` offers `targetBrowserLossless`). Once nothing
  has gone out for 500 ms and nothing is undrawn, `hirdd` takes one PNG of the page and sends it
  as the next frame; the hub sends what it changes losslessly, in runs within the refinement
  budget beside any change (so on a slow link it does not hold input-driven pictures back), so
  text and icons are exact. The hub compares each JPEG with the JPEG before it, not with its
  screen: after the lossless picture only what the page changed since (a caret's tile) is
  applied, and the rest stays lossless though every JPEG's noise differs from it. What only
  the lossless picture showed (a toast that came and went while the screencast was quiet:
  tiles differing from the last JPEG by more than its noise) counts as changed with the next
  JPEG, so it does not stay on the screen once gone. A window that
  leaves the picture path gets the last JPEG, never the PNG.
  One per settle: a repaint of the same page (a screenshot makes the browser paint one) sends
  nothing, and a page that changes again soon after waits twice as long for the next, up to
  8 s; an animation or a video never settles and never gets one. Measured on a LAN: the PNG
  takes 32–37 ms to capture and is about 15 KB for 1280 × 800 (44–51 ms and 19 KB for a phone
  at 1080 × 1700); the page is lossless 0.9 s (1.4 s) after the last move. Input
  stays on the cast's own path. Hiding the stream, an older hub (`method_not_found`), or a
  picture the viewer cannot decode returns the cast to JPEG frames; on a hide the hub forwards
  the newest frame it took at once, so a still page is not left on an older picture. The
  window draws the pictures
  with the desktop pane's decoder; Android composites them in its cast pane
  ([14](14-android.md)).
- The toolbar has back, forward, reload or stop, and the address. A cast that ended, or whose
  page the browser on the target cannot draw at all, says so over the last picture (a covered
  or minimized window keeps casting, P732). Losing the
  connection to the hub ends the cast. Reattaching to that hub keeps the target tabs,
  selection and last picture while the window refreshes the thread's tabs. **Show again**
  starts a new cast. The window drops its local browser tabs on reattach and all tabs
  when switching to a different hub.


### Address suggestions (P737)

While the user types in the address field of a target tab (or a new one), HIRD suggests
addresses below it, from the profile that tab uses: the window as a dropdown (arrow keys,
**Enter**, **Esc**, a click), Android as a list over the cast (a tap). The shared controller
asks `hirdd` (`targetBrowser/suggest`, under the `targetBrowserSuggest` feature) once typing
pauses for 130 ms, and only for the newest text; while the answer is on its way, the earlier
rows that still match stay.

- **Sources.** The profile's history, through the extension's `chrome.history.search` (the
  `history` permission, decided by the owner on 2026-12-14; *not* `topSites`, which in Edge gave
  only its built-in default): the typed text, at most 20 results, the last 90 days, read-only.
  With it, and in its place for an extension without the `historySuggest` feature: the
  addresses the user opened through HIRD in that profile (memory only) and the profile's open
  tabs. A source that fails or is missing is left out without an error.
- **Ranking** (*Proposed details*), as a browser does where cheap: the host starts with the
  text ("dev" → dev.azure.com), then the address without its scheme, then a word of it, then
  anywhere in it, then the title; within that, times typed, visits, then the newest visit. One
  row per address; at most 8. Only `http` and `https` addresses without a user name.
- **Private to the field.** The answer goes only to the client that asked; it is not an
  operation, so nothing is journaled, logged or written to disk on the target or the hub, and
  the client drops the rows when the field is left. Agents never see it ([threat
  model](threat-model.md#browser-on-the-target-p622-p638)).
- **Older parts.** An older extension gives HIRD's own sources only; an older `hirdd` or hub
  gives no suggestions, and the field works as before. The extension change needs the user to
  **Reload** HIRD's extension in each profile ([update](install.md#update-the-extension)); the
  browser grants the new permission on reload.
- Measured on Edge 158 (headless, a throwaway profile, 2026-12-14): a search answers in about
  1 ms in the extension, newest visit first; `typedCount` is filled (an address opened by
  CDP with `transitionType: typed` counts as typed).

### On Android (slice 3)

The phone shows the profile rows under **Browsers on ‹machine›** in the side pane’s **+**
menu. After **Go**, the address field follows the target tab’s URL. As on desktop, the
toolbar offers reload or stop, and **Show again** restarts an ended cast. A target tab draws
the JPEG in a native view. The phone sends a mobile viewport
with its density and switches touch emulation with the pointer tool. An editable page
field or **Keyboard** in the toolbar brings the keyboard over the cast without resizing it.
Leaving the tab or backgrounding the client stops the cast.

### Frames and input (slices 2 and 3)

- Frames: `Page.startScreencast` through the extension, `maxFramesInFlight: 1` towards the
  browser, and up to **two pictures** at the client not yet drawn (P743): `hirdd` acknowledges a
  frame to the browser as soon as the client has room for the next, so the browser makes it
  while the last one crosses the link, and a newer one waits for a drawn one. A client draws
  the newest it has and acknowledges what it drew; older pictures it skipped leave the window
  with it. Only to a client that shows the tab; bulk class; not journaled. Measured through
  the real hub (`crates/hird-hub/tests/target_browser_latency.rs`, Edge 158, a marker decoded
  from each JPEG; [analysis](research/browser-cast-latency/analyze.py)), one picture → two:
  LAN 30 → 60 fps, input-to-picture p50/p95 94/104 → 79/87 ms; 1 Mbit/s with 75–105 ms each way,
  desktop 4.0 → 8.0 fps, 318/349 → 307/326 ms, phone (412×860 @3) 4.8 → 9.3 fps, 274/709 →
  277/587 ms; a control round trip during the cast stayed at 183–199 ms on that link (idle
  about 180). The viewport follows the client that last interacted. The picture can grow with
  the pane or display scale without restarting the cast, and without input: a client sends a
  new viewport as soon as its pane changes size (full screen, a divider, a rotated phone). The
  page's viewport follows the pane through device-metrics emulation; **the browser window on
  the target is left alone** (never moved or resized: it is the user's own window; P732), and
  the picture has the pane's size whatever the window's (a 1600×1000 page from a 900×700
  window, measured). The window fits both CSS-pixel and device-pixel images to the pane. Each
  frame reports its JPEG's own pixel size. When HIRD's tab becomes the selected tab of its window after the cast set
  its viewport, Chromium casts only what the window shows (measured on Edge 158, X11: 984×565 of
  a 1280×800 page, which also put clicks in the wrong place); a frame smaller than the viewport
  makes `hirdd` set the viewport again, at most three times per viewport, a second apart. A frame two pixels or less across is not shown (once, from Edge 159 on
  Windows with the window minimized, the screencast sent 1×1 frames for a while; cause
  unknown): `hirdd` acknowledges it to the browser and shows a still instead.
- **Covered, minimized or on another workspace (P732).** For the cast's life the tab has
  DevTools focus emulation on (`Emulation.setFocusEmulationEnabled`): the page believes itself
  focused and visible (`document.hasFocus()`, `visibilityState`), keeps running animation
  frames and timers, and the screencast keeps its rate. HIRD turns it off when the cast ends;
  the browser drops it by itself when the debugger detaches (Cancel on its bar, a lost
  bridge). Measured on Edge 158 (X11 and Wayland, 2026-12-14): a covered window went from
  0 frames (and input that never completed) to 30 fps and 80 ms input-to-picture, the same as a
  window in front; minimized, the same. **Unverified on Windows.**
- Chrome can miss the final change while a frame waits for acknowledgement. After input,
  viewport changes or a load, if no new frame arrives within 250 ms of the first change not
  yet shown (or of the last acknowledgement, whichever is later), `hirdd` asks for one JPEG of
  the visible page (a still). Continuous input does not push the still back. A native frame
  supersedes a pending still. The client acknowledges either kind once drawn. A still
  identical to the last picture is not sent.
- **When the screencast is silent** anyway (the browser reports the screencast hidden, a
  requested `requestAnimationFrame` does not run, two stills in a row were needed, or an input
  event waits for a frame that does not come), `hirdd` follows the page with stills: one in
  flight, at most one every 100 ms, after every change, and one look a second for the page's
  own changes. A screenshot draws a hidden page (measured: 33 ms, fresh content, the window
  not raised). Only when stills fail as well (twice in a row) does the client say so — "The
  browser on the machine is not drawing this page right now" — and a picture clears it. HIRD
  never switches host by itself.
- A dispatched input event completes only with the page's next frame. If one has not
  completed within 150 ms, `hirdd` asks for a 1×1 screenshot, which draws a frame and
  completes it. Nothing more is sent while one is outstanding, so nothing can pile up in the
  browser and land as a burst; stale movements behind it are dropped as usual. Held past 1 s,
  everything waiting behind it is dropped except the release of a press already delivered, so
  a press never stays without its release. A DevTools command cannot be withdrawn: an event
  held by a page that never draws lands when it draws again.
- **A press and the window (P733).** On **Linux** (X11), a mouse press or a touch start through
  the DevTools protocol on **the selected tab** of a window activates that window (a covered
  window comes to the front, a minimized one is restored), with or without focus emulation;
  keys, text, movement and wheel do not. On **Windows** (Edge 159, Windows 11, measured
  2026-12-14 in an interactive session) it does not: the foreground window, the window's Z
  order and its minimized state stayed as they were, for the selected tab too. On a tab that is
  **not** the selected one, a press reaches the page trusted and nothing is raised, restored or
  reselected on either system, with the window in front, covered or minimized. That is why
  HIRD's tabs are inactive tabs. When the user has selected HIRD's tab in a window that is not
  in front, HIRD reads the window's state before a press and again 0.4 s after the press reached the browser; only if the
  window did come forward does the cast's client get, once, "A click here brought this tab's
  browser window forward on the machine, because the tab is the one in front in that window".
  HIRD never moves or reselects the user's tabs to avoid it.
- Input (P625, owner): per pointer event, touch from a finger and mouse from a mouse; samples
  carry their capture time and `hirdd` replays them at their spacing after a short playout
  delay, dropping what went stale in a stall, so a page never gets a burst. Text as inserted
  text and composition. While the page has focus it gets Tab, the arrows and Escape. The
  window uses the input queue's capture time and skips the mouse events emulated for a touch.
  This is for the user's input only. Agents' actions stay tool calls.
- Built (*Proposed details*): the window sends each frame's samples once per pass. `hirdd`
  plays a sample at its capture time plus the first sample's delay plus 40 ms. When it is more
  than 1 s behind, it starts again from the newest sample, so a backlog is never replayed. A
  pointer move whose time passed by more than 17 ms while a newer move waits is dropped; a
  press, a release, a key or text never is.
- The page's focus is watched from an isolated world (`hird-cast`), which the page's own script
  cannot see; it only tells the client whether to show its keyboard.

### Open questions

- File choosers, downloads, the clipboard and audio in a cast tab.
- Whether a pairing belongs to a target only, or also to projects.
