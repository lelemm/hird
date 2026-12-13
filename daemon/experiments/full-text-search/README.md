# Full-text search spike (P631)

On-demand probes behind [`docs/research/full-text-search-spike.md`](../../../docs/research/full-text-search-spike.md).
None of them run in CI and none has a threshold. Run them one at a time on an otherwise quiet
machine; numbers from a busy machine are only comparable within one run.

For the **product path**, run `npm test` in `daemon/` to compile the bundle and test
modules. Then run `node experiments/full-text-search/product.mjs` there on Linux with
Python 3 and disk-backed `dist/`. It creates a temporary home under `dist/` and uses
only a synthetic shape and `gen.mjs`. The 5,000-thread fill and single-item transactions
go through the bundled niced child. The latter include scheduling and IPC. Warm
queries (200 per kind) use the bundled worker. Cold queries (30 per kind) use the
same search function in a worker with a fresh SQLite connection after `evict.py`.
Prefixes have four letters, and two-word queries use AND as on the wire.
Run this independently of the test suite. Wall time for a niced child varies with
other work on the machine. Reported CPU time excludes corpus generation.

For the original probes, scratch space is `FTS_DIR` (default `/var/tmp/hird-fts`; it must be on disk, not tmpfs, or
the cold-cache numbers mean nothing). `FTS_DEPS` holds a throwaway
`npm install @anthropic-ai/claude-agent-sdk@0.3.329 minisearch` (default `$FTS_DIR/deps`).
Delete `FTS_DIR` when done.

**Synthetic only** (safe anywhere):

| Script | Measures |
| --- | --- |
| `gen.mjs N out.jsonl` | Writes N synthetic threads. Item lengths are sampled from `$FTS_DIR/shape.json` (a list of per-thread lists of item byte lengths), and each item is filled to that many UTF-8 bytes; words are Zipf-distributed pseudo-words, identifiers and paths. |
| `fts-build.mjs corpus db [unicode61\|unicode61p\|trigram] [full\|column]` | SQLite FTS5 index (node:sqlite): fill time, CPU, size, peak RSS. Row ids are time-ordered, `at_ms * 1024 + n`; with `ROWID=s`, `floor(at_ms / 1000) * 64 + n`. Text sizes are UTF-8 bytes. |
| `fts-query.mjs db vocab [warm\|cold] [rank\|recent\|thread\|stream\|stream-js] [tok]` | Query latency p50/p95 per query kind. `stream-js` places snippets with the tokenizer's folding of case and accents, and counts snippets that missed their match (`snippetMisses`). `PREFIX_LEN` (default 4) sets the letters before the `*` in prefix queries. `VALIDATE=1` checks every snippet offset against FTS5's `highlight()` and reports `mismatches` (its timings are then not valid). Row ids are bound as BigInt everywhere: node:sqlite binds a Number as REAL, and FTS5 then ignores `rowid = ?`. `cold` evicts the file from the page cache (`evict.py`, no root needed) and opens a new connection per query. |
| `js-engines.mjs [minisearch\|scan] corpus vocab` | The two pure-JS alternatives. Corpus and vocab names are relative to `FTS_DIR`. |
| `prio.mjs [none\|main\|worker\|worker-nice\|child-nice] corpus [busyProcesses]` | Event-loop delay of a simulated `hirdd` main thread while the index fills, and CPU taken from busy normal-priority processes. |
| `incr.mjs db shape.json` | Cost of indexing one completed item (own transaction), replacing one, and batches of 50. Works on a copy of `db`. |

**Local stores, read-only** (print sizes, counts and timings only, never text):

| Script | Reads |
| --- | --- |
| `journal-text.mjs ~/.hird/threads` | Split of the journal into indexable text and the rest. |
| `claude-hist.mjs` | `getSessionMessages` for every top-level Claude Code session, as `hirdd` reads them. |
| `codex-read.mjs CODEX_HOME_COPY [full\|summary]` | `thread/turns/list` for every thread through a **separate** `codex app-server` started on a **copy** of `CODEX_HOME` (`state_5.sqlite` and `thread_history_1.sqlite` copied with `sqlite3 .backup` from a read-only open, `sessions/` copied, `rollout_path` rewritten to the copy). Never point it at the live home. |
| `shape-collect.mjs` | Writes `$FTS_DIR/shape.json`: item byte lengths per real thread, numbers only. |
