# Resource-pressure attribution

- **Status:** Proposed
- **Section:** Resource-pressure coordination follow-up (2026-12-16)

**Proposal.** During resource pressure, attribute load to HIRD threads by process, not by turn
state. On 2026-12-16 a Claude thread started a parallel C++ dependency build in the background
and ended its turn; HIRD listed it idle, so the coordinator neither notified it nor saw it, and
concluded the load (load average ~70 on 16 cores) came from outside HIRD.

- While PSI is above a high level, or an incident is open, `hirdd` samples `/proc/*/stat` every
  five seconds and computes CPU and resident memory per process over the interval (pids checked
  by start time).
- Each provider names the environment variables its harness sets on the commands it runs, whose
  value is the native conversation id (`processEnvKeys`: Codex `CODEX_THREAD_ID`, Agy
  `ANTIGRAVITY_CONVERSATION_ID` then `ANTIGRAVITY_ROOT_CONVERSATION_ID`, Claude Code
  `CLAUDE_CODE_SESSION_ID`; verified 2026-12-16). A process carrying a mark belongs to that
  conversation's thread, or to the thread running it if it is a native subagent. The mark is
  inherited and survives `nohup`, `setsid` and reparenting, so it works for shared servers (the
  Codex daemon) and orphaned jobs. A harness run in another thread's shell carries both marks;
  the one that is not the enclosing harness's thread wins.
- Without a mark, a provider whose harness runs one process per conversation reports it
  (`processRoots`; Claude Code). Descendants of that process belong to its thread.
- Anything else is matched by working folder to the most specific thread folder, never the home
  folder or `/`; if more than three threads share it, it is reported as unclear rather than
  naming them.
- A candidate thread with ≥50% of a core or ≥1 GiB attributed is notified even when idle; the
  notice says what HIRD measured. The coordinator's prompt lists the measured threads, the total
  and the unattributed CPU.
- Job names (outermost non-shell command below the harness) are truncated to 120 characters and
  likely credentials are redacted, because the text reaches a model provider.

## Reasoning

Environment marks are declared by the process itself, so a command can forge one; attribution
only decides whom HIRD asks, so a forged mark at worst misdirects a question. The coordinator has
no shell access by design and cannot attribute processes itself; `hirdd`
already knows the harness pids it started.

## Docs

[Resource pressure](../02-architecture.md#resource-pressure-and-persistence-latency),
[threat model](../threat-model.md#resource-pressure-attribution-proposed-resource-pressure-attribution)
