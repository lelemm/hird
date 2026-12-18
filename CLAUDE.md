# HIRD — agent guide

@AGENTS.md

HIRD is a Rust/egui desktop app that drives coding-agent harnesses (Codex, Claude Code) on
local, SSH, and WSL targets through one TypeScript daemon per target (`hirdd`).
Egui is the only desktop frontend. The Rust view controller also serves the Android client;
there is no second desktop frontend to keep in parity.

**The project is in the design phase. `docs/` is the specification.** Read
`docs/README.md` first, and `docs/decisions/` before changing any design choice.

The point of the product is the **agent mesh** (`docs/10-agent-mesh.md`): agents in different
harnesses and on different machines messaging, spawning, and waiting for each other.

## Invariants — do not break these

1. **One connection per target.** Never open a second SSH session, `wsl.exe`, or side channel
   to a target, for any reason. Everything is multiplexed over the one stream. (A target is a
   user on a machine. SSH Setup and Revoke, and the short SSH session that adds a tailnet
   target ([tailnet-transport](docs/decisions/tailnet-transport.md)), run only while no live
   connection exists, and so does installing or removing the hub's system service in WSL with
   `wsl.exe -u root` (P416, confirmed by the owner). A join request knocking on the hub is not a
   target connection.)
2. **A thread is one provider conversation.** Models may change within a thread; the provider
   instance never does. Changing provider means forking. The key is the harness's own
   conversation id (for Codex: `Thread.id`, never `sessionId`).
3. **Nothing about models is hardcoded.** No model ids, names, effort levels, or per-model
   capability tables in source. They come from the target at runtime; the host cache is only a
   speed-up and is refreshed on every connect.
4. **Branch on capabilities, never on provider kind.** UI code must not contain
   `if kind == "codex"`. If a capability is missing, add one.
5. **The protocol version is negotiated once, in the `initialize` handshake.** Do not add
   version fields to frames or messages. The newer side adapts to the older one through the
   dialect layer, and **nothing outside the dialect module may read a version number** — no
   `if version …`, no copied message sets. Follow `docs/09-compatibility.md` exactly when making
   an incompatible change: split the method, override the step.
6. **Images are not ordinary attachments.** Route by the thread's effective `ImageInput`
   capability (`docs/06-attachments.md`).
7. **The UI thread never blocks** and never repaints without cause. Footprint budgets are in
   `docs/02-architecture.md`.
8. **Nothing is lost while the host is away.** Turns keep running; `hirdd` journals every event
   on disk. A question or approval from an agent is journaled before anything else happens to
   it and is never dropped, auto-answered, or timed out by HIRD — except a tool approval in a
   thread the user put in the provider's never-ask mode (bypass, full access): that one is
   approved by HIRD, recorded as such, and shown (P342). A worker’s eligible transient plan
   exit is journaled and addressed to its verified direct parent (P442 follow-up). Questions,
   forms and logins always reach the user.
9. **One writer per thread.** A thread that is known to be in use elsewhere is shown live and
   read-only until the user takes it over (**Take over**, D140). When it cannot be told whether
   a thread is in use, HIRD takes it over — only positive evidence of another user makes a
   thread read-only.
10. **No blind retries.** State-changing requests carry an operation id; an uncertain outcome
    is shown to the user, never re-sent automatically.
11. **`hirdd` may start a Codex daemon; it stops, restarts or updates one only on the user's
    explicit action, after showing what would be interrupted** (P633). Codex is driven through
    its daemon only; there is no SDK fallback. HIRD never installs a harness.
13. **Agent messages are durable, attributed, and visible.** Each hop writes to disk before
    acknowledging. `hirdd` stamps the sender; an agent cannot forge it. Every message appears in
    both transcripts. A message from an agent is never presented to another agent as coming
    from the user, and never answers an approval or question meant for the user. A worker's
    parent (verified by `hirdd` from `spawnedBy`, on any target) acts for the user in the task
    it gave, and its messages say so; every other agent's message is input (P442).
14. **The hub owns the target connections; the window owns none.** They talk only through the
    attach protocol and the cache file.
12. **Never store a password.** SSH passwords are used once, in memory. Tailnet targets use no
    SSH key. The only key HIRD keeps is one it generated itself for a classic SSH server it set
    up. It never copies, installs, or removes the user's own keys, and Revoke removes only what
    HIRD added. Once the move wizard is built, a hub move copies no key: the new hub generates
    its own for each server (tailnet-transport). Until then a move copies HIRD's own keys
    (never the user's). The per-target secret HIRD generates for a tailnet target follows the
    same rules: user-only, never shown, proved and never sent after enrolment
    ([tailnet-hub-secret](docs/decisions/tailnet-hub-secret.md)).

## Working here

- Keep the docs true. A change to behaviour updates the matching doc in the same change.
- A change that adds or moves a trust boundary (a listener, a socket, an MCP tool, a remote
  command, an update path) updates `docs/threat-model.md`; PR security review reads it.
- New design choices go in `docs/decisions/` as *Proposed* (one file per decision, named by its number or alias) until the owner confirms them.
- Facts about Codex or Claude Code interfaces must be verified against the installed tools, not
  recalled — see `docs/research/harness-surfaces.md` for how. Both change often.
- Rust types in `hird-protocol` are the source of truth for the wire protocol; TypeScript
  bindings are generated, never hand-edited.
- **No CPU- or GPU-bound test runs in CI.** A benchmark or timing budget is `#[ignore]` (run it
  on demand with `--ignored`); a test that mixes a correctness check with a wall-clock budget
  keeps the correctness check and asserts the budget only when `CI` is unset. CI runners are too
  variable for timing gates.
