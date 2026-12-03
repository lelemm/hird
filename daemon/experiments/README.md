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
