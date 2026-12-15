#!/usr/bin/env python3
"""Opt-in developer APK only. See docs/14-android.md for build and methodology."""
import argparse
import bisect
import math
import os
import re
import statistics
import subprocess
import threading
import time

PKG = "dev.hird.android.media"


def adb(*args):
    return subprocess.check_output(["adb", "-s", os.environ["ANDROID_SERIAL"], *args],
                                   text=True, timeout=15).strip()


def quantiles(values):
    if not values:
        return "-"
    values = sorted(values)
    return "/".join(f"{values[math.ceil(p * len(values)) - 1] / 1e6:.2f}" for p in (.5, .95, .99))


def framestats(rows):
    fields = None
    for line in adb("shell", "dumpsys", "gfxinfo", PKG, "framestats").splitlines():
        if line.startswith("Flags,"):
            fields = line.split(",")
        elif fields and re.match(r"^\d+,", line):
            row = dict(zip(fields, map(int, line.rstrip(",").split(","))))
            if row["DrawStart"] > 0:
                rows[row["DrawStart"]] = row


def compositor(times):
    # Some devices return zero for DisplayPresentTime. Match by the exact
    # shared GPU fence timestamp, never by nearest frame or inferred vsync.
    layers = adb("shell", "dumpsys", "SurfaceFlinger", "--list")
    name = re.search(r"(?m)(?:^|\{)(" + re.escape(PKG + "/dev.hird.android.ui.MediaScene") + r"#\d+)", layers)
    if name:
        for line in adb("shell", "dumpsys", "SurfaceFlinger", "--latency", name[1]).splitlines():
            parts = line.split()
            if len(parts) == 3:
                _, shown, ready = map(int, parts)
                if 0 < ready <= shown < 2**63 - 1:
                    times[ready] = shown


def memory():
    report = adb("shell", "dumpsys", "meminfo", "--local", PKG)
    return int(re.search(r"TOTAL PSS:\s+(\d+)", report)[1]) / 1024


def run(height, fps, streams, busy, seconds):
    if height not in (720, 1080) or fps not in (30, 60) or streams not in range(5) or busy not in (0, 1):
        raise ValueError("Expected 720 or 1080, 30 or 60, 0–4 streams and busy 0 or 1")
    if not 3 <= seconds <= 3600:
        raise ValueError("Use a duration of 3–3600 seconds")
    width = height * 16 // 9
    adb("shell", "am", "start", "-S", "-W", "-n", PKG + "/dev.hird.android.ui.MediaScene",
        "--ez", "diagnosticTelemetry", "true", "--ei", "seconds", str(seconds),
        "--ei", "width", str(width), "--ei", "height", str(height),
        "--ei", "fps", str(fps), "--ei", "streams", str(streams), "--ez", "busy", str(busy).lower())
    pid = adb("shell", "pidof", PKG)
    samples, stats, times = [], {}, {}
    with subprocess.Popen(["adb", "-s", os.environ["ANDROID_SERIAL"], "logcat", "-v", "raw",
                           "--pid", pid, "HirdMedia:I", "*:S"], stdout=subprocess.PIPE, text=True) as logs:
        # Long runs stream the log so the device's bounded log buffer can wrap.
        lines = []
        done = threading.Event()

        def collect():
            for line in logs.stdout:
                if line.startswith("verified "):
                    done.set()
                if line.startswith(("start ", "draw ", "end ", "verified ")):
                    lines.append(line.split())

        reader = threading.Thread(target=collect)
        reader.start()
        limit = time.monotonic() + seconds * 1.1 + 12
        sample_at = time.monotonic() + 3
        try:
            while time.monotonic() < limit and not done.wait(1.25):
                framestats(stats)
                compositor(times)
                if time.monotonic() >= sample_at:
                    samples.append(memory())
                    if seconds >= 60:
                        print(f"sample {len(samples)} PSS={samples[-1]:.1f}MiB", flush=True)
                    sample_at += 60 if seconds >= 60 else 2
            framestats(stats)
            compositor(times)
        finally:
            logs.terminate()
            reader.join()
            adb("shell", "am", "force-stop", PKG)
    tagged = {line[0]: list(map(int, line[1:])) for line in lines if line[0] != "draw"}
    if tagged.get("verified") != [streams, streams]:
        raise RuntimeError(f"Pattern verification failed: {tagged}")
    start, cpu0, ack0, gc0, blocked0 = tagged["start"]
    end, cpu1, ack1, gc1, blocked1 = tagged["end"]
    seconds = (end - start) / 1e9
    keys = sorted(stats)
    ui, commit, present, videos = [], [], [], set()
    first, last = {}, {}
    windows = [[], []]
    main = []
    draws = matched = 0
    for line in lines:
        if line[0] != "draw":
            continue
        draw, duration, submitted, *frames = map(int, line[1:])
        draws += 1
        ui.append(duration)
        i = bisect.bisect_right(keys, draw) - 1
        row = stats.get(keys[i]) if i >= 0 else None
        shown = 0
        if row and draw <= row["SyncQueued"]:
            main.append(row["SyncQueued"] - row["DrawStart"])
            shown = times.get(row["GpuCompleted"], row.get("DisplayPresentTime", 0))
        if draw < shown < end + 2_000_000_000:
            matched += 1
        else:
            shown = 0
        for slot, (seq, ready) in enumerate(zip(frames[::2], frames[1::2])):
            if seq and seq > last.get(slot, 0):
                first.setdefault(slot, seq)
                last[slot] = seq
                commit.append(submitted - ready)
            if shown and seq and (slot, seq) not in videos:
                present.append(shown - ready)
                videos.add((slot, seq))
                if draw < start + 300e9:
                    windows[0].append(shown - ready)
                if draw >= end - 300e9:
                    windows[1].append(shown - ready)
    sent = sum(last[i] - first[i] + 1 for i in last)
    print(f"{height}p{fps} x{streams} busy={int(busy)} n={sent} commit={len(commit)} "
          f"skipped={sent-len(commit)} displayed={len(present)} unknown={len(commit)-len(present)} "
          f"match={matched}/{draws} "
          f"latency={quantiles(present)} frameCommitCallback={quantiles(commit)} "
          f"overlay={quantiles(ui)} main={quantiles(main)} GC={gc1-gc0}/{blocked1-blocked0} "
          f"CPU={(cpu1 - cpu0) / 10 / seconds:.1f}% "
          f"PSS={statistics.median(samples):.1f}/{max(samples):.1f}MiB desktop={(ack1 - ack0) / seconds:.1f}fps",
          flush=True)
    if seconds > 600:
        for name, values in zip(["First", "Last"], windows):
            print(f"{name} five minutes: {len(values)/300:.2f}fps {quantiles(values)}")
    if seconds > 60:
        print("PSS by minute", [round(x, 1) for x in samples], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--seconds", type=int, default=10)
    parser.add_argument("--case", type=int, nargs=4, metavar=("HEIGHT", "FPS", "STREAMS", "BUSY"))
    args = parser.parse_args()
    if args.case:
        run(*args.case, args.seconds)
    else:
        for active in [0, 1]:
            run(720, 30, 0, active, args.seconds)
            for size, rate in [(720, 30), (720, 60), (1080, 30)]:
                for layers in (1, 4):
                    run(size, rate, layers, active, args.seconds)
