# Daemon load probes

Run from the repository root with Node 22 and the daemon dependencies installed. The probes
start the fake provider in temporary state and communicate over a local socket. Each command
measures one scenario. Run them sequentially when comparing builds.

```sh
node daemon/experiments/build.mjs load mesh
N=300 SUBS=300 ACK_MS=500 SECS=12 node daemon/dist/exp/load.mjs
N=300 SUBS=300 ACK_MS=5000 SECS=12 node daemon/dist/exp/load.mjs
P=150 SUBS=0 node daemon/dist/exp/mesh.mjs
P=150 SUBS=0 PHASES=1 node daemon/dist/exp/mesh.mjs
```

Set `EXP_TMP` to an existing directory on the filesystem you want to measure. `load` uses a
synthetic host, so the acknowledgement interval emulates the hub and excludes its cache.
The two Stop values are individual round trips. Ping includes a sample count and percentiles.
`mesh` measures one send and the turn it wakes for each of 150 previously unrelated pairs,
with no transcript subscribed. Its process-wide synchronous fsync time includes the fake
provider, shown separately as `store.json` in the per-file breakdown.
`PHASES=1` repeats the send on the established pairs, then sends one report from each of the
300 workers to a single extra parent. The burst ends when the parent has stored all reports
and the workers have finished their turns. A separate process samples ping during each phase.

These scripts are on demand and have no CI thresholds.

The clean-home journal probe takes the compiled test tree and a revision label. It seeds
1,803 legacy journals by default and times readiness and clean stop with providers disabled.
An optional second pass reuses the seals. Adding `handover` connects a real local bridge two
seconds into the first stop and measures initialize on the successor. The default uses no
listener. The handover uses a private local socket and stops the successor after measuring.

```sh
node --no-turbofan daemon/experiments/journal-start.mjs "$PWD/daemon/dist/test-build" current 1803 2
node --no-turbofan daemon/experiments/journal-start.mjs "$PWD/daemon/dist/test-build" current 1803 2 handover
```

## Native-history scan and bounded UTF-8 output preview

These probes use the compiled test tree and synthetic input only. The history probe
uses the installed Claude Agent SDK to read a temporary JSONL store; it never
starts Claude Code. Legacy mode reproduces the previous loop over 200 translated
items, current mode uses one snapshot. The result digest must match; the worker
variant also includes the SDK's cross-thread structured clone costs. Linux probes
reset their own VmHWM before measuring to avoid measuring inherited RSS high-water
marks. Run sequentially in clean processes, not during compilation or other probes.

```sh
cd daemon && node node_modules/typescript/bin/tsc -p tsconfig.test.json && cd ..
for mode in legacy current current legacy legacy current; do
  node --expose-gc daemon/experiments/history-scan.mjs "$mode" 1000
done
for mode in legacy current current legacy legacy current; do
  WORKER=1 node --expose-gc daemon/experiments/history-scan.mjs "$mode" 1000
done
for mode in legacy current current legacy legacy current; do
  node --expose-gc daemon/experiments/output-head.mjs "$mode"
done
```

### Local history results (2026-12-07)

Node 22.23.5, Claude Agent SDK 0.3.329, Linux x86-64. Three independent runs
per variant, median, 1,000 turns / 3,000 projected items / 15,778,326 bytes
stored. Approximately 1 in 10 turns has a large synthetic tool result.

| Scenario | SDK calls | CPU ms | Wall ms | Peak RSS MiB |
| --- | ---: | ---: | ---: | ---: |
| Legacy, same store | 15 | 1876 | 1344 | 295.5 |
| Current, same store | 1 | 192 | 137 | 140.9 |
| Legacy, separate store worker | 15 | 2690 | 1856 | 434.8 |
| Current, separate store worker | 1 | 443 | 350 | 216.6 |

All runs produced the same SHA-256 over every translated item. These figures
measure the native-history scan, not the entire daemon, journal overlay, disk
spool publication, MCP process footprint, or production hub. The synthetic store
fits comfortably in the OS cache; do not interpret file bytes as physical I/O.
The full native Claude snapshot remains proportional to history size. No
native executable is added by this change and no release format changes.

The tool-output-head probe used 134,217,727 input bytes and a 16,384-byte
preview. Over three isolated runs per mode, the median additional peak RSS
was 128.6 MiB with the whole-output encoding and 0.4 MiB with bounded
encoding. Median operation wall time decreased from 29.37 ms to 0.071 ms.
All preview strings matched exactly; the correctness test separately covers
UTF-8 boundaries and unpaired surrogates. This is the preview operation only,
not full receipt, hashing, spool writes or decoding of that output.

## Scale probes: long journals, many threads, many projects

Each probe takes a compiled test tree (`node node_modules/typescript/bin/tsc -p
tsconfig.test.json` in `daemon/`, giving `daemon/dist/test-build`), uses a temporary directory
(`EXP_TMP`, default the system one) and prints one JSON line. They are on demand only: no CI,
no thresholds. To compare two revisions, compile each into its own tree and alternate runs.

```sh
cd daemon
node experiments/scale-compact.mjs dist/test-build 2000 20              # fold 2,000 streamed messages
node experiments/scale-replay.mjs dist/test-build 2000 20 subscribe     # catch up 44k events from seq 0
node experiments/scale-replay.mjs dist/test-build 2000 20 read          # thread/read of the same thread
node experiments/scale-index.mjs dist/test-build 5000                   # full paged thread/sync
node experiments/scale-startup.mjs dist/test-build 5000 40              # start + full sync, 5,000 threads in 40 projects
node experiments/scale-canonical.mjs dist/test-build 20000              # canonical JSON of a message mix
```

`scale-replay` creates its thread through the fake provider, then appends the long turn to the
journal on disk while the daemon is stopped, so nothing is compacted before the client
subscribes (the hub was away during a long turn). `scale-canonical` prints a digest of its
encoded messages: equal digests mean byte-identical output.

### Scale results (2026-12-15)

Node 22.23.5, Linux x86-64, 4 reserved cores. Before is `ae60eccf`, after is the change that
added these notes. Five alternating runs per side, median wall ms.

| Probe | Before | After | Change |
| --- | ---: | ---: | ---: |
| `scale-compact` 2,000 × 20 (44k entries) | 399.5 | 54.1 | −86.5 % |
| `scale-replay` subscribe from seq 0 | 1,162.7 | 156.5 | −86.5 % |
| `scale-replay` read | 75.1 | 71.6 | −4.7 % |
| `scale-index` 5,000 threads | 84.2 | 40.5 | −51.9 % |
| `scale-index` 20,000 threads | 964.7 | 158.0 | −83.6 % |
| `scale-startup` 5,000 threads / 40 projects: start | 3,981.3 | 1,798.5 | −54.8 % |
| `scale-startup` full sync | 196.1 | 131.2 | −33.1 % |
| `scale-canonical` 20,000 rounds | 6,131.0 | 4,852.7 | −20.8 % |

The canonical digests and the replayed event counts were equal on both sides. The streaming
`load` probe (300 threads, ~8,500 events/s) did not change: daemon CPU 75.7 % before and 75.9 %
after, median of three alternating runs.

## Journals in memory: many threads with realistic histories

`scale-journals` seeds a home with compacted journals (2 % near the 8 MiB ceiling, the rest
exponential around 400 KiB; about 550 KiB per thread), starts and stops it once so every
journal carries a clean seal, then measures one start: RSS and heap after garbage collection
while idle, the first read and subscribe of three threads nothing has opened yet, memory after
them and after they are idle again, and the clean stop. Run `measure` with `--expose-gc`; a
build that keeps every journal in memory needs `--max-old-space-size` for 5,000 threads.

```sh
cd daemon
node experiments/scale-journals.mjs seed dist/test-build /tmp/journals-1000 1000 7
node --expose-gc --max-old-space-size=12000 experiments/scale-journals.mjs measure dist/test-build /tmp/journals-1000
```

### Journals in memory: results (2026-12-15)

Node 22.23.5, Linux x86-64, homes on tmpfs (file reads come from memory; on disk the first
read of a cold thread also pays I/O). Before is `3483ab57`, after is `lazy-journals`. Three
alternating runs per side, medians. RSS includes about 95 MiB of the probe process itself
(its baseline before the daemon starts).

| Measure | 1,000 threads, 540 MiB | | 5,000 threads, 2,772 MiB | |
| --- | ---: | ---: | ---: | ---: |
| | before | after | before | after |
| Start, ms | 2,061 | 355 | 11,273 | 1,412 |
| Idle RSS, MiB | 733 | 161 | 3,286 | 219 |
| Idle heap after GC, MiB | 608 | 32 | 3,033 | 79 |
| Journals with records in memory, idle | 1,000 | 0 | 5,000 | 0 |
| First `thread/read`, largest thread (7.9 MiB journal), ms | 138 | 184 | 184 | 173 |
| First `thread/read`, median thread (~300 KiB), ms | 7.2 | 6.7 | 9.6 | 7.5 |
| First `thread/read`, small thread (~60 KiB), ms | 1.1 | 1.3 | 1.1 | 1.5 |
| Heap after those reads, once idle, MiB | 631 | 48 | 3,056 | 94 |
| Clean stop, ms | 44 | 35 | 198 | 149 |
