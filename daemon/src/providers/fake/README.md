# The fake provider

Kind `fake`. A harness simulator: it streams, reasons, runs tools, asks for approvals and
questions, stalls, fails, and pretends to be in use elsewhere — with no harness installed and no
tokens spent. Its models (`fake-large`, `fake-small`, `fake-mystery`), efforts (`fake-low`,
`fake-high`), and modes (`fake-ask`, `fake-auto`) are invented. `fake-large` has fast mode (`fastMode`), `fake-small` has not, and
`fake-mystery` says nothing; the input of every turn is recorded with the `fast` flag hirdd
handed it (`received`).

## Enabling it

- `HIRD_FAKE_PROVIDER=1` in hirdd's environment gives an implicit instance `pi_fake`; or
- `providerInstance/add { kind: "fake", … }` stores an explicit one.

Instance `env` options: `FAKE_STORE=<dir>` (conversation store; two instances with the same
store share conversations and allow native fork), `FAKE_SEED=0` (no pre-existing "outside"
threads), `FAKE_NATIVE_FORK=0` (no `threadFork`), `FAKE_PACE_MS=<n>` (delay between deltas,
default 5), `FAKE_STATUS=<providerStatus>` (e.g. `needsAuth`, to test status handling),
`FAKE_STEER=0` (no `steer`: a harness that cannot steer), `FAKE_LIMIT=0` (no `limitReached`: a
harness that does not tell a limit from another failure, P630), `FAKE_USER_SHELL=0` (no
`userShellCommand`; with it, a `!command` (P344) becomes one turn: a `userShell` command item with
the output `fake ran: <command>` — exit 1 when the command contains `fail`, a second's wait when it
contains `slow` — then the answer `Answered: <command>`; each is recorded in `shellRuns`), `FAKE_FORCE_STOP=0` (no `forceStop`:
a shared harness process hirdd cannot end), `FAKE_MOVE_CWD=0` (no `threadMoveWorkingDirectory`: a
harness that cannot change a conversation's folder, so a `thread/move` changes only where HIRD lists it;
with it, the folder `hirdd` hands a turn is recorded in `received` as `cwd`), `FAKE_MODES=<json>`
(the modes on offer, a JSON array of `ModeInfo` — `id`, `displayName`, `isDefault`,
`skipsApprovals`, `autonomy` — instead of `fake-ask` (`ask`, the default) and `fake-auto`
(`workspace`); a thread started with no mode is in the one marked `isDefault`, or in none),
`FAKE_TRANSCRIBE=ready|refused` (P392: `ready` offers `transcription` at 16 kHz mono — a
dictation hears `word1 word2 …`, one word per 100 ms of audio, and is recorded in
`dictations`; `refused` reports a voice surface that is not ready, with its reason),
`FAKE_VOICE_CALL=1` (or `HIRD_FAKE_VOICE_CALL=1` in hirdd's environment, for the implicit
instance: it says `voiceCall`, so `/fake mesh call_user {"reason":"…"}` rings a phone; it cannot
hold the call itself — for measuring how a call reaches the phone, P620),
`FAKE_HARNESS_CLI=<name>` (P633: a fake harness program found on the instance's `PATH`; the fake
offers `harnessSignIn`, `harnessUpdate` and, when `<name> version` reports a running daemon,
`harnessDaemonRestart`, reads the versions from `<name> version` — JSON
`{cli, running, installed, latest}` — and runs `<name> login`, `<name> update` and
`<name> daemon restart`; `FAKE_HARNESS_TIMEOUT_MS` bounds each command).

A new store is seeded with two conversations "created outside HIRD": one `interactive`
("Refactor the parser (started in a terminal)") and one `programmatic` ("Nightly lint
(background job)").

## Directives

Put directives in the user's message, one per line, each starting with `/fake`. Other lines
are ignored. A message with no directive is echoed back (`Echo: <text>`) in several deltas.
Steps run in order.

| Directive | Effect |
| --- | --- |
| `/fake say <text>` | An agent message, streamed in several deltas. |
| `/fake reason <text>` | A reasoning item, streamed. |
| `/fake tool <command> => <output>` | A command tool call with streamed output, exit 0. |
| `/fake tool-fail <command> => <output>` | A command tool call that fails: exit 1, status `failed`. |
| `/fake big-output <bytes>` | A tool call whose output is `<bytes>` long (default 2 MiB), in 64 KiB deltas. |
| `/fake plan a \| b \| c` | A plan item. |
| `/fake edit <path>` | A file change (`toolCall`, tool `fileChange`, title "Edited <path>") whose `output` is a small unified diff of that file, as every provider reports file changes (D86). |
| `/fake deaf` | The rest of the turn ignores `interrupt` (a harness that does not comply); only `forceStop` ends it. |
| `/fake approve <command>` | Asks for approval (decisions `allow`, `allowSession`, `deny` with reason). Allowed: the tool runs; denied: the tool call is `declined`. |
| `/fake ask <question> \| <opt1> \| <opt2>` | A structured question (single choice, free text allowed). The reply echoes the choice. |
| `/fake ask-multi <question> \| <opt1> \| …` | The same, multi-select. |
| `/fake ask-secret <question>` | A secret free-text question. The reply gives only the answer's length. |
| `/fake resolve-elsewhere <ms>` | The *next* request is answered "in a terminal" after `<ms>` (resolved elsewhere). |
| `/fake expire <ms>` | The *next* request is dropped by the harness after `<ms>` (expired). |
| `/fake crash-on-answer` | When the *next* request is answered, the hirdd process is killed (SIGKILL) before the harness confirms — the request becomes `unknown`. |
| `/fake vanish` | The harness process is lost mid-turn: the turn is forgotten (`runningTurn` is null, Stop and `forceStop` find nothing) and no `turnCompleted` ever comes. |
| `/fake spawn-fail <message>` | The harness fails before its first event: `startThread`/`startTurn` throw `<message>` and no turn is accepted. |
| `/fake crash` | The hirdd process is killed (SIGKILL) right after the harness accepted the turn — a retried `opId` yields `outcome_unknown`. |
| `/fake stall` | The turn hangs until interrupted. |
| `/fake sleep <ms>` | Pause. |
| `/fake pace <ms>` | Delay between deltas for the rest of the turn. |
| `/fake fail <message>` | The turn fails with that error. |
| `/fake limit [seconds]` | The account's usage limit ends the turn (P630): it fails with "You've hit your usage limit." and, unless `FAKE_LIMIT=0`, says so with `limit: { resetsAt }` — now plus `seconds`, or no time without them. |
| `/fake usage` | A `usageUpdated` event. |
| `/fake inputs` | An agent message listing what the provider was handed: `image <path> <mediaType>` per image input and `file <path> <name>` per file part (or `Inputs: none`). |
| `/fake in-use [holder] [ms]` | After the turn, the thread is held by another program (`external`), released after `ms` if given. |
| `/fake external-turn [ms] [text]` | After the turn, another program takes the thread, runs a turn (origin `external`) that says `text`, and lets go `ms` later (default 2000). |
| `/fake outside-thread <title>` | A new conversation "created outside HIRD" appears in the listing. |
| `/fake subagent <type> \| <description> \| <reply> [\| fail \| approve <command> \| background [<ms>]]` | One of the harness's own sub-agents (D151) runs inside the turn: a conversation `<parent>:agent-N` appears at once (`parent`, `subagent { agentType, status: running, readOnly }`), runs its own turn (origin `external`) that says `<reply>`, and is reported `completed` (or `failed`). Read-only: "Only the fake agent that started this sub-agent can continue it." With `approve <command>` it first asks to run `<command>` on its own thread (D162) and runs it if allowed. With `background [<ms>]` (default 300) it runs in the background, as Claude Code's `run_in_background`: the parent's turn goes on and ends without it, the sub-agent answers after `<ms>`, and the fake then resumes the parent with a turn of its own (origin `external`) saying "Background agent finished: `<reply>`" (D188). Tests can also store finished ones without an event (`addStoredSubagent`). |

`turn/steer` input is answered at the next step boundary as `Steered: <text>`.

### Agent-mesh directives

Each is one call of a `hird` mesh tool (docs/10-agent-mesh.md#the-tools), made through the
thread's attachment ticket exactly as a harness would (with `_meta.threadId` set to the fake's
own conversation id). The call appears in the transcript as a `toolCall` item titled
`hird.<tool>` whose output is the tool's text result (`failed` when the tool returned an error).
A message delivered to a fake thread is framed as from an agent; `/fake` lines in its body run,
so one fake agent can script another.

| Directive | Tool call |
| --- | --- |
| `/fake mesh <tool> <json>` | Any tool with JSON arguments, e.g. `/fake mesh list_threads {"scope":"project"}`. |
| `/fake mesh-send <address> \| <text>` | `send_message { to, text }`. |
| `/fake mesh-spawn [key=value …] \| <text>` | `spawn_thread { text, … }`; keys `target`, `instance`, `model`, `effort`, `cwd`, `title`, `detached=true`. `\n` in the text is a line break, so the worker can be given several directives. |
| `/fake mesh-wait [address …] [timeoutSecs=n] [messages=false]` | `wait`; `$all` stands for every thread this one has spawned. |
| `/fake mesh-list [scope] [key=value …]` | `list_threads`; keys `target`, `query`, `state`, `includeInactive=true`, `limit`, `cursor`. |
| `/fake mesh-find <query>` | `find_thread { query }`. |
| `/fake mesh-read <address>` | `read_thread { thread }`. |
| `/fake mesh-notify-when-done <address>` | `notify_when_done { to }`. |
| `/fake mesh-stop <address>` | `stop_thread { thread }`. |
| `/fake mesh-whoami`, `/fake mesh-targets`, `/fake mesh-models [target]` | `whoami`, `list_targets`, `list_models`. |

In the arguments, `$spawned` is the address of the last thread this one spawned (`$spawned1`,
`$spawned2`, … the first, second, …), and `$from` the agent that last messaged it (from the
turn's input or a `wait` result).

## Programmatic control (tests)

`FakeProvider` (from `daemon.core.registry.get(id).provider`) exposes: `setExternal(native,
control)`, `runExternalTurn(native, text, holdMs, extraSteps)`, `resolveElsewhere(native,
requestId)`, `expireRequest(native, requestId)`, `addOutsideThread(title)`, `failNextScan`,
`afterAccept` (a hook between the harness accepting a turn and hirdd recording it),
`addOldThreads(n, daysOld, prefix)` (many old outside conversations, no events), `scannedCount`,
`lookedUp`, `forceStopped`,
`meshAttachment(native)` (the thread's mesh attachment, to call tools as that thread),
`received` (every input handed over), `answers` (every answer, secrets included), `turnLog`,
and `nativeIds`.
