# HIRD for Android

The Android client ([docs/14-android.md](../docs/14-android.md), plan in
[docs/plan/android.md](../docs/plan/android.md), work package A3). It is a thin view over the
HIRD window controller (`crates/hird-app/src/view_controller.rs`). The controller sends JSON
view frames and receives JSON commands (`{"command": "...", "payload": {...}}`).
Jetpack Compose draws those frames and sends commands over JNI.

## Build

```sh
cd android
./gradlew assembleDebug          # app/build/outputs/apk/debug/app-debug.apk
```

`versionCode` is the build id (`HIRD_BUILD_ID`, 1 locally) and `versionName` is
`<workspace version>+<id>` (`+dev` locally), so a release's APK always says the same build as the
hub it attaches to.

Gradle 9.4.1 (wrapper), AGP 9.2.1 with its built-in Kotlin, the Compose compiler plugin 2.3.10,
Compose 1.10, Material 3 1.4 (used only for sheets and dialogs, restyled to HIRD tokens).
Voice calls use libwebrtc M150 as published by the webrtc-sdk project
(`io.github.webrtc-sdk:android:150.7871.09`, BSD-3, no transitive dependencies): it tracks
upstream WebRTC releases (the older `io.getstream:stream-webrtc-android` was last published in
September 2025). It adds `libjingle_peerconnection_so.so`, stored uncompressed: 12.3 MB for
arm64-v8a (about 5.9 MB to download) and 16.2 MB for x86_64. Release APKs carry arm64-v8a only;
x86_64 is built into debug APKs for the emulator.
`minSdk` 29, `targetSdk` 36. The SDK path is in `local.properties` (not committed).

## Connecting

On first launch the app asks **Connect to your HIRD hub**: the hub's Tailscale name (MagicDNS)
or 100.x address, port 47380 unless `host:port` is given, or **Try the demo**. Intent extras
override the saved choice (`--es hubAddress` adds and selects a hub). When the selected hub does
not answer or refuses the hello (another build), the list shows which hub and why, with **Retry**
and **Hubs…**; when its controller ends (`{"stopped": {"error"}}`), a screen says why, with the
same two actions.

**Several hubs (P406, docs/14-android.md#several-hubs-p405).** **Settings → Hubs…** (below the
pages) lists the saved hubs (name, address, connection, a check on the one shown) with Retry and
Remove, and **Add a hub** (the connection screen with an optional label and Cancel; the demo is
offered only on first launch, and stays a mode of its own: Hubs… then offers Leave the demo). The
list (address, label, a stable slot) and the selection are in SharedPreferences (`hird.hubs`);
an install from before P406 brings its one hub in as the first, keeping the app's root data
directory, so its drafts survive; later hubs use `files/hubs/<slot>` (each controller needs its
own). Every hub has its own controller and `ViewStore`, all attached while HIRD runs; the window
shows the selected one, and its theme, settings and prefs are that hub's own. The others are sent
`shell.visible` hidden, so their hubs stream no open thread and the transcript cache stays small,
but each still costs an attach, a controller (some MB of native memory) and the radio waking for
its frames — the price of its notifications. With two or more hubs a **badge** (the hub's
initial, from `shell.hub.name`, else the label, else the host; initials that collide take a second
letter, then a number) sits left of the HIRD mark, and quietly (outlined) after ← in the thread's
top bar and at the top of the strip; a tap opens a drop-down of the hubs and **Hubs…**. A hub's
left-off marks are kept per hub. Remove ends the attach (never the hub), deletes its data
directory, and its notifications go.
The phone and the hub must be the same build (`hub/hello`): install the APK of the same release
as the PC's HIRD (see Releases and updates).

## Releases and updates

The native viewer build requires Rust 1.95 or later for the locked egui
controller. Install CMake and Ninja on the host. Set `ANDROID_NDK_HOME` to the installed NDK directory so bundled Opus
uses the NDK's CMake toolchain. CI uses NDK 27.2.12479018.

**Releases.** `.github/workflows/release.yml` builds the APK in its `android` job, after the
build id is chosen: `cargo ndk --platform 29 -t arm64-v8a -t x86_64 build --release -p hird-android` with the
same `HIRD_BUILD_ID` as `hird.exe`, then `./gradlew assembleRelease`. The release carries it as
`hird-android-<version>-build.<id>.apk` (asset names keep to GitHub's safe characters, as the
installer's do; release 1048's hand-built `hird-android-0.1.0+1048.apk` is also recognised) and
`manifest.json` lists it as component `android` with its SHA-256. R8 is off: the JNI entry points
and the frames are reached by name.

**Signing.** Releases are signed with the HIRD release key (RSA 4096, alias `hird`, certificate
SHA-256 `EA:C4:F7:C7:14:5A:33:FE:9F:DB:01:FE:8D:44:D0:73:19:9D:AF:99:2E:60:63:47:25:79:18:57:04:B6:06:A7`),
from the repository secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`,
`ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`. The keystore is never in the repository; the
owner keeps its one backup outside it. Losing it means no later APK can update the installed
app in place. Gradle signs a release only when all four of `HIRD_ANDROID_KEYSTORE` (a path),
`HIRD_ANDROID_KEYSTORE_PASSWORD`, `HIRD_ANDROID_KEY_ALIAS` and `HIRD_ANDROID_KEY_PASSWORD` are set
(or the Gradle properties `hird.android.keystore`, `…keystorePassword`, `…keyAlias`,
`…keyPassword`); otherwise `assembleRelease` is unsigned, and debug builds use the debug key as
before.

**Switching from a debug-signed app.** Builds up to 1048 (and every local `assembleDebug`) are
signed with a debug key. Android refuses to update an app with one signed by another key, so
before installing the first release-signed APK, uninstall HIRD from the phone once (the saved
hub and settings go with it; the hub keeps everything else). Later releases update in place.

**Updating** ([docs/17-updates.md](../docs/17-updates.md)). The pieces:
- `core/UpdateCards.kt`, tested in `UpdateCardsTest`, turns the coordinator's answer into cards.
- `core/AppUpdates.kt` does the network and the installer.
- `ui/Updates.kt` draws the cards.
- `core/Updates.kt` holds the build labels.

Each saved hub's controller puts its own build in `shell.build` and the hub's in
`shell.hub.build`. The hub's build comes from the hello, or from the hub's `window_outdated`
refusal, which the refused controller keeps. `UpdateCards.observations` hands
`[{id: slot, name, build}]` to `NativeController.updateOffers(own, hubs, latestBuild)`.
`latestBuild` comes from `AppUpdates.checkLatest()`, run once per start and on **Settings →
Check for updates**. The answer `{ui, hubs}` becomes:
- **the phone card**, *Update HIRD on this phone to build N*. Its one tap runs
  `AppUpdates.downloadUpdate(build)`: the exact build's release, then the APK to
  `cache/updates/` with a progress bar, checked against `manifest.json`. The system installer
  then opens by itself (`ACTION_VIEW` through the FileProvider, `REQUEST_INSTALL_PACKAGES`). If
  HIRD may not install apps yet, the card says so. **Allow installing** opens Android's setting,
  and the installer opens once the user comes back with it allowed.
- **a hub card** for each hub with an `offer`, which is that hub controller's own
  `shell.hub.pcUpdate` row: the button with its confirmation, each step, or the refusal's reason.
  A row with an outcome stays after the offer goes, so the user sees how it ended.
- **a hirdd row** for each `shell.updates.daemons` entry. **Update now** sends
  `updates.daemonNow {id}` to that hub's controller, after a confirmation when
  `requiresConfirmation` is set.

The cards sit at the bottom of the window, over the list or the *Update HIRD* page, and again in
Settings. **Later** hides them until the offer changes. Nothing is downloaded, installed or
requested without a tap, and a failure is shown, never retried.

## Transports

The UI does not know which transport carries the frames (`core/Transport.kt`).

- **In-process (production).** `dev.hird.android.core.NativeController` loads
  `libhird_android.so` from `app/src/main/jniLibs/<abi>/` (built by A2 from
  `crates/hird-android`) and calls `start(configJson)`, `command(handle, json)`,
  `waitFrame(handle, timeoutMs)` and `stop(handle)`. It is used whenever the library is packaged.
- **Dev TCP.** Without the library, the app connects to `127.0.0.1:47100`. Run a desktop-built
  controller behind a TCP bridge, one controller per connection, and forward the port:

  ```sh
  ~/.cargo/bin/cargo build -p hird-app
  socat TCP-LISTEN:47100,reuseaddr,fork EXEC:"target/debug/hird --view-controller fleet dark"
  adb reverse tcp:47100 tcp:47100
  ```

  Intent extras override the choice: `--es transport tcp|native`, `--es host`, `--ei port`,
  `--es scenario`, `--es theme`.

## Layout

| File | What |
| --- | --- |
| `core/ViewStore.kt` | Frame merging: each view replaces the previous one; the transcript's `rowChanges` patch rows by id and `order` reorders; a transcript without `prompts` keeps the old index. Only changed views are republished, so Compose recomposes only on change. |
| `core/Transport.kt`, `core/NativeController.kt` | The two transports. |
| `ui/Theme.kt`, `ui/Design.kt` | Resolved `shell.palette`, initial-frame `designMetrics`, Android width groups, bundled fonts, and pressed fills. |
| `ui/ListScreen.kt` | A01: the list (sidebar frame). |
| `ui/ThreadScreen.kt`, `ui/Transcript.kt`, `ui/Markdown.kt` | The thread: header, banners, transcript rows, request cards. |
| `ui/Composer.kt` | The composer, queue, running commands and control row. |
| `ui/Voice.kt`, `core/VoiceRecorder.kt`, `core/VoiceAudio.kt` | Dictation (docs/07-ui.md#voice-input): the mic in the button row when the frame has `voice`, RECORD_AUDIO asked at the first tap, `AudioRecord` on its own thread at the format's rate (or one the phone opens, resampled), ~100 ms base64 chunks to `composer.voiceAudio`, the words heard so far in place at the caret. The audio math and the caret mapping are unit-tested (`VoiceAudioTest`, `VoiceTapTest`). |
| `ui/Call.kt`, `core/CallManager.kt`, `core/CallPeer.kt`, `notify/TelecomCalls.kt`, `notify/CallService.kt` | A voice call with a thread ([docs/07-ui.md](../docs/07-ui.md#voice-calls-on-android), contract in [docs/plan/voice-call.md](../docs/plan/voice-call.md)): the phone in the button row when the composer has `call`, the one-time consent sheet, the standalone call screen (state, clock, scrollable live transcript, icon controls, minimize) and global top-of-app return banner. `CallManager` is the process's one call, so it outlives the activity; it belongs to the hub it was started on and goes on when another hub is selected (the call banner and its notification then name that hub; P406); `CallPeer` is the libwebrtc peer (Opus track, `oai-events` data channel, non-trickle offer) on its own thread; `TelecomCalls` uses the native self-managed connection for mode, focus and confirmed output; `CallProximity` holds the native proximity screen-off wake lock only on the earpiece; `CallService` is the microphone foreground service with Mute and End in its notification. |
| `core/CallModel.kt` | The call's pure logic, unit-tested in `CallModelTest`: every wire name (`CallWire`), the state machine with its deadlines and stale-frame rules (`CallMachine`), the SDP checks, the `call` frame, output routing, the clock, the consent flag. |
| `ui/Agents.kt` | The agents pill and the Related agents sheet. |
| `ui/agents/AgentsModel.kt` | The agents frame as plain values (pill entries, sheet order and folds, budget, time-limit menu, row under a held finger), unit-tested in `AgentsModelTest`. |
| `ui/Common.kt` | Marks, buttons, action sheets (context menus), `shell.dialog`. |
| `ui/Commander.kt` | The Commander (`shell.commander`) and the header sheet (A06). |
| `core/Runtime.kt` | `Connection` (hub, demo or dev TCP) and `HirdRuntime`: one `HubRuntime` (controller + store) per saved hub, or the demo alone, outliving the activity; the selection, visibility, add/remove/retry (P406). |
| `core/Hubs.kt` | The pure part of several hubs, unit-tested in `HubsTest`: the hubs list (add, remove, select, encode, migrate), names and initials, connection state, namespaced notification ids, the ongoing summary. |
| `ui/Hubs.kt` | The hub badge and its drop-down, and Settings → Hubs…. |
| `ui/Connect.kt` | The connection screen (first launch, Add a hub) and the failed-connection screen. |
| `ui/Strip.kt` | The strip at medium width (A04). |
| `notify/Notifier.kt`, `notify/HirdService.kt` | A21: the foreground service ("Keep running in the background", `shell.trayOnClose`) with the silent ongoing activity summary (P711) and Quit; one sticky high-importance notification per thread that needs you, withdrawn when answered anywhere, summarised from two up. Every hub's controller is followed (P406): ids, groups and summaries are per hub, the hub's name is the subtext when there are several, Open and Allow once / Deny carry the hub and go to it (opening switches the window to it), and the ongoing notification sums the hubs with a line per hub. |
| `core/Updates.kt`, `core/UpdateCards.kt`, `core/AppUpdates.kt`, `ui/Updates.kt` | Releases and updates: build labels and APK selection, the update cards from the coordinator's offers (both unit-tested), the download and the installer, the cards and Settings → Check for updates. |
| `core/PlatformBridge.kt` | A2's platform hooks (pickers, clipboard, URLs); `init` runs before the controller starts. |
| `ui/SidePane.kt` | The side pane (A23, A24): its state (file documents in chunks, terminal screens, `filesChange`, paste confirmation, `terminalReadPaste`, notices), the tab strip (pinned Chat, icons, marks, overflow, full screen, Rename), the Files tree. |
| `ui/pane/FilePane.kt`, `ui/pane/TerminalPane.kt` | A file or diff tab; a terminal tab. |
| `ui/pane/*Model.kt`, `ui/pane/ComposerCaret.kt` | Their pure logic, unit-tested on the JVM: the `terminalFrame` wire and screen, hardware-key routing, cells and swipes, paste; the diff layout with folds, selection → `files.add`, change navigation; tab labels and marks; the composer's saved caret. |
| `ui/transcript/` | The transcript's logic in plain Kotlin, unit-tested: the scroll anchor (`Anchor.kt`: restore by `anchorToken`, `transcript.anchor` reports, keeping the top row through folding), Copy message and the code gutter (`CopyText.kt`), the image viewer's zoom (`Zoom.kt`), mermaid saving (`DiagramFiles.kt`), the header's budget reason (`HeaderBudget.kt`), "Unread from here" (`Unread.kt`: the seen point, where the divider goes, one visit, the 200-thread LRU; tested in `UnreadTest`); `Viewers.kt` draws the image viewer and the mermaid preview, `UnreadMarker.kt` the divider and its wiring. |
| `core/LeftOff.kt` | Settings → Mark where I left off and the seen points, in SharedPreferences (never the hub). |

## Behaviour notes

- **Back.** The system Back walks HIRD's history (`shell.back`) while `shell.canBack` holds,
  then returns to the list. The ← in the thread's top bar goes straight to the list. Forward and
  the Back/Forward history lists are in the thread's ⋮ menu (`shell.forward`, `shell.history`).
- **Unread from here (P402).** Leaving a thread (another thread, the list, the app to the
  background) records the last item seen in it: the last item when the end is in view, else
  the one at the bottom of the screen. Returning scrolls a divider "New since you left · N" to
  the top, above the first item after it; nothing new opens the thread as before. An older seen
  item is reached with `transcript.prompt` through the prompt before it. The divider is placed
  once (the end is not followed and the restore anchor waits until it is; a controller focus
  keeps its scroll), stays put while items stream in, and goes when you scroll past it to the
  end or send a message. Settings → Mark where I left off turns it off.
- **Transcript text (T05).** One `SelectionContainer` covers the whole transcript, so a touch and hold starts a selection whose handles run across rows; the toolbar's Copy (and Ctrl+C) joins rows by line. Buttons, disclosure labels, chips, times and code line numbers are in `DisableSelection` and are never copied. A tap on a message shows its time and **Copy message**.
- **Selection (A03).** A tap on a row's state mark adds or removes it; once a selection exists, a
  tap anywhere on a row does. The selection bar sends `bulk.*` with the ids; Move lists the
  sections that offer a drop (`section.drop`, with the controller's reason when refused).
  Every change is reported with `sidebar.selection`; `selectionReset` clears it. Selected rows
  have a drag handle: dragging it over a group outlines the group and shows "Move to …" or the
  controller's refusal; a drop sends `section.drop` with the ids.
- **The composer's text.** The field is the source of truth while typing. The controller's `text` is ignored when it is an echo of one of our own edits
  and adopted otherwise (sent, cleared, a queued message opened for editing).
- **The controller belongs to the process** (`HirdRuntime`), not to the activity. Closing the
  window keeps it, and its attach, alive while Keep running in the background is on; Quit (in
  the ongoing notification) ends the client, never the hub. The native controller starts on the
  frame thread, and the library is loaded there too (invariant 7).
- **Request notifications follow the hub's reminder list** (`shell.requests`, P355): one per
  request, nested workers included, Allow once / Deny where the hub offers them
  (`shell.requestAction` with the list's revision; a stale one is refused, never re-sent), Open
  (`shell.requestOpen`), sound only when the count grows, a summary from two up. The request
  cards on screen are reported with `shell.visibleRequests`, and none when the app is paused.
  With an older controller without `shell.requests`, the list's needs-you rows stand in.
- **The foreground service starts when the UI thread is idle**, so a slow first frame never
  turns its start into an ANR.
- **Settings** (`ui/Settings.kt`): the page list, then a page with Back and its name. Rows,
  toggles (switches), radio and choice fields, text fields, and actions are drawn from the
  `settings` view; `settings.page`, `settings.action{id, values}`, `settings.close`.
  The measured action widths, text scale and gaps determine whether actions fit inline; otherwise they wrap below the full-width text.
  Toggles among a row's actions get their own labelled line; a disabled action's reason sits
  under the actions; key bindings are shown, not edited (they are recorded by pressing keys).
- **First run** (A15) is the `settings` view in `firstRun` mode: the sentence, the sections as
  stacked cards with their actions, and the footer. Start a thread, a Commander pick and Needs
  you open what they open: the app follows the open thread or draft (`shell.threadId`, else the
  composer `key`) for 20 s after such a command.
- **Medium and expanded width** (A04, ≥ 600 dp): the list and the thread side by side, with
  one hairline between them; horizontal system insets (the landscape navigation bar, a cutout)
  are kept clear. Medium width (600–839 dp) uses the strip (`ui/Strip.kt`, D103): the mark or
  Needs you, New, Back and Forward, vertical project names, a harness logo per thread with its
  state badge (tap opens; touch and hold shows the row card), the rate-limit bars and Settings.
  Expanded width (≥ 840 dp) shows the full list.
- **Dialogs** use the full width on a phone (Fork carries long previews); Create pull request has
  its own form (Into, Title, Description, Draft, Ask the agent).
- **Window notices:** `shell.status` (Dismiss → `shell.dismissStatus`) and a card per stopped
  WSL distro (`shell.stoppedWsl`, Start it → `shell.startWsl`) on the list; the thread shows
  the status as a banner.
- **Key bindings** are recorded with a hardware keyboard: tap the key cap, press the chord
  (`settings.action{id, values:{key, ctrl, alt, shift, command}}`, canonical key names); Esc
  cancels, Backspace or Delete clears.
- **Testing:** see "Testing on the emulator" for the emulator settings this needs.
- **Theme.** Dark, light, system (`shell.systemTheme` on every UI-mode change) and custom
  (`shell.customPalette`); the system bars follow it.
- **The composer.** `/` and `$` show the controller's skill picker; `@` queries files
  (`composer.fileQuery`) for the token at the caret; a draft starting with `!` on a thread with
  `shellCapable` switches to `!` mode; an empty composer offers the message history
  (`composerMessageHistory`); touch and hold **+** offers Paste through the controller.
- **Files and terminals** (`ui/SidePane.kt`, `ui/pane/`). A file or diff: tap a line, tap
  another to extend, then Copy or Add to composer (`files.add`, at the composer's caret as last
  reported by `composer.edit`/`composer.caret`); touch and hold selects text; a fold opens on a
  tap. A terminal: swipes scroll back (wheel notches), touch and hold then drag selects (word
  first), a tap focuses the keyboard. With a hardware keyboard every key reaches the shell except
  bindings marked Works in the terminal (`shortcuts` → `shell.shortcut`). The phone shows only the
  side pane's terminals, not the panel under the composer.
- **Demo scenes.** In the demo, touch and hold the HIRD mark for `shell.scenes`.

## Checking shared metrics

Run `./android/check-design-metrics.sh` from the checkout to check new Kotlin UI lines
for literal dp and sp values. Pass a revision to compare against a different base. Android
takes its design metrics from the controller and uses named local values before the first frame.

## Testing on the emulator

**Against a real hub on a phone-like link.** `crates/hird-app/tests/android_emulator.rs`
(`#[ignore]`) runs a hub and the real `hirdd` on its fake provider (which transcribes and can ring
a phone, but deliberately refuses media setup) under `$HIRD_EMU_DIR` (default `/tmp/hird-emu`, nothing of the user's own
HIRD), behind the shaped, tapped proxy of `tests/support/link.rs` (75 ms ± 30 ms, 1 Mbit/s) on
`127.0.0.1:$HIRD_EMU_PORT` (default 47391). The phone and the rig must be the same build:
rebuild the x86_64 library after any change under `crates/`.

```sh
cargo test -p hird-app --features hub --test android_emulator -- --ignored --nocapture &
adb shell am start -n dev.hird.android/.MainActivity --es hubAddress 10.0.2.2:47391
echo help | socat - UNIX-CONNECT:/tmp/hird-emu/ctl   # one command per connection
```

Its commands create a project at its folder (`project <name>`, for schedules), start turns, streams, approvals and an agent's call in its threads (`viewed`, a
120-turn transcript; `w0`…`w5`), send any request to the target (`rpc <method> <json>`, e.g.
`providerInstance/add` for a fake instance with other `FAKE_*` options, or
`providerInstance/update` with `onLimit`; `turn w0 /fake limit 70` then ends a turn on the usage
limit, P630), stall, drop or cut the link (`stall`, `drop`, `offline`,
`lossy`), and report what crossed it per method since a `mark` (`snap`), with chosen messages
kept whole (`kept`, `full`: the hello, compression, dictation, `op/settle`, visibility,
requests). `quit` ends it; remove its directory before the next run.
With `HIRD_EMU_HARNESS=1` the fake instance also gets a fake harness CLI on its `PATH` (P633):
**Update to 2.0.0…** (CLI and daemon package), **daemon still on 1.0.0 · Restart**, and a second,
signed-out instance with **Sign in…** and an update that never finishes (uncertain after 3 s);
every command it is given is appended to `$HIRD_EMU_DIR/harness*/cli.log`. Never the user's real
Codex or Claude Code.

For an ICE smoke test with the actual Android WebRTC library (no hub or provider needed), build
and install the debug and instrumentation APKs, grant the debug app microphone permission, and
run the device test:

```sh
cd android
./gradlew :app:assembleDebug :app:assembleDebugAndroidTest
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb install -r app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell pm grant dev.hird.android android.permission.RECORD_AUDIO
adb shell am instrument -w dev.hird.android.test/dev.hird.android.core.CallIceInstrumentation
```

The output reports only whether the SDP is valid and the candidate count, not addresses.
For an incoming call on an isolated English-language emulator, grant
`android.permission.POST_NOTIFICATIONS` as well and run
`adb shell am instrument -w -e mode incoming-webrtc dev.hird.android.test/dev.hird.android.core.CallIceInstrumentation`.
It exercises the Answer action, first-call consent, a local WebRTC audio peer, the
readiness report, and a simulated interruption. It needs no external provider.

The standalone screen and return banner can be exercised with the test APK's isolated UI
fixture (no provider or microphone):

```sh
adb shell pm grant dev.hird.android android.permission.POST_NOTIFICATIONS
adb shell am instrument -w -e mode ui dev.hird.android.test/dev.hird.android.core.CallIceInstrumentation
```

For real Telecom audio routing with a disconnected controller fixture (no provider),
run `adb shell am instrument -w -e mode route dev.hird.android.test/dev.hird.android.core.CallIceInstrumentation`.
It checks the route reported by the OS and the actual device of a silent communication audio
track; where the device exposes both routes it switches speaker → earpiece → speaker.
Emulator images with a speaker-only audio HAL verify speaker playback but cannot validate
an earpiece switch. `-e mode route-strict` requires both devices and fails rather than
skipping the switch.

For the **full WebRTC route regression**, use `-e mode route-webrtc`. This runs the actual
HIRD self-managed Telecom call and WebRTC peer with a local send-only WebRTC answerer that
generates a test tone. No external provider is contacted. The smoke test clicks the real
call screen's route buttons, checks Telecom's confirmed route and the system's active
communication AudioTrack device, and requires audio RTP packets to keep flowing on every
route (speaker → earpiece → speaker).

The stock API 36 Google APIs x86_64 emulator's primary audio policy exposes only a speaker.
For dual-route testing on Arch, create a **dedicated, disposable** AVD named
`hird-audio-route-test` (pixel_8 profile, API 36 Google APIs x86_64), boot it with
`-writable-system -no-snapshot`, and verify its identity with
`adb -s <emulator-serial> emu avd name`. Do not modify a physical phone or the normal
development AVD. On this test-only image, `adb root` / `adb remount` (reboot and remount
if requested by the emulator) allow a vendor overlay. Pull
`/vendor/etc/primary_audio_policy_configuration.xml` and keep the original. In the
primary module add these three entries alongside the existing Speaker entries:

- under `attachedDevices`: `<item>Earpiece</item>`
- under `devicePorts`: `<devicePort tagName="Earpiece" type="AUDIO_DEVICE_OUT_EARPIECE" role="sink"/>`
- under `routes`: `<route type="mix" sink="Earpiece" sources="primary output"/>`

Push the edited XML only to the dedicated emulator's vendor overlay, restore its mode
(`0644`) and SELinux file context (`restorecon`), and reboot. The unmodified SDK image is
not changed. Check `adb shell dumpsys media.audio_policy` for both Earpiece and Speaker
device ports. Install the app and instrumentation APK, grant the permissions as above,
dismiss the keyguard and set proximity to far (`adb emu sensor set proximity 10`).
Run the strict and WebRTC route tests on this emulator. The Android audio policy and
Telecom use distinct logical devices even though the emulator has one host audio backend;
this verifies actual Android media routing, not the acoustics of a physical handset.

For the native proximity smoke test, set the emulator sensor to far (`adb emu sensor set proximity 10`),
then run the same instrumentation with `-e mode proximity`. In a second terminal, on
`PROXIMITY_READY` set proximity to 0; on `PROXIMITY_NEAR_OFF` set it to 10; on
`PROXIMITY_RELEASED` set it to 0 again. It checks display off, on, and remaining on after
release. Reset proximity to 10 afterward. This requires an emulator with a proximity sensor.

Without KVM the emulator runs in software (`ANDROID_I_WANT_MY_TCG=yes emulator -avd hird-a3
-no-window -gpu swiftshader_indirect -accel off`); it boots in about ten minutes. `adb shell input
text` drops keys on it when typing fast, so type in short bursts. `adb shell setprop
log.tag.hird-cmd DEBUG` logs the name of every command the app sends (`hird-frames` logs
which views each frame changed).

Changes made to the shared AVD `hird-a3` (`emulator-5554`) for testing, to undo with the values
in brackets if the emulator is used for anything else:

- `hide_error_dialogs` was set to `1` for a while and is back to `0`: with it on, Android kills
  the app on an ANR instead of asking. The ANRs are real on this software-emulated device (a
  touch can take over 5 s to handle) and are answered with **Wait**.
- `adb root` [`adb unroot`]: to read `/data/anr` traces.
- `window_animation_scale`, `transition_animation_scale`, `animator_duration_scale` set to `0`
  [`1`]: faster, deterministic screenshots.
- `POST_NOTIFICATIONS` granted to `dev.hird.android` with `pm grant`.

The fonts in `res/font` are copies of `crates/hird-app/assets/fonts` (Ubuntu Sans Nerd Font
Propo, CaskaydiaCove Nerd Font Mono; licences beside the originals).


### Teams media adapter

`app/src/main/java/org/slimcore/media/MediaHost.kt` and `Video.kt` come from
`crates/slimcore-android/kotlin` in SlimCore revision
`2b2ae1421b18f6f87c2c8e26a7e4374ef4eafcd4`. The MIT license is included in
`app/src/main/assets/licenses/slimcore-android.txt`. The HIRD changes gate opens
on a foreground call lease, check current Android grants, and revoke device access
on focus loss or close. `TeamsVideoCodec.kt` uses Android MediaCodec.

With the debug app, its Rust library for the emulator ABI, and the instrumentation
APK installed on a dedicated emulator, run the offline synthetic check:

```sh
adb -s "$ANDROID_SERIAL" shell am instrument -w -e mode teams-media \
  dev.hird.android.test/dev.hird.android.core.CallIceInstrumentation
```

Run the same command with `-e mode teams-settings` on a fresh debug install to
exercise the Teams settings with a synthetic view, a dismissed microphone
permission dialog and an explicit sanitized trace copy.
