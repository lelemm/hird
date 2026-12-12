# Browser on the target — spike, 2026-12-12

The seven checks of [11 — Verify before building](../11-preview.md#verify-before-building) for
the proposed browser on the target (P622–P625), run as throwaway experiments on one Linux
machine. Nothing here is product code. Every decision stays *Proposed*. Where a result
contradicts the proposal, it says so and proposes a change (P634–P637 in
[decisions](../decisions.md)).

**Where and with what.** Arch Linux, kernel 7.3.6, 16 cores, 31 GiB, NVIDIA RTX 2060. Desktop:
Hyprland 0.57.2 (Wayland) with Xwayland. Browsers installed: **Google Chrome 158.0.8127.88**
and **Microsoft Edge 158.0.4370.45**. Brave, Chromium, Vivaldi and Opera are not installed.
There is no Windows machine, phone or Android emulator here. DevTools was driven from Node
22.23 using the browsers' own WebSocket or pipe. The scripts are in
[`browser-on-target-spike/`](browser-on-target-spike/). They are throwaway, with hardcoded
`/tmp/bspike` paths.

**Profiles.** Every run used a throwaway data folder under `/tmp/bspike`, with `HOME`,
`XDG_CONFIG_HOME` and `XDG_CACHE_HOME` pointed there too, so even the "default data folder" of
item 4 was a throwaway one. The owner's real profiles were never opened, read or copied. The
folders were deleted afterwards.

**Display.** Windowed runs used a virtual (headless) output, `SPIKE`, added to the owner's
Hyprland session with `hyprctl output create headless` and placed away from the real monitor.
Windows were started on its workspace with Hyprland's `silent` rule. X11 used a rootful
Xwayland (`:99`) on that output, with no window manager. The session was never locked. Two
incidents happened, and they are recorded here because the owner was at this desktop:

- 12:19:03 UTC (09:19 BRT): moving the test window to a hidden workspace with Hyprland's
  `window.move` took keyboard focus to the virtual output and warped the cursor there. Focus
  was returned to `DP-1` about 40 s later. From then on, a guard script returned focus at once
  whenever it left `DP-1`.
- 12:40:00–12:41:06 UTC (09:40–09:41 BRT): `Target.createTarget({newWindow: true})` put new
  windows on the **focused** workspace, the owner's, three times for 6–10 s each, once
  fullscreen. The guard did not catch it, because the focused monitor did not change. The
  runs were redone with the covering window started on the virtual output instead.
- At the end: the virtual output was removed, `DP-1` was back at 0,0 with the owner's window
  focused, and no browser, Xwayland, guard or Node process of the spike was left running.

**The link.** Item 1 and item 6 need the 75 ms, 1 Mbit/s link of
`crates/hird-app/tests/support/link.rs`. Building that Rust test support would have meant a
build of `hird-app` on a shared target directory, so its `pipe` and `Shape::mobile()` were
ported to Node ([`shaped.mjs`](browser-on-target-spike/shaped.mjs)) with the same
parameters and semantics:

- per chunk, 75 ms one way plus uniform jitter of 0–30 ms, never reordered;
- 125 000 B/s serialization;
- at most 64 KiB in flight per direction, after which it stops reading;
- a whole-link stall gate.

It is a port, not the Rust proxy itself.

## Summary

| # | Check | Answer |
| --- | --- | --- |
| 1 | Cost on a phone's link | **Works, but slowly.** 1.3–1.8 frames/s, using 73–85 KB/s of the 125 KB/s link while anything moves. A touch shows its first change after ≥ 0.47 s; the median until the gesture shows is 0.7–1.1 s. Frames come at CSS-pixel size, about 2.6× blurrier than a phone's screen. |
| 2 | DevTools surface | **Yes**, in both Chrome 158 and Edge 158: screencast with acknowledgement and `maxFramesInFlight`, multi-touch, fling, viewport and touch emulation, `insertText` and IME. Focus needs a binding; one in an isolated world works and the page cannot see it. |
| 3 | WSL → Windows browser | **Not testable here**: there is no Windows machine. The experiments are listed below. |
| 4 | Chrome 136 restriction, open profile | **Edge applies it exactly as Chrome does.** A second launch on an open profile hands off to the running browser and drops the DevTools switch. Brave was not tested (not installed). |
| 5 | Frames with a window | **On Wayland (Hyprland), a minimized or covered window gives 0 frames**, and the anti-throttling flags do not change that. When covered, the page still says `visible`. A tab not in front of its window gives 0 frames. Locked, disconnected, Windows and X11 with a window manager were not tested. |
| 6 | What the page sees | Delivering on arrival gives bursts after a stall (13–22 per 8 s run, up to 64 samples coalesced in one event). The proposed playout with stale-drop gives 0–1 bursts. **Every DevTools launch reports `navigator.webdriver === true`, with a window or without.** |
| 7 | Footprint | Idle with one blank tab: 290–380 MB headless, 440–490 MB windowed (PSS of the process tree). A tab adds 2–380 MB; five ordinary tabs total 470–990 MB. |

## 1. Cost on a phone's link

**Set-up.** Chrome 158 headless with a phone viewport (412×915 CSS px, device scale 2.625,
mobile, touch emulation). `Page.startScreencast` sends JPEG with `maxFramesInFlight: 1`. A stand-in
for `hirdd` forwards each frame on the shaped link and acknowledges it to DevTools only after
the client has received the whole frame and acknowledged it back over the link: one frame in
flight, end to end, as proposed. The client sends touch events up the same link, one message
per sample.

- **Scrolling:** a finger moving 3 px per 16 ms for 6 s.
- **Touch-to-pixel:** a 60 px drag sent as one message. The time runs from sending it to the
  first frame whose `scrollOffsetY` moved ≥ 30 px, on a page that had been still for 1 s.
  Eight probes each.

| Page | Link | JPEG q | Frames/s | Frames ↓ KB/s | Input ↑ KB/s | Median frame | Touch-to-pixel median (min–max) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| test page (400 rows) | none | 60 | 57.5 | 2 698 | 4.0 | 47 KB | 29 ms (12–66) |
| test page | mobile | 40 | 1.8 | 73 | 3.7 | 37 KB | 961 ms (470–1 010) |
| test page | mobile | 60 | 1.6 | 85 | 3.7 | 47 KB | 1 100 ms (552–1 198) |
| test page | mobile | 80 | 1.3 | 85 | 3.7 | 64 KB | 719 ms (699–740) |
| en.wikipedia.org article | mobile | 60 | 1.6 | 81 | 3.6 | 50 KB | 876 ms (602–916) |
| test page, **Edge** | mobile | 60 | 1.6 | 81 | 3.7 | 49 KB | (earlier method, not comparable) |

**How to read it.**

- **The floor.** The fastest a change can show is one round trip (≥ 150 ms) plus one frame's
  serialization (47 KB ≈ 0.38 s at 125 KB/s), so about 0.5 s. That matches the minimums. The
  medians are higher because a 60 px drag often needs a second frame before it has moved
  30 px.
- **Bandwidth.** Frames use 60–70% of the link whenever anything on the page moves. The rest is
  the acknowledgement's round trip.
- **Quality.** Lowering the JPEG quality barely helps: q40 saves 20% of the bytes.
- **Input.** Sending input at 60 samples/s costs 3.5–3.7 KB/s with one JSON message per
  sample. Batching per display frame, as proposed, would cut the framing.
- **Spread.** n = 8 per row on a jittery link, so the medians move between runs. An earlier
  version of this measurement, which counted any change, gave impossible values (< 150 ms)
  because a fling from the previous probe was still running. It was discarded.

**Resolution.** With a device scale of 2.625, the screencast frames are **412×915**, the CSS
size, even with `maxWidth` 1080 or 2000. `Page.captureScreenshot` of the same tab is
1082×2402 and 183 KB at q60, about 1.5 s per frame on this link. So a sharp picture on a phone
costs about 4× the bytes. The windowed browser was not checked for this.

**Against the local WebView.** No phone or emulator was used, so the WebView side was not
measured. What can be said:

- The page itself is fetched once. The Wikipedia article is 694 KB uncached by DevTools'
  `encodedDataLength`, and the test page is 3 KB.
- Ten seconds of cast scrolling is about 800 KB, more than the whole article.
- With the local WebView, scrolling costs no link traffic, and a touch shows on the next frame
  or two of the device.

**Verdict.** On a 1 Mbit/s link the cast works but is slow: about 1.5 frames/s and about 1 s
from touch to picture. It also takes most of the link while anything moves. This confirms the
proposal's "the price" row, and makes it stronger than it was written. See P636.

## 2. DevTools, read from the installed browsers

Read from each browser's `/json/protocol` and then exercised, in Chrome 158 and Edge 158. The
results are identical in both. `*` means the protocol marks the method experimental.

| Need | Method | Result |
| --- | --- | --- |
| Screencast | `Page.startScreencast`\* with `format`, `quality`, `maxWidth`, `maxHeight`, `everyNthFrame`, **`maxFramesInFlight`**, `sendLastFrame`; `Page.screencastFrame`\*, `Page.screencastFrameAck`\*, `Page.screencastVisibilityChanged`\* | Works. **Without `maxFramesInFlight`, 3 frames go out unacknowledged**; with `1`, exactly one. Metadata includes `scrollOffsetY`, `pageScaleFactor` and both timestamps. Frames are whole JPEG or PNG pictures with no dirty rectangles. |
| Touch scroll | `Input.dispatchTouchEvent` | Works. A 400 px drag scrolls 434 px. |
| Fling | `Input.dispatchTouchEvent` (fast move, then end) | Works. 480 px in about 70 ms went from scroll 577 to 1093 over the next 2 s. |
| Pinch | `Input.dispatchTouchEvent` with two points | Works: `visualViewport.scale` 1 → 5. **`Input.synthesizePinchGesture`\* had no effect** in headless (scale stayed 1), and neither did `Input.synthesizeScrollGesture`\*. |
| Viewport and touch | `Emulation.setDeviceMetricsOverride`, `Emulation.setTouchEmulationEnabled` | Works. The page sees `maxTouchPoints` 5, `ontouchstart`, `(pointer: coarse)`, width 412, `devicePixelRatio` 2.625. |
| Text | `Input.insertText`\*, `Input.imeSetComposition`\* | Works. "olá " plus the composition "ção" gave "olá ção". |
| Focus entering an editable element | **No DevTools event.** | Needs a binding (`Runtime.addBinding`) and a `focusin` listener. In the page's main world, the binding is visible to the page as `window.__name`. **With `executionContextName` and `Page.addScriptToEvaluateOnNewDocument({worldName})`, both live in an isolated world**: the page saw `typeof window.__hirdFocus === "undefined"`, and the focus report arrived. |
| Window state | `Browser.getWindowForTarget`\*, `Browser.setWindowBounds`\* | Works. See item 5 for what it does to frames. |
| Transport | `--remote-debugging-pipe` (fd 3 in, fd 4 out, NUL-separated) | Works in both, with **no TCP listener** (checked with `ss`). |

## 3. WSL to a Windows browser — not testable here

There is no Windows machine or WSL distro on this host, so none of this was run. What
`hirdd` in a distro would need to learn, and the experiment for each:

1. **Does the pipe cross interop?**
   - *Experiment:* from the distro, spawn
     `/mnt/c/Program Files/Google/Chrome/Application/chrome.exe` with
     `--remote-debugging-pipe` and stdio `[ignore, ignore, ignore, pipe, pipe]`, as
     [`pipe.mjs`](browser-on-target-spike/pipe.mjs) does on Linux, and send
     `Browser.getVersion`.
   - *Why it may fail:* WSL interop is known to bridge stdin, stdout and stderr. Whether it
     passes fds 3 and 4 to a Win32 process, and how Chrome on Windows expects its pipe
     handles, has to be read from the Windows build, not assumed. Repeat with Edge.
2. **If not, a bridge in Windows' own PowerShell.**
   - *Experiment:* `powershell.exe` started by interop over stdin and stdout. It starts the
     browser with inherited anonymous pipes and relays the NUL-separated messages. Nothing is
     installed on Windows: the script is passed on the command line or stdin.
   - *Measure:* the added latency per message, and the cost per screencast frame (base64 JPEG
     through two relays).
3. **What a loopback port would expose** (the threat model forbids it unless decided).
   - *Experiment:* `--remote-debugging-port=0` on Windows. Is it reachable from the distro in
     NAT and in mirrored networking mode? Can another Windows user's process connect to it?
4. **Session state for P624.**
   - *Experiment:* read `query user` or WTS state from the distro, through
     `powershell.exe`. Then, with the session active, locked, RDP-disconnected and minimized:
     does a windowed browser keep producing screencast frames, with and without
     `--disable-backgrounding-occluded-windows`? Chrome on Windows has its own native
     occlusion tracking, so this has to be measured, not assumed from Wayland.
5. **Edge's background process.** Edge on Windows may already be running for the user's
   default folder (Startup Boost). That does not matter for a HIRD profile's own folder, but
   it is the "profile already open" case for the user's own profile.
6. **Detection.** Read the Windows browsers' install locations and each one's `Local State`
   profile list, and check that nothing is written on Windows.

## 4. Profiles and the Chrome 136 restriction

All runs used DevTools on a port, with a throwaway `XDG_CONFIG_HOME`. The "default folder" is
therefore the browser's default path under that throwaway folder.

| Launch | Chrome 158 | Edge 158 |
| --- | --- | --- |
| Windowed, no `--user-data-dir` (default folder) | Refused: "DevTools remote debugging requires a non-default data directory" | Same |
| `--user-data-dir` = the default path | Refused, same message | Same |
| `--user-data-dir` = a symlink to the default path | Refused | Same |
| `--user-data-dir` = default path with a trailing `/` | Refused | Same |
| `--user-data-dir` = any other folder | DevTools listening | Same |
| Headless, no `--user-data-dir` | DevTools listening (headless uses a temporary folder of its own) | Same |
| Profile already open in a window **without** DevTools; second launch **with** a DevTools port | "Opening in existing browser session." The switch is dropped and no port opens. | Same |
| Profile already open **with** DevTools; second launch | Hands off to the first; the first browser's DevTools stays | Same |
| Profile open in a window; **headless** launch on the same folder | Fails: "Failed to create a ProcessSingleton … SingletonLock: File exists"; no DevTools | Same |

**Verdict.**

- Edge applies the Chrome 136 restriction exactly as Chrome does, and the check is not fooled
  by a symlink or a trailing slash. Brave could not be tested because it is not installed.
- A HIRD profile that the user opened by hand outside HIRD cannot be attached: HIRD's launch
  is handed to that browser, which has no DevTools. The row must say *open elsewhere; close
  it first*. This adds to "Opening a row whose profile HIRD already runs attaches to that
  browser", which holds only when HIRD started it.
- Chrome 144's consent path (remote debugging of the running browser) was not tested. It needs
  someone to click the dialog.

## 5. With a window: frames when covered, minimized, hidden or locked

Measured: screencast frames per second (one in flight, acknowledged at once), `requestAnimationFrame`
calls per second, a 10 Hz `setInterval`, and `document.visibilityState`, on a page that
animates every frame.

**Wayland (Hyprland 0.57.2), Chrome 158**

| State | Frames/s | rAF/s | 10 Hz timer | `visibilityState` | `screencastVisibilityChanged` |
| --- | --- | --- | --- | --- | --- |
| Visible | 58–60 | 60 | 10 | visible | visible: true |
| Minimized (`Browser.setWindowBounds` minimized) | **0** | 0 | 1 | hidden | visible: false |
| …with `--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling` | **0** | 0 | 10 | hidden | visible: false |
| Fully covered by a fullscreen window on the same workspace | **0** | 0 | 10 | **visible** | **no event** |
| …with the same three flags | **0** | 0 | 10 | visible | no event |
| Moved to a hidden (special) workspace | 57–62 | about 240 | 10 | visible | none |
| Another tab of the same window in front | **0** | 0 | 1 | hidden | visible: false |

**X11 (rootful Xwayland, no window manager), Chrome 158**

| State | Result |
| --- | --- |
| Minimize | No effect: there is no window manager to minimize it. |
| Covered | Frames continued, but without a window manager the fullscreen window may not have covered it. Inconclusive. |
| Another tab in front | 0 frames, hidden, timers at 1 Hz, as on Wayland. |

**Not tested.**

- Locked session: there is no locker installed, and locking the owner's session was not
  allowed.
- Disconnected session, Windows, and X11 with a real window manager.
- Edge's window states. Its DevTools surface is identical, but compositor behaviour was
  measured only with Chrome.

**Prediction.** Under Wayland's session lock (ext-session-lock) the compositor stops showing
every other surface. By the covered case above, that would be expected to stop frames. This is
inferred, not measured.

**What this says about the design.**

- On a Wayland desktop that is in use, a window stops producing frames as soon as it is covered
  or minimized. That is the compositor withholding frame callbacks, and the Chromium flags do
  not change it. Being covered is everyday use, not an edge case like a locked session.
- **`document.visibilityState` and `screencastVisibilityChanged` do not report the covered
  case.** Only frames going silent shows it.
- **The proposed "Confirm" step can misjudge.** "With no frame in a few seconds, close it and
  open it headless" treats a window that happened to open covered (behind a fullscreen app) as
  "no graphical session", and silently picks headless.
- **Only the tab in front of a window renders.** In window mode a tab that is not in front
  produces no frames, its timers drop to 1 Hz, and it reports hidden. That contradicts "A tab
  an agent drives keeps rendering on the target either way", and it means two clients cannot
  each watch a different tab of one window.
- Headless has none of these limits: each target renders by itself.

See P634 and P635.

## 6. What the page sees

**Pointer intervals.** A cursor path sampled at 60 Hz for 8 s (480 samples). Stalls of 0.2,
0.5, 1 and 2 s were put on the mobile link at 1.5, 3, 4.5 and 6 s. The page logged
`pointermove` with `event.timeStamp` (or, where marked, `performance.now()` in the handler) and
`getCoalescedEvents().length`. Headless, `Input.dispatchMouseEvent`.

The delivery policies at the `hirdd` stand-in:

- **local:** dispatched at capture time, no link.
- **naive:** dispatched on arrival.
- **naive-ts:** on arrival, with DevTools' `timestamp` set to the capture time.
- **playout:** the proposed design. The first sample's delay plus 40 ms sets a fixed offset.
  Each sample is dispatched at capture time + offset, and a sample whose slot passed by more
  than one period is dropped unless it is the newest.

| Browser | Policy | Events | Interval p10 / p50 / p90 / max (ms) | Intervals < 4 ms | Bursts (5 events in < 50 ms) | Largest coalesced | Dropped |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Chrome | local | 404 | 13.6 / 16.7 / 21.3 / 590.6 | 4 | 2 | 15 | 0 |
| Chrome | naive | 253 | 0.9 / 16.7 / 33 / 2 007 | **38** | **13** | **62** | 0 |
| Chrome | naive-ts | 295 | 16.2 / 16.9 / 49.5 / 299.7 | 0 | 0 | 18 | 0 |
| Chrome | playout | 269 | 15.7 / 16.7 / 17.6 / 1 972 | 2 | 1 | 1 | 211 |
| Edge | local | 479 | 15.7 / 16.7 / 17.6 / 32.4 | 1 | 0 | 2 | 0 |
| Edge | naive | 304 | 0.1 / 13.6 / 31.7 / 2 018 | **90** | **22** | 10 | 0 |
| Edge | naive-ts, by handler time | 241 | 1.6 / 16.8 / 34.3 / 2 027 | **30** | **13** | **64** | 0 |
| Edge | playout, by handler time | 269 | 11.5 / 16.7 / 23.1 / 1 971 | 2 | 1 | 2 | 207 |

**How to read it.**

- Chrome's local run had one 590 ms hiccup on this machine; Edge's local run is the clean
  baseline.
- **Naive** delivery puts bursts in front of the page after every stall: up to 90 intervals
  under 4 ms, and one event carrying 62–64 coalesced samples.
- **Setting `timestamp` to the capture time hides the bursts only from `event.timeStamp`.**
  The handler's own clock still sees all 13 of them. So that approach masks rather than
  removes the bursts, and the design must not rely on it.
- **Playout with stale-drop** gives what P625 asks for: regular 16.7 ms spacing, a single gap
  the length of the stall, and then a continuation. About 210 stale samples were dropped.
- `isTrusted` was true for every DevTools-dispatched event in every policy.

**What the browser reports about itself.** Read by a page that POSTs its findings, so the
no-DevTools rows needed no DevTools.

| Mode (Chrome 158; Edge identical apart from its brand) | `navigator.webdriver` | User agent | WebGL renderer | Screen |
| --- | --- | --- | --- | --- |
| Headless, no DevTools | false | **HeadlessChrome**/158 | **SwiftShader** | 800×600 |
| Headless + port | **true** | HeadlessChrome/158 | SwiftShader | 800×600 |
| Headless + pipe | **true** | HeadlessChrome/158 | SwiftShader | 800×600 |
| Window, no DevTools | false | Chrome/158 | NVIDIA RTX 2060 (ANGLE, OpenGL ES) | 1920×1080 |
| Window + port | **true** | Chrome/158 | NVIDIA RTX 2060 | 1920×1080 |

In every mode: 5 plugins, `window.chrome` present, `chrome.runtime` undefined, notification
permission `default` / `prompt`, `hardwareConcurrency` 16, `deviceMemory` 32. The
User-Agent Client Hints brands name the real browser ("Google Chrome", "Microsoft Edge") in
every mode, headless included.

**Verdict.**

- Starting the browser with DevTools, by port or by pipe, sets `navigator.webdriver = true`,
  **with a window too**. A window removes "HeadlessChrome" and SwiftShader, but not the
  automation flag.
- P624's reason for defaulting to a window, "A window keeps the browser an ordinary one for
  the sites it visits", is therefore only half true. The design says HIRD does not mask what
  the browser reports, and this spike recorded it without masking.
- Not tested: whether Chrome 144's consent attach to a running browser also sets the flag, and
  windowed launch with a pipe (Hyprland's `silent` rule applies to the process it starts, so
  the pipe test ran headless only).

See P637.

## 7. Footprint

PSS of the browser's whole process tree, from `/proc/*/smaps_rollup`, 6 s after each tab
opened. This is noisy: pages keep loading and the browser merges renderer processes.

| | Chrome headless | Chrome window | Edge headless | Edge window |
| --- | --- | --- | --- | --- |
| Idle, one blank tab | 289 MB (14 processes) | 441 MB (16) | 380 MB (18) | 491 MB (18) |
| + local test page | +72 | +23 | +34 | +39 |
| + Wikipedia article | +79 | +76 | +25 | +20 |
| + Hacker News | +2 | +5 | +17 | +20 |
| + developer.chrome.com docs | +6 | **+379** | **+304** | **+321** |
| + github.com/trending | +32 | +63 | +125 | +86 |
| **Five tabs** | **466 MB** | **987 MB** | **887 MB** | **976 MB** |

- **By process type, five tabs, Chrome windowed:** browser 130, GPU 148, utility 89, renderers
  600 MB.
- **Window versus headless:** a window adds about 100–150 MB, mostly the GPU process (about
  130 MB, against about 25 MB with SwiftShader).
- **Edge:** carries about 90–130 MB more at idle, in an extension renderer.

## What contradicts the proposal, and the proposed changes

1. **Covered and minimized windows stop frames on Wayland, and the page still says
   `visible`** (item 5). This affects P624's "Confirm" step and its "if frames stop later".
   *Proposed P634:*
   - Decide **with a window** from whether a window could be opened at all. On Linux that
     means a graphical session the browser could connect to.
   - Never decide it from a first frame, and never fall back to headless because frames are
     missing.
   - Detect a stall by frames going silent, not by `visibilityState`.
   - Tell the user "The window on *target* is covered or minimized; frames resume when it is
     shown", with **Reopen headless**. Covering is ordinary use, not a rare event.
2. **Only the tab in front of a window renders** (item 5). This contradicts "a tab an agent
   drives keeps rendering on the target either way" and the per-tab cast. *Proposed P635:* in
   window mode each tab HIRD casts or an agent drives gets **its own window**. Two clients
   watching different tabs then do not fight over the front tab.
3. **The cost on a phone's link is higher than "a round trip on the link"** (item 1): about
   1.5 frames/s, about 1 s from touch to picture, 60–70% of a 1 Mbit/s link while anything
   moves, and frames at CSS-pixel size. *Proposed P636:*
   - Frames get a share of the link's measured rate, so control and input keep headroom.
   - Quality and size follow it.
   - A device-resolution still (`captureScreenshot`) is sent only after the page settles.
   - The host switch tells the user that on a slow link the local host is faster. The local
     host stays the default for a tab the user opens.
4. **A window does not make the browser look ordinary to sites** (item 6):
   `navigator.webdriver` is true in every DevTools launch mode. *Proposed P637:* correct
   P624's rationale. Keep the window as the default for what it really gives: the user can
   carry on at the PC, a real GPU, and no "HeadlessChrome" in the user agent. Record the
   automation flag as a known, unmasked property of the target host.
5. **Smaller corrections to the proposal's details**, which need no decision of their own:
   - Pass `maxFramesInFlight: 1`; the default lets 3 frames out.
   - Pinch is sent as two-point `dispatchTouchEvent`, because `synthesizePinchGesture` does
     nothing in headless.
   - Focus is reported through a binding in an **isolated world**; there is no DevTools event.
   - Do not set the event `timestamp` to the capture time: it hides bursts from
     `timeStamp` only, and the playout already removes them.
   - A HIRD profile that the user opened by hand cannot be attached.
