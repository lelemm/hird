# Resource-pressure coordination

- **Status:** Confirmed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Confirmed owner requirements (2026-12-09); initial implementation on Linux and WSL with PSI.** Detect sustained machine-wide contention independently of the UI using the target telemetry process. At a five-second PSI sampling cadence, trigger after 24 consecutive high CPU samples, 12 I/O samples, or 6 memory samples (about 120/60/30 seconds); recover after 12 quiet samples (about 60 seconds), confirmed by owner. One special full-access resource coordinator per affected target/incident; notify active local threads with its address immediately, not at the end of their turns. The coordinator learns each thread's task and asks resource-intensive peers to negotiate time slots directly; external workloads count first and HIRD uses remaining capacity. Stopping HIRD-owned threads is a last resort. Show coordinators in a dedicated group above Pinned until Done and read, then Settled. Never treat a resource notice as a human approval or take over an externally controlled provider conversation.

## Reasoning

Prevent parallel agents from making the target and HIRD unusable.

## Docs

[Resource pressure](../02-architecture.md#resource-pressure-and-persistence-latency)
