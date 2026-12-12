# Full-text search spike (P631)

Measured **2026-12-12** on the owner's Arch Linux machine (AMD Ryzen 7 3700X, 8 cores and 16
threads, NVMe, 31 GiB), which is also a live HIRD target. Nine other agents were building and
testing on it at the same time (load average 20–36). That makes every timing here pessimistic
and noisy. The probes are in
[`daemon/experiments/full-text-search/`](../../daemon/experiments/full-text-search/README.md).

**Privacy.** The journals and harness stores were read on this machine only, to measure.
This document holds sizes, counts and timings only. The engine and query numbers come from
synthetic text that has the measured shape. One index of the real text was built for
calibration, under `/var/tmp`, and deleted with its corpus straight after. The live `~/.hird` and
the live Codex daemon were never written to or called. Codex reads went to a separate
`codex app-server` on a copy of `CODEX_HOME`, and the copy has been deleted.

## Verdict

**P631 can be built, and at 5,000 threads it is fast. That holds if four things change in the
proposal:**

1. **Engine: SQLite FTS5 through `node:sqlite`.** It needs no new dependency and no native
   module, and it is the best of the three engines measured. But it is **not in every runtime
   HIRD accepts.** FTS5 is in Node.js **22.16.0 and later**, which includes the pinned
   22.22.3. `hirdd` also runs on any system Node.js ≥ 22.0, and 22.0–22.15 have no FTS5 (and
   no `node:sqlite` at all before 22.13). So search must be a capability the target announces
   only when FTS5 actually opens (P664).
2. **Results come newest first, one row per thread, not ranked by relevance.** Two orders
   were measured and both missed the budget: relevance order (bm25) and grouping all matches
   by thread. Cold p95 reached 0.35 s and 2 s. Walking the matches newest-first and stopping
   at 20 distinct threads met it: cold p95 ≤ 11 ms, and 88 ms for a prefix query. For that to
   work, the row id must be time-ordered (P665).
3. **Index each item as it completes, from the journal; read the harness only once.** Reading
   history from the harness is the only expensive part. On this machine it costs 11.6 s, 6.6 s of
   it Codex daemon CPU, plus 2.8 s in `hirdd` for Claude Code. Once items are indexed as they are journaled,
   that read is a one-time backfill of history from before the feature existed, plus threads
   adopted from outside. It is not a recurring cost (P666).
4. **All index work runs in a worker thread at nice 19, never on `hirdd`'s main thread.**
   Filling the index on the main thread pushed event-loop delay to 36 ms at p99 and 191 ms at
   the maximum. In a worker the delay did not change. On Linux, nice applies per thread, and
   the niced worker took no measurable CPU from busy normal-priority processes (P666).

The proposal's numbers stand, with one correction. The journal does not hold most of what was
said: 295 of 544 journals are incomplete. Most of the text is in the harness stores
(§1).

## Budgets and results

| # | What | Budget (proposed) | Why this budget | Measured | |
| --- | --- | --- | --- | --- | --- |
| 1 | Index size at 5,000 threads | ≤ 3× the indexed text, ≤ 250 MB | It sits beside a journal and harness stores that are about 100× larger | **166 MB** (1.9× text); real text 2.2× | ✅ |
| 2 | Time to fill the index from text, 5,000 threads | ≤ 30 s CPU | Small next to the harness reads that feed it | **6.0 s** + 0.5 s optimize, 6.1 s CPU, peak RSS 81 MB | ✅ |
| 3 | First backfill on this machine, everything | ≤ 60 s CPU, at idle priority | It runs once, in the background | ≈ **16 s** wall: journal 1.6 s, Codex 11.6 s (6.6 s of it Codex CPU), Claude 2.8 s, index 0.3 s | ✅ |
| 3′ | First backfill at 5,000 threads (extrapolated ×13 by text) | ≤ 10 min CPU | — | ≈ **3.5 min** | ✅ extrapolated |
| 4 | Query on the target, p95, 5,000 threads | warm ≤ 50 ms, cold ≤ 150 ms | Leaves most of a 1 s interactive deadline for the link | warm **≤ 20 ms** (prefix 41 ms), cold **≤ 11 ms** (prefix 88 ms) | ✅ |
| 5 | `hirdd` main loop while the index fills | p99 delay +≤ 2 ms, max ≤ 20 ms | Invariant 7 and the footprint budgets | worker: p99 **1.2 ms** (baseline 1.2), max 5.7 ms | ✅ |
| 5′ | CPU taken from running turns | none measurable | Turns come first | niced worker: **0.0 cores** (11.73 vs 11.68 baseline); un-niced: 0.55 cores | ✅ niced |
| 5″ | Extra memory in `hirdd` | ≤ 64 MB RSS | [02](../02-architecture.md) footprint | **+35 MB** (worker and SQLite) | ✅ |
| 6 | Reading old history | ≤ 1 s per thread at p95, interruptible per page | Backfill must yield between threads | Codex p95 **191 ms** (max 1.1 s); Claude p95 **82 ms** (max 275 ms) | ✅ |
| 7 | One completed item | p95 ≤ 1 ms, off the main thread | Items complete at most a few per second | p50 **0.08 ms**, p95 **0.33 ms**, p99 15 ms (segment merge) | ✅ |

## 1. What to index — the measured split

**Journal** (`~/.hird/threads/*/journal/events.jsonl`, read-only): 542 threads, **269.5 MB**,
186,961 events. Reading and parsing all of it took 1.57 s.

| Share of journal bytes | Events |
| ---: | --- |
| **81.1%** | Tool calls (`itemStarted`/`itemUpdated`/`itemCompleted`: 53.2 + 18.0 + 9.9) |
| 5.4% | Reasoning items |
| 4.0% | `meshSent` (3 events per message) |
| 2.1% | `agentMessage` (started/updated/completed) |
| 1.9% | Usage updates |
| 1.9% | `meshReceived` |
| 1.5% | Output deltas |
| 2.1% | Everything else |

Taking the final version of each item, the journal holds **4.23 MB of indexable text (1.57%
of its bytes)**:

| Kind | Items | Text |
| --- | ---: | ---: |
| Agent-to-agent messages (`meshSent` + `meshReceived`) | 3,768 | 2.65 MB |
| Agent messages | 3,681 | 1.49 MB |
| User messages | 277 | 0.07 MB |
| Titles | 516 | 0.03 MB |
| *Not indexed:* tool output | 25,865 | 77.6 MB |
| *Not indexed:* reasoning summaries | 503 | 0.10 MB |
| *Opt-in:* tool commands and file paths | 27,192 | 16.2 MB (5.8 MB capped at 256 B each) |

Indexable text per thread: p50 2.0 KB, p95 33 KB, max 200 KB.

**Correction to the proposal.** "Agent message text about 1%" holds. But the journal is not
where most of what was said lives. **295 of 544 journals are incomplete and 115 are trimmed**,
so only 277 user messages are left in them. The harness stores hold the rest:

| Store | Sessions | Bytes | Said text | Share |
| --- | ---: | ---: | ---: | ---: |
| Codex (`~/.codex/sessions`, user and agent items) | 219 | 1,282 MB | 2.06 MB (user 0.83, agent 1.22) | 0.16% |
| Claude Code (`~/.claude/projects`, top-level sessions, text blocks) | 151 | 488 MB | 4.63 MB (user 3.08, agent 1.55) | 0.95% |

The real shape, across the 366 harness sessions that have text: **6.7 MB in 10,038 items**.
Per thread: p50 6.4 KB, p95 76 KB, max 631 KB. Per item: p50 199 B, p95 2.7 KB, max 22 KB.
The synthetic corpora below are sampled from this shape.

Things the backfill has to get right, from what the stores contain:

- A mesh send appears twice in the sender's journal: as `meshSent`, and as a `toolCall` with
  `agentCall`. Index the `meshSent` only.
- In both harnesses, a mesh message delivered to an agent looks like a user turn. The backfill
  has to label it as agent-to-agent from HIRD's own records, never as from the user
  (invariant 13). *Not verified:* which marker the delivered text carries.
- Claude's user text includes text that harness and hook injections add. Codex's
  `developer`-role messages (11.4 MB of instructions) are not user text and must be skipped.

## 2. The engine

**What the runtime has, read from the code and the installed binaries, not recalled:**

- `hirdd` declares `engines.node >= 22`. `crates/hird-transport/src/bootstrap.rs` accepts any
  system Node ≥ 22 (`MIN_NODE_MAJOR = 22`). If none is found, it installs the pinned
  `PINNED_NODE = "22.22.3"` (`runtime.rs`). This machine runs `hirdd` on the system
  `/usr/bin/node` 22.23.5.
- The daemon's dependencies are `@anthropic-ai/claude-agent-sdk`, `@lydell/node-pty`,
  `@modelcontextprotocol/sdk`, `fflate`, `ws` and `zod`. None of them is a search engine.
  `hirdd` does not use `node:sqlite` yet.
- `node:sqlite`, checked on official linux-x64 builds:

| Node.js | `node:sqlite` | FTS5 | SQLite |
| --- | --- | --- | --- |
| 22.12.0 | only with `--experimental-sqlite` | no | — |
| 22.13.0 – 22.15.0 | yes (prints an `ExperimentalWarning`) | **no** | — |
| 22.16.0 | yes | **yes** | 3.49.1 |
| **22.22.3 (pinned; checksum matches `runtime.rs`)** | yes | **yes** (`unicode61`, `trigram`) | 3.51.3 |
| 22.23.5 (Arch system package, links the system libsqlite3) | yes | yes | 3.54.1 |

A distribution's Node.js may link its own SQLite. Whether FTS5 is there then depends on how
the distribution built SQLite, so the only honest test is to open an FTS5 table at startup.

**Three prototypes**, on the same 5,000-thread synthetic corpus (86.9 MB of text, 132,942
items):

| | SQLite FTS5 (`node:sqlite`) | MiniSearch 7 (pure JS, in memory) | Linear scan (folded text file) |
| --- | --- | --- | --- |
| New dependency | none | one npm package | none |
| Runs on | Node ≥ 22.16 with FTS5 | any Node 22 | any Node 22 |
| Fill | 6.0 s, 6.1 s CPU, 81 MB RSS | 18 s, 37 s CPU, **4.0 GB peak RSS** | 2.1 s |
| On disk | 166 MB (text included) | 86 MB JSON (no text for snippets) | 87 MB |
| Resident while serving | SQLite page cache (2 MB default) | **494 MB heap**; 2.6 s to load | none, but it reads 87 MB per query |
| Query p95, warm | ≤ 20 ms (prefix 41 ms) | 70–93 ms | full scan 68 ms |
| Query, cold | p95 ≤ 11 ms (prefix 88 ms) | load 2.6 s first | 95–107 ms (reads it all) |
| Order, phrases, prefix, accents | all | ranking, prefix, fuzzy; no phrases | substring only, no order |
| Incremental | one row, 0.08 ms | in memory, then reserialise everything | append |

**Recommendation: SQLite FTS5**, with
`tokenize='unicode61 remove_diacritics 2'`, so that *ação* matches *acao* (the owner writes
Portuguese). Rejected options:

- **MiniSearch.** It holds the whole index in memory, half a gigabyte at 5,000 threads and
  4 GB while filling. That breaks the footprint budgets.
- **Linear scan.** It is the only engine that works on every accepted runtime. But each query
  costs as much as the whole corpus: 100 ms at 5,000 threads, and about 1 s at 50,000. It has
  no order and no phrases. It could serve a runtime without FTS5 later. It is not worth
  building first.
- **The trigram tokenizer.** It allows substring search inside identifiers, but it doubles
  the size (334 MB), takes 2.7× as long to fill (16 s), and makes phrase queries slower (cold
  p95 105 ms). Not in v1.
- **`prefix='3 4'`.** It cuts cold p95 for prefix queries from 91 ms to 46 ms, for +42 MB
  and +55% fill time. Not needed in v1.
- **`detail=column`** saves 9 MB, but loses phrase queries and snippet positions.

**Calibration.** The synthetic text is slightly pessimistic. On the 366 real threads
(6.7 MB), the FTS5 index was 14.9 MB and took 0.31 s to fill. The synthetic text of the same
shape gave 15.3 MB and 0.51 s. The real text has 23.5k distinct terms against the synthetic
34.5k.

**Risks.** `node:sqlite` is still flagged experimental in Node 22. It prints an
`ExperimentalWarning` on first use, which `hirdd` must filter out of its own logs. Its API
could still change in a minor release. The pinned runtime freezes it, but a system Node does
not. Keep every SQLite call in one module so that a change touches one file.

## 3. Index size and time to fill

| Corpus | Text | Fill | CPU | Optimize | File | Of which FTS | Of which item text |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| This machine's shape (366 threads) | 6.6 MB | 0.51 s | 0.47 s | 0.04 s | 15.3 MB | 2.9 MB | 9.5 MB |
| Real text (366 threads, deleted) | 6.7 MB | 0.31 s | 0.36 s | 0.06 s | 14.9 MB | 3.1 MB | 8.6 MB |
| 5,000 threads, synthetic | 86.9 MB | 6.0 s | 6.1 s | 0.52 s | 166 MB | 34.9 MB | 124 MB |

The index stores the text itself (external-content FTS5 over an `item` table), so that
snippets need no harness read. Snippets are three quarters of the file. If size ever matters,
the cheaper option is a contentless index plus compressed text (`fflate` is already a
dependency), not a smaller index.

## 4. Query time at 5,000 threads

Each query kind was measured with 200 warm queries and 30 cold ones. Cold means: the file
evicted from the page cache with `posix_fadvise(DONTNEED)` and a new connection opened per
query. Query kinds, drawn from the synthetic vocabulary by frequency: *rare*, *mid*, *common*
single words; two words (AND); a two-word phrase; a four-letter prefix.

**Recommended contract** (`stream-js`): walk the matches in time order, newest first, and
keep the first match of each thread. Stop at 20 threads, or after examining 5,000 matches.
Cut the snippets from the stored text in JS.

| ms | rare | mid | common | 2 words | phrase | prefix |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| warm p50 | 2.2 | 0.7 | 0.5 | 1.1 | 1.6 | 1.3 |
| warm p95 | 19.9 | 1.7 | 0.7 | 3.0 | 3.6 | 40.7 |
| cold p50 | 4.8 | 4.3 | 4.0 | 5.7 | 5.3 | 8.0 |
| cold p95 | 8.4 | 6.9 | 6.1 | 9.7 | 10.6 | 88.3 |

**The alternatives that missed** (p95 ms, warm / cold):

| Order | rare | common | prefix | |
| --- | --- | --- | --- | --- |
| bm25 relevance, 20 items | 57 / 87 | 81 / 100 | 167 / 353 | scores every match |
| Newest 20 items, FTS `snippet()` | 1.4 / 8.2 | 1.1 / 3.8 | 33 / 91 | fast, but one thread fills the page |
| `GROUP BY thread` over all matches | 47 / 749 | 53 / 557 | 797 / 1,957 | touches every match |
| Stream, FTS `snippet()` per row | 7.8 / 8.5 | 1.9 / 9.5 | 834 / 1,295 | FTS expands the prefix again for each row |

## 5. CPU and memory on the target while turns run

`prio.mjs` simulates `hirdd`'s main thread: every 5 ms it parses and serialises a 4 KiB
event, like a streaming turn. Meanwhile the 5,000-thread index fills. "Load" means 16 busy
processes at normal priority. They got about 11.7 cores, because the machine was already
running other work.

| Index fill | Load | Main loop delay p50 / p99 / max | Fill time | Load cores |
| --- | --- | --- | --- | --- |
| none | — | 1.1 / 1.2 / 21 ms | — | — |
| on the main thread | — | 1.9 / **35.7** / **191** ms | 6.9 s | — |
| worker | — | 1.1 / 1.2 / 5.7 ms | 6.3 s | — |
| worker, nice 19 | — | 1.1 / 3.6 / 28 ms | 46 s (yields to the other agents' builds) | — |
| none | 16 | 1.1 / 3.3 / 6.7 ms | — | 11.68 |
| worker, 366 threads | 16 | 1.1 / 3.9 / 7.0 ms | 1.3 s | 11.13 (**−0.55**) |
| worker nice 19, 366 threads | 16 | 1.1 / 2.9 / 76 ms¹ | 20 s | 11.73 (**±0**) |

¹ One sample, from one run. The main thread was not niced, and the baseline under the same
load had a maximum of 6.7 ms. Treat it as noise until a repeat run confirms or refutes it.
The 5,000-thread niced run under full load starved, as idle priority should, and was
stopped.

**How to keep it at idle priority.** Run the index in a `worker_thread` that calls
`os.setPriority(19)` once. On Linux `setpriority(PRIO_PROCESS, 0)` sets the nice value of
the calling thread only. Its `/proc/thread-self/stat` showed nice 19, while the main thread
stayed at 0. *Not verified:* macOS. There, priority is per process, so the worker may have to
be a child process with `os.setPriority(child.pid, 19)` instead. Also unverified: I/O
priority. Linux's `ioprio_set` is per thread, but Node does not expose it, and the I/O here is
small.

**Memory.** The worker and SQLite added 35 MB RSS (95 MB against 59 MB). Reading Claude's
history in the same worker adds the largest session's parse: the probe process reached
290–312 MB RSS after reading all sessions, and the largest session is 40.6 MB. Reading
Codex's full history raises the Codex daemon from 99 MB to 214 MB RSS while pages are being
served.

## 6. Reading older history from each harness

This was measured on this machine's real stores, read-only, with the code paths `hirdd`
uses.

**Codex** sends `thread/turns/list` (`sortDirection: desc`, every page) to a separate
`codex app-server` 0.177.3, the same version as the live daemon. It ran on a copy of
`CODEX_HOME` that had not loaded any thread. Since this Codex version, history is
`paginated`: `state_5.sqlite` lists 378 threads and `thread_history_1.sqlite` (387 MB) holds
110,147 items. Reads did not need the thread to be resumed.

| `itemsView` | Wall (218 threads) | Codex CPU | Per thread p50 / p95 / max | Reply JSON | Codex RSS | User / agent items returned |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| `full`, cold | 11.6 s | 6.6 s | 13 / 191 / 1,103 ms | 278 MB | 209 MB | 738 / 3,567 |
| `full`, warm | 7.6 s | 5.4 s | 10 / 147 / 531 ms | 278 MB | 214 MB | 738 / 3,567 |
| `summary` | 0.7 s | 0.6 s | 2 / 5 / 155 ms | 2 MB | 104 MB | 618 / 1,057 |

`summary` is 15× cheaper, but it returns only the first user message and the final answer of
each turn: 30% of the agent messages and 84% of the user messages. `full` ships every tool
output, so 278 MB comes back to yield 2 MB of text. This CPU is spent in the shared Codex
daemon, which `hirdd` may not nice, restart or otherwise manage (invariant 11). The only lever
is pacing.

**Claude Code** uses `getSessionMessages` (Agent SDK 0.3.329, as `hirdd` pins it) on each of
151 sessions: 488 MB in total, 49k messages. It took 2.8 s cold and 2.4 s warm, 154–201 MB/s.
Per session: p50 9 ms, p95 82 ms, max 275 ms (the 40.6 MB session). The SDK parses inside the
calling process, so a large session blocks for up to 0.3 s. It must run in the worker.

The disk is NVMe, so cold and warm differ little. On a spinning disk or a slow VM disk, the
1.3 GB Codex read dominates. Pacing makes that acceptable.

## 7. Incremental update

On a copy of the 5,000-thread index (WAL, `synchronous=NORMAL`), 2,000 items with lengths
from the real distribution:

| | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: |
| One item, own transaction | 0.08 ms | 0.33 ms | 15 ms | 37 ms |
| Replace one item (FTS `delete` + insert) | 0.09 ms | 0.61 ms | — | — |
| Batches of 50, per item | 0.03 ms | 0.09 ms | — | — |

The p99 is FTS5's automatic segment merge and the WAL checkpoint. That is one more reason
the writes belong in the worker. Batch whatever completes within about 1 s.

## Index schema (proposal)

One file per target, `~/.hird/search/said.sqlite`, mode 0600. It is derived data: when its
layout does not match what this `hirdd` writes (a layout name stored in `meta`), it is deleted
and rebuilt. Nothing on the wire depends on it.

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);       -- layout, filled-at
CREATE TABLE thread (
  id       INTEGER PRIMARY KEY,
  key      TEXT NOT NULL UNIQUE,        -- HIRD thread id
  backfill INTEGER NOT NULL DEFAULT 0,  -- 0 none, 1 journal, 2 harness summary, 3 harness full
  cursor   TEXT                         -- where a paced harness backfill stopped
);
CREATE TABLE item (
  id     INTEGER PRIMARY KEY,           -- time-ordered: at_ms * 1024 + n (see below)
  thread INTEGER NOT NULL REFERENCES thread(id),
  key    TEXT NOT NULL,                 -- item id, so a replay replaces rather than duplicates
  kind   INTEGER NOT NULL,              -- title, user, agent, agent-to-agent, plan
  at     INTEGER NOT NULL,              -- ms since epoch
  text   TEXT NOT NULL,
  UNIQUE (thread, key)
);
CREATE INDEX item_thread ON item(thread);
CREATE VIRTUAL TABLE said USING fts5(
  text, content = 'item', content_rowid = 'id',
  tokenize = 'unicode61 remove_diacritics 2'
);
-- Opt-in only, separate so the default search never pays for it:
-- CREATE TABLE cmd (...same shape, text capped at 256 bytes...); CREATE VIRTUAL TABLE cmd_fts ...
```

**Why the row id is time-ordered.** FTS5 returns matches cheaply in row-id order, and only in
row-id order. The backfill inserts old history after new items, so an insertion-order row id
would put the oldest backfilled text first. `at_ms * 1024 + n` fits in 64 bits until the year
280,000. It makes "newest first" the cheap path, and an item's position never changes.

Not indexed: tool output; reasoning; and the answers to questions marked secret. A request
item is never indexed. Titles are indexed as a `title` item, replaced when the title changes.

## Query and paging contract (proposal)

```text
search/text { query, cursor?, maxBytes? }              → target, with the hub's deadline
  → { hits: [{ thread, item, kind, at, snippet, ranges }], cursor?, complete }
```

- **`query`** is at most 256 bytes of user text. It is never handed to FTS5 as syntax. The
  target splits it into words, quotes each one, and joins them with AND. The last word, if it
  has 3 or more characters, becomes a prefix, so type-ahead works. A malformed query cannot
  exist, and a user cannot write an expensive FTS5 expression.
- **One hit per thread per page:** the newest matching item. A page ends at whichever comes
  first: 20 threads, `maxBytes` of snippet text (default 16 KiB, at most 32 KiB), 5,000
  matches examined, or the deadline. `complete: false` with a `cursor` means more may exist.
- **`cursor`** is opaque: the row id of the last examined match. The next page continues
  below it. A thread can appear again on a later page with an older match, and the hub keeps
  only its first (newest) appearance.
- **Snippet:** about 200 bytes around the first match, cut from the stored text on a UTF-8
  boundary, with the byte ranges of the matched words to highlight.
- **The mesh tool** works the same way, with a smaller page: 10 threads, 4 KiB. Hits are
  filtered to the threads that `read_thread` would let the agent read (D183) before the page
  is counted.

## Build plan, in reviewable slices

Each slice comes with its probe from `daemon/experiments/full-text-search/`, rerun on demand.
None of them gates CI.

1. **Capability and empty index.** `hirdd` opens `node:sqlite` in a worker, creates an FTS5
   table, and announces a search capability only if both succeed. It filters the
   `ExperimentalWarning`. A target without FTS5 is listed as *not searched* and says why. A
   test covers a runtime with FTS5 and one without (the probe takes an injected `require`).
2. **Live indexing.** When the journal persists `itemCompleted` for a user, agent,
   agent-to-agent or plan item, or a title change, the text goes to the worker queue, which
   writes a batch each second. Secret answers are excluded. Deleting a thread deletes its
   rows. A layout mismatch triggers a rebuild. Correctness tests only.
3. **Journal backfill.** Every thread whose journal is complete gets `backfill = 1` from the
   journal alone (1.6 s on this machine).
4. **Harness backfill, paced.** This runs only while the target has no running turn. Codex
   first gets a `summary` pass over every thread (0.7 s here), so most threads become
   searchable at once. A `full` pass follows, one page at a time, with a pause between pages.
   Claude uses `getSessionMessages` in the worker. Progress is kept in `thread.backfill` and
   `cursor`. Agent-to-agent text is labelled from HIRD's records. Threads adopted from outside
   HIRD join the same queue.
5. **Protocol.** `search/text` in `hird-protocol`, with generated TS bindings. The method is
   new, so it is additive and needs no dialect step. The hub fans out to connected targets
   with a deadline, merges results newest first, and names the targets it did not search.
6. **UI.** The **In conversations** section in egui and on Android, with paging.
7. **Mesh tool** `search_threads`, bounded, plus its threat-model entry.
8. **Opt-in commands and paths.** A separate capped table, filled only after the user turns
   it on. Measured at 5.8 MB capped (16.2 MB uncapped) against 4.2 MB of said text in the
   journal, so leaving it off by default more than halves the index.

## Not verified

- **macOS.** Neither per-thread nice nor FTS5 in a Homebrew `node` was checked. Windows does
  not apply, because targets are Linux, macOS and WSL.
- **musl and arm builds** of the pinned runtime. Only linux-x64 was opened. All of them come
  from the same Node.js source tree, so FTS5 should be there, but nobody has checked.
- Whether a `thread/turns/list` with `full` on the **live, shared** Codex daemon slows a turn
  that is running in it at the same time. The pacing rule assumes it can.
- Which marker identifies a HIRD mesh message delivered into a harness as a user turn, for
  the backfill's labelling.
- Query time on a spinning disk or a network-backed VM disk. Every cold number here is from
  NVMe.
- The 76 ms main-loop maximum in one loaded, niced run (§5) was not reproduced.
- The extrapolation to 5,000 threads for the harness reads (×13 by text) assumes those stores
  grow with the text. Tool-heavy threads would make them grow faster.
