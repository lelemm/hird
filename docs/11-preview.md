# 11 — Web preview

A web server running on a target — usually a dev server with hot reload (Vite, webpack, Next.js)
that an agent is changing — can be seen live inside HIRD. The page and its hot-reload socket
travel over the target's one connection (invariant 1); nothing new is opened to the target.

Design status: **Confirmed** (P318–P323). The owner asked for the feature on 2026-11-24 and chose CEF
in off-screen mode, with DevTools in a separate window. A browser that runs on the target and
is cast as frames is **Proposed** (P622–P625): see [Browser on the target](#browser-on-the-target).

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
| `screenshot` | `tab, selector?` | `data` (base64 PNG) |
| `click` | `tab`, and `ref`, `selector`, or `x, y` (viewport CSS pixels) | — |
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
  elements, at most about 200 kB). A ref stays the same for the element's life; a ref to an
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

The daemon immediately reports `no_window` if no host is attached. The hub can return
the same error when it has no window. Successful results use bulk priority and must fit
one protocol message frame, including JSON and base64 overhead. Screenshots require confirmed
effective image support and reach the harness as MCP `image` content with MIME type `image/png`.

An agent can use its own thread's browser through tools `hirdd` serves to the harness, like the
mesh tools ([10](10-agent-mesh.md)):

| Tool | Does |
| --- | --- |
| `browser_open` | Opens a tab in the calling thread's browser area (opening the area if needed), at a URL or a port; returns the tab id. Does not switch the user's view or take focus. |
| `browser_list` | The thread's tabs: id, URL, title, loading. |
| `browser_close` | Closes a tab. |
| `browser_navigate` | URL, back, forward, reload; waits for the load to finish (bounded). |
| `browser_screenshot` | A PNG of a tab (or of an element), returned as an image to harnesses that take images. |
| `browser_snapshot` | The page's accessible text tree, with references the actions below can use. |
| `browser_click` · `browser_type` · `browser_press` | Act on an element (by snapshot reference or CSS selector) or at coordinates. |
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

## Browser on the target (Proposed, P622–P625)

> **Direction changed by the owner on 2026-12-12 (P638).** The browser on the target is the
> user's own browser and existing profiles, driven by a HIRD extension that dials `hirdd` on
> loopback, not a browser HIRD starts with a profile of its own. The sections below still
> describe the earlier proposal. Where they conflict with P638, P638 wins until this section
> is rewritten. Measurements: [spike](research/browser-on-target-spike.md#the-extension-design-p638-2026-12-12).

**Proposed** (the owner's idea and requirements, 2026-12-11). Nothing here is built. Text
marked *Proposed details* is the current recommendation where the owner did not specify. Text
marked **Verify** is an assumption about Chromium or the operating system that the
[spike](#verify-before-building) must confirm first.

A second form of browser. The browser runs **on the thread's target**, started by `hirdd`, and
each tab a client shows is **cast to it as frames**; the client draws the frames and sends
input back. It is a third host beside the PC's CEF and the phone's WebView, and those stay.

```
Chromium-family browser on the target ◀─ DevTools ─▶ hirdd ══ the target's one connection ══▶ hub ── attach ──▶ egui window · Android
                                                            frames: bulk · input: interactive
```

### What it changes

| | Local host (CEF, WebView) | Browser on target |
| --- | --- | --- |
| An agent's `browser_*` tools with no client attached | "No HIRD window is open; the browser needs one" | Carried out by `hirdd`; no client needed |
| Moving between the PC and the phone | The tabs close; the new host starts with its own cookies and history | The same tabs and session on every client |
| Restarting the window | Tabs are not kept | Tabs live as long as the browser on the target |
| Engine | CEF on the PC, the system WebView on Android | One engine for every client and for agents |
| Android | One hub and target's tabs live at a time (the WebView proxy is process-wide); public pages use the phone's network | No proxy on the phone; every request leaves from the target |
| A tap or a scroll | Handled on the device | A round trip on the link |
| What the client holds | The page | Pixels: no native text selection, no screen reader, no audio |

The last two rows are the price. The local host stays the better choice for hands-on use; the
target host is for agents working alone and for carrying a session between devices.

### One model, every client (P622)

**egui and Android draw the same remote browser** (owner). Tabs, the browser × profile list,
the mode, the viewport and the input rules live once in the shared Rust controller, as tabs
and the browser host do today; a front end draws a tab's frames and sends input back.

- **egui** already draws a tab from frames (BGRA with dirty rectangles) and already forwards
  mouse, wheel, keys and IME. A cast tab feeds the same texture.
- **Android** needs a new surface, because today the WebView draws itself: frames in; touch,
  mouse and keys out.
- [Host selection](#host-selection-confirmed-p444) gains a third choice, **Browser on target**,
  beside **Browser on PC** and **Browser on phone**. *Proposed details:* a tab the user opens
  uses the local host unless they pick a target row; a thread with no browser-capable client
  attached uses the target host when the target has the feature, where today the agent gets
  `no_window`.
- For a thread hosted on the target, `browser/call` is carried out by `hirdd` over the
  browser's DevTools, with the same kinds, tab ids and element references. An agent still sees
  and drives only its own thread's tabs, and the user can watch, take over or close them.

### Browsers and profiles (P623)

`hirdd` detects the Chromium-based browsers and the profiles of each (owner), as
`terminal/shells` finds the shells ([13](13-terminal.md#the-shell)):

| Target | Browsers listed |
| --- | --- |
| A WSL distro | The **Windows** side's, started through interop |
| Windows | Windows' own |
| Linux | The Linux machine's own |

The **+** menu's **Browser** and the Commander list them as browser × profile, in egui and on
Android, like the Terminal's submenu of shells. A row names the browser, the profile and the
mode it will open in.

*Proposed details:*

- **Each browser has a HIRD profile**: a data folder of its own, user-only, kept between
  runs, with a name. It is the default row. The user signs in to a site once, through the
  cast, and the session stays in that profile.
- **A browser's own profiles are listed, with a reason.** Since Chrome 136 the
  remote-debugging switches are ignored on the default data folder
  ([Chrome](https://developer.chrome.com/blog/remote-debugging-port)), so `hirdd` cannot start
  the user's everyday profile under DevTools. It is reached only through the browser's own
  consent (Chrome 144 and later,
  [remote debugging of the running browser](https://developer.chrome.com/docs/devtools/agents/use-cases/auto-connect)),
  whose dialog appears on that machine's screen for every session. Such a row says so. It is
  usable when someone can answer the dialog, at the PC or through a remote desktop.
  **Verified for Edge** ([spike](research/browser-on-target-spike.md#4-profiles-and-the-chrome-136-restriction)):
  Edge 158 refuses DevTools on its default data folder exactly as Chrome 158 does, including
  through a symlink or a trailing slash. The same on Windows 11 for Chrome 159 and Edge 159. **Still to verify:** Brave and the other
  Chromium browsers (none installed where the spike ran), and the Chrome 144 consent path.
- A profile is open in one browser process at a time. Opening a row whose profile HIRD
  already runs attaches to that browser. A profile someone opened outside HIRD cannot be
  attached: a second launch is handed to the running browser and its DevTools switch is
  dropped (spike), so such a row says *open elsewhere; close it first*.
- HIRD never copies a profile and never reads, exports or moves its cookies or passwords.
- For a WSL target, HIRD places no executable, service or firewall rule on the Windows side:
  the browser is the installed one. **Verified** ([spike](research/browser-on-target-spike.md#3-wsl-to-a-windows-browser)):
  the pipe does **not** cross interop (the browser exits: "Remote debugging pipe file
  descriptors are not open"). A bridge in Windows' own PowerShell, over interop's stdin and
  stdout, works: 3.2–3.4 ms per round trip, 55–60 frames/s, no port, nothing installed. A
  loopback port is not an option: under mirrored networking it is open to everything in the
  distro and on Windows. On a Windows target, `hirdd` spawns the browser with the pipe
  directly, as on Linux.

### With a window, or headless (P624)

The browser opens **with a window** by default, and **headless** is an option (owner). HIRD
works out by itself which of the two can run (owner).

- **Automatic** is the default: with a window when the target can show one, otherwise
  headless. The row says what was chosen and why, for example *Headless · no graphical
  session*.
- **With a window** and **Headless** remain as explicit choices when each is possible. One
  that is not possible is shown disabled with its reason.

*Proposed details:*

- **Predict.** `hirdd` reads the target's signs. On Linux: a graphical session of the target
  user (X11 or Wayland). On Windows and for WSL: an interactive session of the user, and
  whether it is active, locked or disconnected.
- **Confirm.** It opens the browser with a window and asks for one frame. With no frame in a
  few seconds, it closes that browser and opens it headless. The result is kept per target
  and checked again when the session's state changes. **Contradicted by the spike;
  *Proposed* P634 replaces it:** a window that is covered gives no frame, so the choice is
  made from whether a window could open, never from a first frame.
- The answer reaches the UI as a capability with a reason from the target (invariant 4),
  never as a rule about the operating system.
- **The mode belongs to a profile's running browser, not to a tab.** Changing it means
  reopening, which keeps the profile's cookies and loses the pages' state. So it is chosen
  when the browser starts. If frames stop later (the session was locked, say) HIRD says so
  and offers **Reopen headless**; it never switches by itself.
- A window on the target's desktop is the same browser: someone at that machine sees the
  tabs and can carry on in them.
- **Verify:** that a browser with a window keeps producing frames while the session is
  locked or disconnected, or the window is covered or minimized. **Answered for Wayland:
  no** ([spike](research/browser-on-target-spike.md#5-with-a-window-frames-when-covered-minimized-hidden-or-locked)). On
  Hyprland a covered or minimized window gives 0 frames, whatever the anti-throttling
  switches, and a covered one still reports `visible` to the page and to DevTools. What shows it
  is frames going silent together with a requested animation frame that does not fire; silence
  alone also happens on a page that does not change (P634). **Answered for Windows 11:** without the anti-throttling
  switches, covered, locked and disconnected all give 0 frames; **with them all three keep
  rendering**, and only minimized stops. *Still to verify:* a locked Wayland session, a real RDP
  disconnect, and X11 under a window manager.

### Frames

*Proposed details:*

- Frames go only to a client that **shows** the tab; nothing goes to a window out of sight
  (P619, P620). A tab an agent drives keeps rendering on the target either way: in window
  mode that needs each such tab to be its own window, because only the tab in front of a
  window renders (spike; *Proposed* P635).
- **One frame in flight.** The next is sent after the client acknowledges the last, so a slow
  link lowers the frame rate and never queues stale pictures. Size and quality follow the
  link. DevTools lets 3 frames out unless `maxFramesInFlight: 1` is passed (spike).
- **On a phone's link the cast is slow** ([spike](research/browser-on-target-spike.md#1-cost-on-a-phones-link)): about 1.5
  frames/s, 60–70% of a 1 Mbit/s link while anything moves, and about 1 s from a touch to the
  picture. Frames come at CSS-pixel size. *Proposed* P636 gives frames a share of the link
  and sends a device-resolution still once the page settles.
- Frames are bulk class and never delay control or interactive traffic. They are not
  journaled, cached or replayed (as with tunnels, invariants 8 and 10 do not apply); a client
  that returns asks for a fresh frame.
- **The viewport follows the client that last interacted**, by the rule that already chooses
  a host: its size, its density and whether it is touched. Another client showing the same
  tab draws it letterboxed. Turning the phone is a new viewport. The page lays out again; its
  state and its session stay.

### Input (P625)

**On Android without a mouse, the remote page is driven by touch, not by a mouse** (owner).
**Pointer movements never reach the page in bursts**, which could make a site take a real
user for a bot (owner).

*Proposed details:*

- **By pointer, per event.** Each pointer event already says what made it, so nothing has to
  detect a connected mouse. A finger sends touch events (several points, so pinch works) to a
  tab in touch emulation with the client's viewport and density. A mouse sends mouse events:
  hover, the right button, the wheel. Both work at once. The same rule holds in egui, so a PC
  with a touch screen sends touch.
- **Keyboard.** When an editable element takes focus in the page, the client's keyboard opens
  (the IME on Android). Text is sent as inserted text and composition, not key by key. On a
  phone the keyboard covers the cast and does not resize the remote page. DevTools has no
  focus event: focus is reported by a binding and a listener in an **isolated world**, which
  the page's own script cannot see or call (spike).
- **Batch on the wire, never at delivery.** Every sample carries the time it was captured.
  Samples of one display frame may share a message, which spares the phone's radio. `hirdd`
  replays them at their original spacing after a short playout delay (tens of milliseconds,
  following the link's jitter), and never faster than they were made.
- **After a stall, drop what is stale.** Movements that arrive together after the link
  stopped are not delivered together: `hirdd` discards the old ones and continues from the
  current position. A pause and then a jump is what a browser under load produces; a burst is
  not.
- Input rides the **interactive** lane ([03](03-protocol.md#scheduling-and-flow-control)),
  ahead of frames, and is exempt from every step that holds or joins messages (P617's
  coalescing is for streamed text).
- The same path carries touch movements and the wheel. Its cost is the playout delay added to
  the link's latency.
- **This is for the user's input only.** An agent's actions stay the tool calls they are,
  recorded in the transcript. HIRD does not shape them to look like a person's and does not
  alter what the browser reports about itself to a page. Some sites challenge or refuse a
  browser under DevTools whatever the pointer does; that is the site's decision, and HIRD does
  not work around it.

### Protocol sketch

*Proposed details; names only.* The types will be in `hird-protocol`, additive, under a daemon
feature `targetBrowser`. Without the feature the UI offers no target rows.

| Method | Purpose |
| --- | --- |
| `targetBrowser/list` | → the browsers and, for each, its profiles: name, kind (HIRD's or the browser's own), whether it is running, and for **with a window** and **headless** whether each can run, with the reason when it cannot. |
| `targetBrowser/call` | `{ threadId, action }`, host → daemon: the action kinds of [`browser/call`](#agents) for what the user does to tabs. `open` also names the browser, the profile and the mode. |
| `targetBrowser/cast` | `{ tab, viewport }` → `{ stream }`: one tab's frames on a bulk stream, one in flight; the client's acknowledgement asks for the next. `targetBrowser/uncast` ends it. |
| `targetBrowser/input` | `{ tab }` → `{ stream }`: timed pointer, touch, wheel, key and text samples for the tab, on the interactive lane. |
| → `targetBrowser/changed` | A tab's URL, title and loading state, focus entering or leaving an editable element, a page dialog, and a browser that stopped producing frames. |

The hub relays these over the attach protocol under `hub/targetBrowser/*`, as it does the
terminal's. The window still owns no target connection (invariant 14).

### Open questions

- File choosers, downloads, the clipboard and audio in a cast tab.
- DevTools for a tab on the target.
- Whether a HIRD profile belongs to a target or to a project.
- Which profile a tab opened by an agent uses. *Proposed:* a private one with no saved
  sign-ins, unless the user chose a profile for that thread's browser
  ([threat model](threat-model.md#browser-on-the-target)).

### Verify before building

One spike, with numbers, before any product code:

Results: [spike, 2026-12-12](research/browser-on-target-spike.md), with a follow-up on an Android
emulator and a Windows 11 VM the same day.

1. **Cost on a phone's link.** Bytes per second while scrolling, and the time from a touch to
   the changed pixel, through the 75 ms each way, 1 Mbit/s proxy the link tests use
   (`crates/hird-app/tests/support/link.rs`), against the same page in the local WebView.
   *Done:* the cast 73–85 KB/s at 1.3–1.8 frames/s, touch to picture ≥ 0.47 s, median 0.7–1.1 s;
   the phone's WebView 4.3 KB once, 0 B/s while scrolling, touch to picture median 93–100 ms.
2. **DevTools.** Screencast with acknowledgement, touch events (scroll, fling, pinch),
   viewport and touch emulation, and focus reporting, read from the installed Chrome and
   Edge, not recalled. *Done:* all present in Chrome 158 and Edge 158; focus needs a binding.
3. **WSL.** A Windows browser driven from `hirdd` in the distro, with nothing of HIRD's on
   Windows and no debugging port others can reach. *Done:* the pipe does not cross interop; a
   PowerShell relay over stdin/stdout does, with no port.
4. **Profiles.** The Chrome 136 restriction on Edge and Brave; a profile that is already open.
   *Done for Edge (same as Chrome, on Linux and Windows); Brave not installed.*
5. **With a window.** Frames with the session locked, disconnected, covered and minimized, on
   Windows and on Linux under X11 and Wayland; which signs predict it. *Wayland covered and
   minimized: no frames. Windows: none of covered, locked, disconnected or minimized without
   the switches; all but minimized with them. A locked Wayland session, a real RDP disconnect and
   X11 with a window manager: not tested.*
6. **What the page sees.** The intervals between pointer events under stalls of 0.2–2 s,
   against local input, and what the browser reports about itself in each mode. Recorded, not
   masked. *Done:* the proposed playout removes the bursts; `navigator.webdriver` is true in
   every DevTools mode, with a window too (P637).
7. **Footprint.** Memory of the browser and of each tab on the target. *Done:* 290–490 MB
   idle; five ordinary tabs 470–990 MB.
