# Private development rig for the RDP sound handover

Keep probes off the production branch. No raw captures, third-party trees or credentials are tracked.
Use the existing feat/desktop-audio worktree. All probes operate there from its root, never the live home.
If restoring missing files from this branch use git restore --source origin/wip/desktop-audio-probes --worktree -- .audio
and chmod 700 .audio. Do not switch to this branch to run builds. Keep all production work committed first.
The temporary hook build scripts restore the tracked files they instrument. Do not edit during a build.
Never commit generated files or the hooks to a product PR. Tool versions and paths assume the original Arch host.

## Builds, one at a time, outside VM window

    source .audio/env
    bash .audio/optbuild
    bash .audio/drbuild && ln -f .audio/resize-test .audio/dr-test
    bash .audio/micbuild
    bash .audio/dualbuild && ln -f .audio/resize-test .audio/dual-test
    python .audio/freeprobes && bash .audio/buildfree

Check each log. The original local .audio/fbuild was configured from FreeRDP 3.33.1 under .audio/FreeRDP-3.33.1.
freeprobes edits only this scratch tree, retaining .orig files. It adds metadata about confirm active, data, DVC and
wave confirmation, RDPDR, GCC, Client Info, fast-path input and message channel activity. No raw audio.
The latest fast-path logging edit is unbuilt. Existing fbuild executable has the other probes. Approximate fresh recipe
if the existing cache is lost, with xdotool and libxdo extracted locally under .audio/x/usr, Xvfb, Ninja and FFmpeg installed:

    cmake -G Ninja -S .audio/FreeRDP-3.33.1 -B .audio/fbuild -DCMAKE_BUILD_TYPE=Release -DWITH_SERVER=OFF -DWITH_CLIENT_SDL=OFF -DWITH_WAYLAND=OFF -DWITH_X11=ON -DWITH_ALSA=ON -DWITH_PULSE=OFF -DWITH_FFMPEG=ON -DWITH_DSP_FFMPEG=ON -DWITH_DEBUG_CAPABILITIES=ON -DWITH_MANPAGES=OFF -DWITH_SAMPLE=OFF -DCHANNEL_PRINTER_CLIENT=OFF -DCHANNEL_RDPECAM_CLIENT=OFF
    python .audio/freeprobes && bash .audio/buildfree

## VM session

Require an exclusive slot and enough memory (19 GiB available before boot). Check no hird-audio-* units first.
boot starts the systemd user unit hird-audio-vm-lock with a nonblocking flock on /tmp/hird-winvm.lock.
It must stay active throughout. It checks for shut off and four snapshots and takes hird-audio-probe before starting.
Use the pinned SSH identity in .audio/vm, never reveal key contents. Driver generates credentials in RAM.
Only the synthetic HirdAudio test account is used. Never target a physical device, real speaker or microphone.
The throwaway PipeWire home was deleted. pwstart regenerates the null adapter config, not yet reverified.
Verify the private server has only hird-null before running any sound test. Keep ALSA_CONFIG_PATH and
PIPEWIRE_RUNTIME_DIR isolated and the emulator -no-audio. No sockets to the owner's desktop.

    source .audio/env
    bash .audio/boot
    until .audio/vm 'echo ready'; do sleep 3; done
    python .audio/drive.py

At ready enter one line at a time in that PTY, use </dev/null on commands. Avoid sending the password anywhere.
First run (not yet tried) sets up the synthetic marker, private null sink, FreeRDP then IronRDP variants:

    bash .audio/setupdr </dev/null >.audio/drresults 2>&1
    bash .audio/ackrun drgcc EARLY=171 </dev/null
    bash .audio/freecheck frroute NOROUTE=1 </dev/null
    bash .audio/freecheck frcaps ACK20=1 NOCONTROL=1 OLDCACHE=1 </dev/null
    bash .audio/freecheck frone ONE=1 </dev/null
    bash .audio/micrun </dev/null >.audio/micresults 2>&1

Check .audio/drfree for META, drbase/drroute/drlist/drcaps for ^meta, ^dr, ^dvc-meta, ^snd, ^layout,
^reactout, ^during, ^a-confirm. Choose EARLY and SVC0 etc from logs after validating supported bits.
NOLIST suppresses the empty device announce for diagnosis only. Never ship noncompliant capability claims.
To repeat previous matrix instead, start a fresh VM session then run bash .audio/dualrun </dev/null
and bash .audio/syncrun </dev/null (syncrun does a tiny rebuild first, move that out if under pressure).
More single variants via bash .audio/ackrun NAME KEY=VALUE. Inspect dual, drmeta, metacaps, acktrace, drain.
The probe ends after 24 resizes or kills its own binary if waves stop for 4 seconds. Run python .audio/compare NAME.
The micprobe sends generated sine only. No user devices. Does not belong in production.

## Playback matrix

After marker setup stop hird-audio-null before startall/optclean, which start it again. Check null-only routing first.
With driver run bash .audio/optclean </dev/null then bash .audio/combo opt1 for Linux idle and busy.
For manual tests use bash .audio/startall NAME </dev/null then .audio/ctl answer and bash .audio/restart </dev/null.
This starts isolated real hub+hirdd and the egui harness. Port 47392 is LAN, 47391 is shaped.
Use bash .audio/otherstart SECOND 47391 3000 for a shaped second egui viewer.
After confirming emulator slot, bash .audio/emuok then bash .audio/appinstall then bash .audio/runmatrix lan NAME
(or mobile). Only AVD yaac-phone read-only port 5584 with private ADB server 5049. Check .audio/uia for state.
Run python .audio/sync and replace the old +509500 us adjustment in dump with this boot's offset correction.
Use bash .audio/measure NAME >.audio/NAME.times and bash .audio/rotate. Analyse with
python .audio/analyse .audio/NAME.log START_US STOP_US. Per phase use python .audio/hops .audio/hub.log START_US STOP_US
and python .audio/pictures .audio/hub.log .audio/NAME.log START_US STOP_US STREAM_ID.
The shaped run, rotation, reconnect and 30-minute end-to-end run remain outstanding.

## Finish

Exit driver via Ctrl-D at ready. With the same active lock unit, run bash .audio/end.
Check VM shut off, hird-audio-probe reverted/deleted, four original snapshots, unit inactive and flock released.
Remove only these probes' run, run-<timestamp>, pw and emu-home directories after shutdown.
Never stage the .audio directory wholesale.
