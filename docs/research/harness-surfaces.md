# Harness surfaces

What Codex and Claude Code expose to a program, as observed on **2026-11-20**. Everything here
was read from installed tools or published packages, not recalled. Both harnesses change often;
re-run the commands under "How to re-verify" before depending on a detail.

| Component | Version examined |
| --- | --- |
| `codex` CLI | 0.170.0 |
| Codex app-server daemon (running) | 0.171.0 — **newer than the CLI on `PATH`** |
| `@openai/codex-sdk` | 0.171.0 |
| `claude` CLI (Claude Code) | 2.1.329 |
| `@anthropic-ai/claude-agent-sdk` | 0.3.329 |

## Codex

### App-server and daemon

`codex app-server` is a JSON-RPC server, marked experimental by the CLI.

**The daemon is versioned separately from the CLI.** `codex app-server daemon version` reports
both (`cliVersion`, `appServerVersion`), and the daemon keeps its own managed copy of Codex
under `~/.codex/packages/app-server-daemon/`. A schema generated from the CLI describes the
CLI's version, not necessarily the daemon you are talking to.

**Transports differ by listener** (tested):

- The daemon's control socket (`~/.codex/app-server-control/app-server-control.sock`) speaks
  **WebSocket**: an HTTP `Upgrade` request on the Unix socket is answered with
  `101 Switching Protocols`.
- A private `--listen stdio://` server speaks newline-delimited JSON.
- `codex app-server proxy` copies bytes between standard I/O and the socket. It does not
  translate, so what you send through it must already be WebSocket.

**Handshake:** `initialize` (with `clientInfo`, optional `capabilities`), then an `initialized`
notification.

**Home versus socket:** the managed daemon derives its default socket and state from
`CODEX_HOME`; `daemon start` takes no socket argument. A second endpoint comes from a second
home, or from an explicitly launched `app-server --listen unix://PATH`. Session store,
configuration, and sign-in follow the home, not the socket.

| Command | What it does |
| --- | --- |
| `codex app-server --listen <url>` | Runs a server. Transports: `stdio://` (default), `unix://`, `unix://PATH`, `ws://IP:PORT`, `off`. |
| `codex app-server daemon start \| stop \| restart \| version \| bootstrap \| update` | Manages a long-lived local daemon. `bootstrap` installs "durable local app-server management for SSH-driven use". |
| `codex app-server proxy [--sock <path>]` | Proxies standard I/O bytes to a running daemon's control socket. `--sock` selects which socket, which is what makes several daemons per machine addressable. |
| `codex app-server generate-ts` / `generate-json-schema --out <dir>` | Emits the protocol as TypeScript bindings or JSON Schema. **The authoritative reference for the protocol.** |
| `codex remote-control start \| stop \| pair` | Daemon with remote control enabled. Not used by HIRD. |

State on disk under `~/.codex/`: `app-server-control/`, `app-server-daemon/`, `sessions/`,
`session_index.jsonl`, `models_cache.json`.

**Client → server requests** (the ones HIRD cares about; the full list is over a hundred):

- Session: `initialize`
- Threads: `thread/start`, `thread/resume`, `thread/fork`, `thread/list`, `thread/read`,
  `thread/turns/list`, `thread/items/list`, `thread/name/set`, `thread/archive`,
  `thread/unarchive`, `thread/delete`, `thread/unsubscribe`, `thread/compact/start`,
  `thread/revert`, `thread/metadata/update`
- Turns: `turn/start`, `turn/steer`, `turn/interrupt`
- Models and account: `model/list`, `modelProvider/list`, `account/read`,
  `account/rateLimits/read`
- Also present: `fs/*` (read, write, list, watch), `command/exec`, `skills/list`, `plugin/*`,
  `mcpServerStatus/list`, `config/read`, `review/start`, `fuzzyFileSearch`

**Server → client requests** (the server waits for an answer):

`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`,
`item/permissions/requestApproval`, `item/tool/requestUserInput`,
`mcpServer/elicitation/request`, `item/tool/call`, plus legacy `applyPatchApproval` and
`execCommandApproval`.

**Server → client notifications** (selection):

- Lifecycle: `thread/started`, `thread/status/changed`, `thread/name/updated`,
  `thread/archived`, `thread/deleted`, `thread/closed`, `thread/compacted`
- Turn: `turn/started`, `turn/completed`, `turn/plan/updated`, `turn/diff/updated`
- Items: `item/started`, `item/completed`, `item/agentMessage/delta`,
  `item/reasoning/textDelta`, `item/reasoning/summaryTextDelta`,
  `item/commandExecution/outputDelta`, `item/fileChange/patchUpdated`,
  `item/mcpToolCall/progress`
- Usage and account: `thread/tokenUsage/updated`, `account/rateLimits/updated`,
  `account/updated`
- Other: `model/rerouted`, `warning`, `error`, `serverRequest/resolved`

**Types worth knowing:**

- `Model`: `id`, `model`, `displayName`, `description`, `isDefault`, `hidden`,
  `supportedReasoningEfforts[]`, `defaultReasoningEffort`, `inputModalities[]` (defaults to
  `["text","image"]`), `serviceTiers[]`.
- `ReasoningEffort` is an open string in the schema, not a closed enum.
- `InputModality`: `text`, `image`, `audio`.
- `UserInput` variants: `text`, `image` (by URL or file id), `localImage { path }`, `audio`,
  `localAudio`.
- `TurnStartParams`: `threadId`, `input[]`, and optional per-turn `model`, `effort`, `cwd`,
  `approvalPolicy`, `sandboxPolicy`, `clientUserMessageId`. Per-turn `model` is what makes
  mid-thread model switching direct.
- `ThreadForkParams`: `threadId`, optional `lastTurnId`, `model`, `modelProvider`, `cwd`.
  Re-checked 2026-11-20 against CLI 0.170.0 / daemon 0.171.0: `lastTurnId` is inclusive and
  may not name a turn in progress; also `approvalPolicy`, `sandbox`, `config`, `ephemeral`,
  `excludeTurns` (return metadata only; use `thread/turns/list`). `ThreadForkResponse`:
  `thread`, `model`, `modelProvider`, `cwd`, `approvalPolicy`, `sandbox`, `reasoningEffort`.
  A live Codex→Codex fork with another model kept the conversation.
- `ThreadListParams`: `cursor`, `limit`, `cwd` filter, `searchTerm`, `archived`, `sortKey`,
  `sourceKinds`.
- `Thread`: `id`, `sessionId`, `cwd`, `gitInfo`, `name`, `preview`, `model`, `modelProvider`,
  `reasoningEffort`, `forkedFromId`, `parentThreadId`, `status`, `createdAt`, `updatedAt`.
  **`id` identifies the thread** ("Codex-generated thread IDs are UUIDv7"). **`sessionId` is
  "shared by threads that belong to the same session tree"** — it is not a conversation key.
- `TurnInterruptParams` requires `threadId` **and `turnId`**. `TurnSteerParams` requires
  `expectedTurnId`, and fails if that is not the active turn.
- `turn/start` `model` and `effort` are documented as overriding "this turn and subsequent
  turns".
- `ThreadRevertParams` (`beforeTurnId`): "only changes persisted conversation history. It does
  not revert local file changes."
- `ModelListParams`: `cursor`, `limit`, `includeHidden`, `modelProvider` — the listing is paged.
- `ThreadListParams.sourceKinds`: "when omitted or empty, defaults to interactive sources";
  `archived` true returns only archived threads, false or null only non-archived.
  Re-checked 2026-11-21 (CLI 0.170.0 `generate-ts`, daemon package 0.171.0): unchanged, so the
  full index needs two listings, active then archived. Also `cwd` (string or list),
  `useStateDbOnly`, `sectionId`, `excludedThreadIds`. `thread/unarchive` and the
  `thread/archived` / `thread/unarchived` notifications are present. On disk, the archived flag
  and `archived_at` are columns of the `threads` table in `$CODEX_HOME/state_<n>.sqlite`;
  `archived_sessions/` can be empty while threads are archived, so count archived threads
  through `thread/list`, not the folder.
- **Where `codex` lives**: the standalone installer puts a launcher at `~/.local/bin/codex`
  pointing into `$CODEX_HOME/packages/standalone/current/bin/codex`. `wsl.exe <cmd>` and
  `ssh host <cmd>` run a non-login shell whose `PATH` does not include `~/.local/bin`, so a
  daemon started that way does not find `codex` on `PATH` (seen 2026-11-21: a WSL target whose
  Codex instance was *not installed* until P130). After a reboot the Codex daemon is not
  running and its control-socket symlink dangles, so `hirdd` has to start it.
- `ToolRequestUserInputParams` (marked experimental): `threadId`, `turnId`, `itemId`,
  `isBlocking`, `questions[]` each with `id`, `header`, `question`, optional `options[]`
  (`label`, `description`), `isOther`, `isSecret`. The response maps question id to
  `{ answers: string[] }`.

### Codex SDK

**Not used by HIRD** — Codex is driven through its daemon only. Recorded here because it is
why that decision was made.

A thin wrapper that runs `codex exec --experimental-json` and parses its event stream. It depends on the
`@openai/codex` package for the binary and accepts `codexPathOverride` to use another one.

```ts
const codex = new Codex({ codexPathOverride, env, config });
const thread = codex.startThread({ model, workingDirectory, sandboxMode,
                                   modelReasoningEffort, approvalPolicy });
// or: codex.resumeThread(id, options)
const { events } = await thread.runStreamed(input, { signal });
```

- Input: a string, or parts of type `text` and `local_image { path }`.
- Events: `thread.started`, `turn.started`, `turn.completed` (with usage), `turn.failed`,
  `item.started`, `item.updated`, `item.completed`, `error`.
- Item types: `agent_message`, `reasoning`, `command_execution`, `file_change`,
  `mcp_tool_call`, `web_search`, `todo_list`, `error`.
- **Not available:** listing threads, reading history, fork, listing models, interactive
  approvals, questions to the user, steering. Approval policy is set per thread up front.
- `thread.id` is `null` until the first turn starts; the id arrives in `thread.started`.
- `CodexOptions.env`: "When provided, the SDK will not inherit variables from `process.env`."

### Codex CLI, for reference

`codex exec` accepts `--model`, `--image`, `--cd`, `--sandbox`, `--json`, `-c key=value`
(for example `-c model_reasoning_effort="high"`), and has `resume` and `fork` subcommands.

## Claude Code

### Agent SDK

The SDK runs a Claude Code process and exchanges messages with it. It ships the Claude Code
binary through per-platform optional packages and accepts `pathToClaudeCodeExecutable` to use an
installed one instead. Requires Node ≥ 18.14.

```ts
const q = query({ prompt: asyncIterableOfUserMessages, options });
for await (const message of q) { … }
```

**`options`** (selection): `cwd`, `model`, `effort`, `thinking`, `permissionMode`, `canUseTool`,
`includePartialMessages`, `resume`, `sessionId`, `forkSession`, `resumeSessionAt`, `continue`,
`persistSession`, `settingSources`, `additionalDirectories`, `env`,
`pathToClaudeCodeExecutable`, `spawnClaudeCodeProcess`, `sessionStore`, `fallbackModel`.

**Asking the user:** permission prompts arrive through the `canUseTool` callback. Structured
questions are the `AskUserQuestion` tool, whose input is `questions[]` each with `question`,
`header`, 2–4 `options` (`label`, `description`, optional `preview`), and `multiSelect`. Other
blocking dialogs arrive through `onUserDialog`, which must be opted into by listing the dialog
kinds the client can render. After a transport gap, `reinitialize()` returns the requests the
process is still blocked on so they can be re-delivered.

**Effort on a live query:** `applyFlagSettings({ effortLevel })` is documented for this.

**Methods on the running query:** `interrupt()`, `setModel()`, `setPermissionMode()`,
`applyFlagSettings()`,
`supportedModels()`, `supportedCommands()`, `supportedAgents()`, `accountInfo()`,
`getContextUsage()`, `mcpServerStatus()`, `rewindFiles()`, `streamInput()`,
`initializationResult()`, `reinitialize()`, `close()`.

**Session functions** (no running query needed): `listSessions()`, `getSessionInfo()`,
`getSessionMessages()`, `forkSession()`, `renameSession()`, `tagSession()`, `archiveSession()`,
`unarchiveSession()`, `deleteSession()`, `listSubagents()`, `getSubagentMessages()`.

`forkSession(sessionId, { upToMessageId?, title?, dir?, sessionStore? })` → `{ sessionId }`
(re-checked 2026-11-20, SDK 0.3.329, CLI 2.1.330): `upToMessageId` slices inclusive at that
message `uuid`, omitted copies everything; the title defaults to the original's plus " (fork)".
A live Claude→Claude fork kept the conversation.

**Types worth knowing:**

- `ModelInfo`: `value`, `displayName`, `description`, `resolvedModel?`, `supportsEffort?`,
  `supportedEffortLevels?`, `supportsAdaptiveThinking?`, `supportsFastMode?`,
  `supportsAutoMode?`. **There is no image-input field.**
- `SDKSessionInfo`: `sessionId`, `summary`, `lastModified`, `createdAt?`, `customTitle?`,
  `firstPrompt?`, `gitBranch?`, `cwd?`, `tag?`, `archived?`.
- `ListSessionsOptions`: `dir?` (omit for all projects), `limit`, `offset`, `includeWorktrees`
  (default true), `includeProgrammatic` (default true; covers SDK and daemon-worker sessions).
  There is no archived filter: `archiveSession()` "stays on disk, and `listSessions` still
  returns it, with `archived: true`"; `unarchiveSession()` makes it list with `archived: false`;
  a prompt sent in an archived session unarchives it (re-checked 2026-11-21, SDK 0.3.329).

Images are sent as image content blocks inside the user message, not as paths.

### The Claude Code daemon

Claude Code has an on-demand local daemon that supervises background sessions.

- State on disk under `~/.claude/`: `daemon/` (containing `control.key`, `roster.json`,
  `attach-journal/`, `dispatch/`), `daemon.lock`, `daemon.log`, `daemon.status.json`
  (`supervisorPid`, `workers`).
- CLI surface: `claude --bg` starts a background session; `claude agents --json` lists active
  sessions — **interactive and background** — as
  `{ id, cwd, kind, startedAt, sessionId, name, state }`, which is the signal HIRD uses to tell
  that a session is in use elsewhere; `claude attach <id>` opens
  one in a terminal; `claude logs`, `stop`, `respawn`, `rm` manage them.
- The SDK's type definitions mention daemon sessions in passing (`includeProgrammatic`,
  `reinitialize()` "after … reattaching to a daemon") but export **no function to connect to
  the daemon and drive a turn**.

Conclusion: there is a daemon, and its sessions can be listed, but we found no supported way for
a third-party program to converse through it. This is why the Claude daemon backend is an empty
slot in the [provider design](../04-providers.md#daemon-backend-reserved) and an
[open decision](../decisions/README.md).

### Claude Code Task tools (verified 2026-12-15)

Checked against the installed Claude Code **2.1.332** (`claude -p --output-format stream-json`,
with and without `--include-partial-messages`, and a HIRD thread's stored session):

- **Which tools exist.** Task tools are offered only to older models (the Sonnet 4.x and Haiku 4.5
  family, a Bedrock application inference profile, or no model) unless
  `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` (env, or `env` in a `settings.json`). When offered, they are
  the **Task tools** `TaskCreate`, `TaskUpdate`, `TaskList`, `TaskGet` (deferred, loaded through
  `ToolSearch`); `TodoWrite` replaces them only with `CLAUDE_CODE_ENABLE_TASKS=0`. On current
  models with neither variable set, the agent has no checklist tool at all.
- **Shapes.** `TaskCreate { subject, description, activeForm? }` → text
  `Task #1 created successfully: <subject>`, `toolUseResult { task: { id, subject, description } }`.
  `TaskUpdate { taskId, status?, subject?, … }` (`pending`, `in_progress`, `completed`, `deleted`)
  → `Updated task #1 status`, `{ success, taskId, updatedFields, statusChange? }`. `TaskList {}` →
  `#2 [pending] deux` lines, `{ tasks: [{ id, subject, status, blockedBy }] }`. Each call changes
  one task, unlike `TodoWrite`'s whole list; parallel calls in one message are common.
- **In HIRD.** The writes are hidden and the session's task board becomes one plan item per turn,
  `tasks:<turn id>`, the same id live and in history; `TaskList` stays a tool call and resyncs the
  board (todo-beside-composer).

## How to re-verify

```sh
# Codex: dump the app-server protocol and list every method
codex app-server generate-json-schema --out /tmp/codex-proto
codex app-server --help && codex app-server daemon --help && codex app-server proxy --help

# SDKs: fetch the packages and read their type definitions (read only — do not execute)
npm pack @openai/codex-sdk @anthropic-ai/claude-agent-sdk
#   codex-sdk:  package/dist/index.d.ts
#   claude sdk: package/sdk.d.ts

# Claude: CLI surface for background sessions
claude --help && claude agents --help && claude agents --json
```

## Verified against the real Codex daemon (0.171.0, 2026-11-20)

Run by the worker that built the Codex provider. These replace "read from source" for the
matching rows in the mesh table further down.

- **WebSocket handshake** on the control socket: confirmed. The reply carries
  `x-codex-websocket-max-unfragmented-message-bytes: 16777216`.
- **The `initialize` reply** holds only `userAgent`, `codexHome`, `platformFamily`,
  `platformOs`. There is **no version field** — the server version is inside `userAgent` — and
  **no account**; the account comes from `account/read`.
- **`model/list` is paged**: confirmed. `includeHidden` adds hidden models.
- **`thread/list` defaults to interactive sources**: confirmed. An **unknown source kind fails
  the whole request**. Threads started by app-server clients — the Codex TUI, and HIRD itself —
  are recorded with source `vscode`; the client's name is in `originator`.
- **Per-thread `config` on `thread/start` works**: an `mcp_servers.<name>` entry passed there
  made Codex start that MCP server for that thread, on start and on fork.
  `developerInstructions` was accepted.
- **`turn/start` on a busy thread joins the running turn**: confirmed — same turn id back, no
  new `turn/started`, the input added to that turn.
- The decisions an approval offers (`availableDecisions`) arrive only when the client opts in
  to the experimental API.
- Lifecycle notifications reach every connection; turn and item events reach subscribers only.
  A pending request is re-sent to a connection that subscribes later.
- `turn/completed` carries no usage; usage arrives through `thread/tokenUsage/updated`.
- `thread/delete` fails while a fork still references the thread.
- **Still unchecked:** the calling thread's id in MCP tool-call metadata, the tool timeout
  setting, connection sharing, tool-output input, `thread/inject_items`, whether developer
  instructions survive a cold resume, and a live `requestUserInput`.

## Verified live while building the mesh (2026-11-20)

- **Codex states the calling thread on every MCP tool call**: `_meta` carries `threadId`
  (equal to the calling thread), `sessionId`, `callId`, `itemId`, `windowId`, a progress
  token, and turn metadata. Claude Code sends a progress token and its tool-use id.
- **A per-thread `mcp_servers` entry works** on Codex, and accepts
  `default_tools_approval_mode = "approve"` — without it Codex asks the user to allow each
  call to the server, as a form request.
- `tool_timeout_sec` is accepted on that entry. See the [foreground question probe](#foreground-user-questions-verified-2026-11-30) for measured behavior.
- **Claude Code defers MCP tool schemas** behind its tool search, so a small model may call a
  tool with a guessed parameter name on its first try.
- **One `hirdd mcp` bridge process costs about 80 MB** resident (a bare Node process is about
  43 MB). There is one per live Codex thread.
- Still unsettled: tool-output-role input on Codex, whether developer instructions survive a
  cold resume, and Codex's MCP connection sharing.


## Foreground user questions (verified 2026-11-30)

A private Codex app-server **0.172.0**, with fresh `HOME` and `CODEX_HOME` and a loopback
Responses fixture, sent the model a `request_user_input` schema in Default and Plan modes.
With the experimental Default-mode feature off, a Default-mode call returned
`request_user_input is unavailable in Default mode`; only the Plan call raised
`item/tool/requestUserInput` with `isBlocking: true`, then returned the submitted answer.
The opt-in per-thread `features.default_mode_request_user_input` override also worked.
It sent `isBlocking: false` in Default mode and waited for the fixture's answer.
The native schema asks for 1–3 questions with 2–3 mutually exclusive choices and has no
multiselect. HIRD uses the full question schema through its MCP fallback in Default mode.
The app-server can report the collaboration mode through `thread/resume` and experimental
`thread/settings/updated`. The installed `codex features list` reports
`mcp_tool_list_changed` under development and off by default.

A stdio MCP tool that took 600 ms was called through a per-thread `mcp_servers` override.
`tool_timeout_sec = 0` failed immediately, `0.15` failed after 150 ms, and `2` and
`9007199254740991` completed. The CLI config parser rejected `inf` and `-1`.
The matching release's
[connection manager](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/codex-mcp/src/connection_manager.rs#L597-L604)
and [binding](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/codex-mcp/src/binding.rs#L475-L515)
apply a finite absolute deadline, defaulting to 300 seconds when omitted. HIRD uses a
dedicated server for the question tool and leaves the mesh server's 60-second deadline in place.

A HIRD `spawn_thread` probe with the installed Codex app-server and a loopback Responses
fixture left the worker's foreground question pending for 56 seconds, replaced hirdd,
then answered from the host protocol. The parent saw the waiting notice and Codex got the
multiselect and Other answer through the original MCP call.

## Verified against the real Claude SDK and CLI (2026-11-20)

Run by the worker that built the Claude provider, not read from documentation:

- `applyFlagSettings({ effortLevel })` **takes effect on a live query**, without spending a
  turn. `setModel()` resets effort to the new model's default, so the chosen effort has to be
  applied again after a model switch.
- `claude agents --json` entries differ by kind. Interactive:
  `{ pid, cwd, kind: "interactive", startedAt, sessionId, name, status }`. Background:
  `{ id, cwd, kind: "background", startedAt, sessionId, name, state }`.
- **A process started through the SDK also appears in that list**, as `kind: "interactive"`
  with its pid. Anything using the list to detect "in use elsewhere" must exclude its own
  children.
- The `sessionId` option is honoured, and the `uuid` set on a user message is kept in the
  stored transcript — so a turn can have the same id live and in history.
- The complete assistant message arrives before the stream's `content_block_stop`.
- **An idle query's child process uses about 229 MB of memory.** An active one was not measured.
- The SDK imports only Node built-ins and bundles into a single file with esbuild unchanged.

## For the agent mesh

Facts that the [mesh design](../10-agent-mesh.md) leans on. **Provenance matters here:** the
rows marked *source* were reported by the Codex reviewer from reading the Codex 0.171.0 release
source and its tests — they were not run by us. Spike S10 exists to confirm them.

| Fact | How we know |
| --- | --- |
| `ThreadStartParams` has a free-form `config` object and a `developerInstructions` string. | Schema, read here. |
| `codex mcp add` accepts a stdio command with `--env`, or a `--url` with `--bearer-token-env-var`. | CLI help, read here. |
| The Codex schema defines `DynamicToolSpec` and a server request `item/tool/call`. | Schema, read here. |
| The Claude Agent SDK accepts `mcpServers` per query, including an in-process `type: "sdk"` server, and an `appendSystemPrompt`. | SDK type definitions, read here. |
| One Codex thread can be given its own MCP server through `thread/start` config, as the dotted key `mcp_servers.<name>` with `command`, `args`, `env`. | *Source.* The reviewer also ran the 0.171.0 binary and saw it parse this configuration. |
| A stdio MCP server is one child process per loaded thread unless the experimental `mcp_connection_sharing` feature is on. | *Source*; the feature flag was seen listed as under development and off. |
| Codex's MCP `tools/call` requests carry the calling thread in `params._meta.threadId` (also `sessionId`, `callId`, and turn metadata). | *Source.* |
| The MCP tool-call timeout defaults to 300 seconds and is set per server with `tool_timeout_sec`. | *Source* (the public guide says 60). The binary accepted `tool_timeout_sec`. |
| `turn/start` on a thread with a turn in progress **steers that turn** and returns its id; it does not queue a new turn. | *Source* (an upstream test). |
| `turn/start` can take `input: []` with a `toolOutput` so that agent-originated input arrives in the tool role. | *Source.* `toolOutput` is present in the schema read here. |
| `developerInstructions` persists in history once the first turn has run; it must be passed again on a cold resume, and is ignored when rejoining a loaded thread. `thread/inject_items` can add a developer message to an existing thread. | *Source.* `thread/inject_items` is in the method list read here. |
| A thread with no subscribers can be unloaded once idle; a running turn survives an unsubscribe. | *Source* (upstream tests). |

## Forge CLIs for pull requests (2026-11-21)

What `hirdd`'s forge layer (`daemon/src/forge/`) relies on, for D119–D121.

**GitHub — `gh` 2.45.0, verified on the development machine** (help output, and read-only
calls against `lelemm/hird` and the public `cli/cli`):

| Use | Command | Checked |
| --- | --- | --- |
| Signed in? GHE hosts | `gh auth status [--hostname H]` — hosts are the unindented lines; exit 1 when signed out ("You are not logged into any GitHub hosts…") | live |
| Branch's PRs | `gh pr list -R HOST/OWNER/REPO --head B --state all --limit 20 --json number,title,state,isDraft,url,headRefName,baseRefName,statusCheckRollup,author,updatedAt,headRepositoryOwner` — `--head` also matches same-named branches of other forks (filter on `headRepositoryOwner.login`); `state` is `OPEN`/`MERGED`/`CLOSED` | live |
| One PR | `gh pr view N -R … --json …,body,latestReviews,reviewRequests` | live |
| Checks | `statusCheckRollup`: `CheckRun {name,status,conclusion,detailsUrl,workflowName}` or `StatusContext {context,state,targetUrl}`. **`gh pr checks` has no `--json` in 2.45.** The Actions run id is in `detailsUrl` (`/actions/runs/<id>/job/<id>`) | live |
| Failed log / rerun | `gh run view <run> -R … --log-failed`; `gh run rerun <run> -R … --failed` | help only (no PR of ours to run them on) |
| Create | `gh pr create -R … --head [owner:]B --base T --title … --body … [--draft]` — prints the new URL | help only (no real PR created) |
| Default branch, fork parent | `gh repo view HOST/OWNER/REPO --json defaultBranchRef` / `--json parent` | live |
| Review threads | `gh api --hostname H graphql` with `repository.pullRequest.reviewThreads{id isResolved path line comments{…}}`; mutations `addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId, body})` and `resolveReviewThread(input:{threadId})` | query live; mutations by schema introspection |
| Needs a login | exit code 4 ("To get started with GitHub CLI, please run: gh auth login") | live |

**Azure DevOps — `az` is not installed on the development machine.** Built from the Microsoft
Learn reference pages (az `account`, `config`; Azure DevOps REST 7.1) and tested against a fake:

- Confirmed in the docs: `az account list [--all]`; `az account get-access-token --resource
  … --tenant <id>` (with `expires_on` POSIX and `expiresOn` local); the Azure DevOps resource id
  `499b84ac-1321-427f-aa17-267ca6975798`; the REST paths for repositories, pull requests
  (`searchCriteria.sourceRefName`, `searchCriteria.status=all`), create (`isDraft`), policy
  evaluations (artifact `vstfs:///CodeReview/CodeReviewId/{projectId}/{prId}`, api-version
  `7.1-preview.1`, requeue by PATCH `status: queued`), build timeline, PR threads, thread
  comments, thread update (`status: fixed`); vote values 10/5/0/-5/-10.
- **Not confirmed**: the `tenantId`/`homeTenantId` and `accessToken` field names of the `az`
  output; what a token from the wrong tenant gets back (treated as: anything but 200 with
  JSON); the build-log endpoint `…/build/builds/{id}/logs/{logId}`; the timeline path without
  `{timelineId}`; the PR web URL `{repo webUrl}/pullrequest/{id}`; `context.buildId` in a policy
  evaluation (untyped in the schema); `$top` on the projects probe.

## Take over (verified 2026-11-21)

What happens when HIRD sends to a conversation another program holds (D140). Run with scratch
sessions only, deleted afterwards; no existing session was touched.

**Codex** — a private `codex app-server --listen unix://…` (CLI 0.170.0) with a scratch
`CODEX_HOME`, two WebSocket clients A and B:

- A starts a thread and runs a turn. B's `thread/read` shows it `idle`; B's `thread/resume`
  of the thread A has loaded **succeeds**, and B's `turn/start` is **accepted** and runs.
- A, still subscribed, **receives B's turn** (`turn/started`, `turn/completed`), and can start a
  turn afterwards itself. Codex does not lock a thread to one client: "the other program will
  not see these messages" is not literally true for a Codex client that stays subscribed — it
  gets the events; whether it shows them is up to that client.
- Codex cannot name which client started a turn; `hirdd` names the holder by that turn.
  `turn/start` during another client's turn joins it (known), so a takeover is refused then.

**Claude Code** — `claude` 2.1.330 and `@anthropic-ai/claude-agent-sdk` 0.3.329, a session
created with `claude -p --session-id`:

- Opened interactively (`claude --resume <id>` in tmux), `claude agents --json` lists it as
  `{ pid, kind: "interactive", sessionId, status: "idle" }`. An SDK `query({ resume: <id> })`
  then **runs normally** — same session id, a normal `result` — and the terminal does not show
  that turn.
- Run as a background session (`claude --bg --resume <id>`), the list shows
  `{ pid, id, kind: "background", sessionId, status: "idle", state: "done" }` — the pid is the
  shared background host's, so the id names it. An SDK resume is **refused at start-up**: stderr
  "That session is running in the background (<id>). Run `claude attach <id>` to open it, or
  `claude stop <id>` first to resume it here. Add --fork-session to branch off a copy instead.",
  exit code 1; with `CLAUDE_CODE_STARTUP_FAILURE_RESULTS=1` also an `error_during_execution`
  result with `startup_failure_reason: "session_held_by_background"`. Even `state: "done"`
  holds it. HIRD therefore disables **Take over** for a background holder with that reason and
  never stops the session itself.

## Folder trust (verified 2026-11-22)

Whether HIRD can mark a folder trusted for a harness (D147). Every check ran against throwaway
homes under `/tmp`; the owner's `~/.codex` and `~/.claude*` were not touched.

**Codex** — `codex app-server` (stdio) of codex-cli 0.170.0 with a scratch `CODEX_HOME`, and
`codex app-server generate-ts`:

- Trust is `[projects."<abs path>"] trust_level = "trusted"` (or `"untrusted"`) in the user's
  `config.toml`. The app-server has `config/read { includeLayers?, cwd? }` →
  `{ config, origins, layers }` (`config.projects` is the effective map; each layer has a
  `version`, `sha256:…`), `config/value/write { keyPath, value, mergeStrategy, filePath?,
  expectedVersion? }` and `config/batchWrite { edits, … }`. `MergeStrategy` is
  `"replace" | "upsert"`; `upsert` merges tables deeply (other keys of the folder's table and
  other folders are kept). The reply is `{ status: "ok" | "okOverridden", version, filePath }`.
- `keyPath` is split at dots: `projects./tmp/a.b/c` wrote `[projects."/tmp/a"."b/c"]`. A quoted
  segment (`projects."/tmp/a.b/c".trust_level`) is parsed correctly, but the robust form is
  `keyPath: "projects"` with the folder as a key of the value, `{ "<folder>": { trust_level:
  "trusted" } }`, `upsert` — it round-trips spaces, dots, backslashes and quotes
  (`C:\Users\a "q".b` was written as a literal key). That is what `hirdd` sends.
- A stale `expectedVersion` is refused: JSON-RPC error `-32600`, `data.config_write_error_code:
  "configVersionConflict"`, "Configuration was modified since last read." The user layer has
  a version even when `config.toml` does not exist yet.
- Which entry Codex consults (seen through the `disabledReason` of project config layers with
  `config/read { cwd, includeLayers: true }`): an entry for the working directory itself, or
  for the root of its git repository — for a linked worktree, the **main** checkout's root
  ("add /…/repo as a trusted project"). An entry for a mere ancestor folder does not count;
  an exact `untrusted` entry for a subfolder overrides a trusted repository root.

**Claude Code** — `claude` 2.1.330 and `@anthropic-ai/claude-agent-sdk` 0.3.329, with `HOME`
and `CLAUDE_CONFIG_DIR` set to scratch folders:

- Trust is `projects["<abs path>"].hasTrustDialogAccepted: true` in `.claude.json`
  (`$CLAUDE_CONFIG_DIR/.claude.json`; `~/.claude.json` by default). An ordinary SDK session
  records nothing (the trust dialog is skipped in non-interactive use, per `claude --help`).
- The CLI has no command that sets it (`claude --help` lists none; there is no `config`
  subcommand). The SDK's `query()` passes an option `workspaceTrust: { accepted: true,
  directory }` to the CLI's `initialize`, and with it the CLI wrote the flag and answered
  `workspace_trust_recorded: true`. But the option is **not in the SDK's published types**
  (`sdk.d.ts` has no `workspaceTrust`), and the CLI's schema marks it `@internal`: "the host's
  attestation that the user accepted a trust dialog". HIRD does not use it, and does not edit
  `.claude.json`; Claude Code does not report `folderTrust`.

## Fast mode (checked 2026-11-21)

Read from `codex app-server generate-ts` (CLI 0.170.0, against daemon 0.171.0) and the
installed `@anthropic-ai/claude-agent-sdk` 0.3.329 (its bundled CLI and `claude` 2.1.330),
then one real turn each (threads deleted afterwards).

- **Codex.** `Model.serviceTiers[]` is `{ id, name, description }`; on this machine every listed
  model has `{ id: "priority", name: "Fast", description: "1.5x speed…" / "2x speed, increased
  usage" }`, one also `ultrafast` ("Ultrafast"). `additionalSpeedTiers` (`["fast"]`) is
  deprecated in favour of `serviceTiers`; `defaultServiceTier` is the catalog default.
  `turn/start` takes `serviceTier` ("this turn and subsequent turns") and `serviceTierForTurn`
  ("only when this request starts a new turn. Use \"default\" for standard speed … Does not
  change the thread's tier"); `thread/start` takes `serviceTier`; config has `service_tier`.
  A real turn with `serviceTierForTurn: "priority"` on `gpt-6.2-sol` completed.
- **Claude Code.** `ModelInfo.supportsFastMode?` from `supportedModels()` (here: `default`,
  `opus`, `fable`, `claude-opus-5`, `claude-opus-4-8` say true; the others say nothing). The
  switch is the settings key `fastMode` (flag layer: `Options.settings` or
  `applyFlagSettings`). Without it in the flag layer the SDK reports
  `fast_mode_disabled_reason: "sdk_opt_in_required"`. `system/init` and `result` carry
  `fast_mode_state` (`off` / `cooldown` / `on`) and `fast_mode_disabled_reason`. A real turn
  with `settings: { fastMode: true }` reported `on` at init but `off` /
  `extra_usage_disabled` in its result: this account cannot be served fast mode, which the
  per-model flag does not reveal.

## Markup inside messages

*Checked 2026-11-21 against Claude Code **2.1.330** (`claude --version`), the Agent SDK
**0.3.329**, and codex-cli **0.170.0**. Owner's request: D141; how HIRD treats it: P120–P123.*

Both harnesses store a user-role message as one text and wrap parts of it in tags that are not
the user's words: pasted text, slash commands, context for the model, envelopes around messages
from other agents and background tasks. HIRD must not show those tags. Each provider has a
table of what its harness writes (`daemon/src/providers/claude/markup.ts`,
`daemon/src/providers/codex/markup.ts`); one engine applies it (`daemon/src/providers/markup.ts`).
Only listed tags are transformed; an unknown tag, an unclosed one, and other text with angle
brackets stay text.

**How this was checked.** Tag *names and structure only* were collected — no message content was
copied anywhere:

- the harness binaries' string tables (`strings -n 8` on the `claude` and `codex` binaries),
  searched for `<tag>` literals and read around the code that builds user-role messages.
  Claude Code keeps its tag names as constants: `command-name`, `command-message`,
  `command-args`, `bash-input`, `bash-stdout`, `bash-stderr`, `bash-exit-code`,
  `local-command-stdout`, `local-command-stderr`, `local-command-caveat`, `task-notification`,
  `task-id`, `tool-use-id`, `task-type`, `output-file`, and a list `teammate-message`,
  `cross-session-message`, `agent-message`, `system-reminder`, `user-prompt-submit-hook`,
  `fork-boilerplate`, `user-memory-input`, `ide_selection`, `ide_opened_file`, `terminal`,
  `post-tool-use-hook`, `mcp-resource-update`;
- the SDK's types (`sdk.d.ts`: `SDKMessageOrigin`, `SessionMessage`) and what
  `getSessionMessages` really returns: it passes `origin`, `is_meta` and `isCompactSummary`
  through, though the type does not declare them;
- the owner's stored transcripts (`~/.claude/projects/*/*.jsonl`, 365 files;
  `~/.codex/sessions/**/*.jsonl`, 213 files), read by scripts that print only tag names,
  attribute names, counts, origin kinds and masked shapes (a run of text printed as `~N~`);
- the Codex app-server schema (`codex app-server generate-ts`): `UserInput`, `TextElement`,
  `ThreadItem`, `HookPromptFragment`.

### Claude Code markup

Claude Code says *who* a user-role message is from in `origin.kind` (`human`, `peer`,
`task-notification`, `coordinator`, `channel`, `observer`, `observer-activity`,
`auto-continuation`, `unclassified`; absent on older or harness-written messages), and marks
what it wrote itself with `isMeta` (`is_meta` from the SDK) and `isCompactSummary`. Counts are
user-role messages in the owner's transcripts carrying the tag.

| Tag | Where (seen) | What it carries | How HIRD shows it |
| --- | --- | --- | --- |
| `<pasted_content id="…">` … `</pasted_content id="…">` | human (87) | A paste the CLI kept apart from the typed text; the **closing tag repeats the id**. 20 of 87 sat inside a code fence the user typed (` ```lang ` before, ` ``` ` after) — which is why it rendered as a code block with line numbers. | `pasted` part: "Pasted text · N lines", collapsed; a fence directly around it goes with it (then shown as code) |
| `<command-name>/x</command-name>` `<command-message>x</command-message>` `<command-args>a</command-args>` | no origin (23) | A slash command the user ran | `command` part: chip "/x a" |
| `<local-command-stdout>`, `<local-command-stderr>` | no origin (23) | Output of a local command (`/model`, `/clear`) | `context` "Command output" / "Command error output" |
| `<local-command-caveat>` | isMeta (23) | "Caveat: the messages below were generated by the user running local commands…" | `context` "Note from Claude Code" |
| `<bash-input>`, `<bash-stdout>`, `<bash-stderr>`, `<bash-exit-code>` | no origin (11) | A `!` shell command and its output | `command` "!cmd"; output as `context` "Shell output" |
| `<system-reminder>` (also `id="…"`, closed with the id) | isMeta (210), no origin (32), tool results (13) | Reminders for the model (e.g. `<tools-used-before-summary>` after a compaction) | `context` "System reminder"; removed from tool output |
| `<user-prompt-submit-hook>`, `<post-tool-use-hook>` | binary | Hook output added to the prompt | `context` "Hook output" |
| `<ide_selection>`, `<ide_opened_file>`, `<terminal name="…">` | binary (Claude Code tests each as the whole text) | IDE selection, open file, terminal selection | `context` (`terminal` only as the whole message) |
| `<mcp-resource server="…" uri="…">` | binary (written `isMeta`) | An @-mentioned MCP resource | `context` "MCP resource" |
| `<command-contents>`, `<skill-format>`, `<fork-boilerplate>`, `<user-memory-input>` | binary | Skill and fork text, memory input | `context` |
| `<task-notification>` with `<task-id>` (0…n; `__orphan_summary__:shell` is an internal scan marker), `<tool-use-id>`, `<output-file>`, `<status>`, `<summary>`, `<note>`, `<result>`, `<usage>` (`<subagent_tokens>`, `<tool_uses>`, `<duration_ms>`), `<worktree>` (`<worktreePath>`, `<worktreeBranch>`), `<event>` | origin `task-notification` (2955; 523 also isMeta); tool results (14) | A background command, agent, monitor or workflow finished, failed, was stopped or posted an event. Statuses seen: `completed` 1792, `failed` 97, `stopped` 70, `killed` 2; the binary's own description adds `blocked`. Text inside is XML-escaped (`&lt;`). | Notice: the `<summary>` (unescaped, one line); body: summary, event, result, note, "Output: …", "Worktree: …"; no tags |
| `Another Claude session sent a message:` + `<agent-message from="…">` … + a trailer for the model | origin `peer`, isMeta (557) | Another session's message; `origin.handback: true` with `handbackReportText` for a **subagent hand-back**; `origin.name`; `origin.body` (envelope stripped) | Notice "Subagent ‹name› reported back" / "Message from ‹name›"; body: the report or body |
| `<cross-session-message from="…" from-name="…" from-mode="…">`, `<teammate-message>` | origin `peer` (8), binary | Peer and teammate messages | Same, via `origin`; inside other text: `context` |
| (no tag) `[Request interrupted by user]`, `[Request interrupted by user for tool use]` | no origin, always one text block, the whole message (147 and 37; verified 2026-11-22 against Claude Code 2.1.330, where they are the constants `FA` and `ou`) | Claude Code's record that the turn was stopped — by Esc, or by the SDK's `interrupt()`, whoever asked for it. The binary's other `[Request interrupted: …]`, `[Tool call …]` and `[Agent call interrupted …]` texts are tool or sub-agent results, never a prompt (none seen as one). | Notice `interrupted` (D167): "Interrupted" / "Interrupted during a tool call", a quiet line with a stop mark. Only the exact whole text: a message that quotes it or adds to it stays the user's. In history it stays in the turn it stopped. |
| (no tag) `isCompactSummary` | 1 per compaction | "This session is being continued from a previous conversation…" | Compaction notice, the summary as body |
| `<tool_use_error>` | tool results (56) | A tool's error message | Its inside |
| `<persisted-output>` | tool results (35) | "Output too large, saved to …" | Left as is: it is the tool's own output |
| `[SYSTEM NOTIFICATION - NOT USER INPUT]` | for the model only; not in stored text | A frame around injected events | — |

Live, the same messages arrive as SDK `user` messages with `origin` (and `isSynthetic`); the
live translator uses the same functions as history. A message the harness wrote (`isMeta`) is
context only and does not begin a turn. A session's `firstPrompt` (the preview) loses its
markup the same way.

### Codex markup

The app-server's `userMessage` items are the user's own input: in 555 stored `UserMessage`
items only one wrapper appeared (`<send_user_message_question_reply>`, the user's answer to a
question the agent asked). Codex's contextual fragments live in `response_item` records the
app-server does not turn into `userMessage` items. The table knows them anyway, so a message
that carries one (an older Codex, another path) never shows its tags.

| Tag | Where (seen) | What it carries | How HIRD shows it |
| --- | --- | --- | --- |
| `<environment_context>` (`<cwd>`, `<shell>`, `<current_date>`, `<timezone>`, `<filesystem>`) | response_item user (227) | The environment | `context` "Environment" |
| `# AGENTS.md instructions for <dir>` + `<INSTRUCTIONS>` | response_item user (202) | AGENTS.md | `context` "Instructions (AGENTS.md)", heading included |
| `<user_instructions>` | binary (older form) | User instructions | `context` |
| `<user_shell_command>` (`<command>`, `<result>`) | response_item user (2) | A `!` command the user ran | `command` "!cmd" + `context` "Shell output" |
| `<turn_aborted>` | response_item developer (20) | The user interrupted the turn | `context` "Turn interrupted"; a message that is only this element: notice `interrupted` "Interrupted", as Claude Code's marker (D167). The app-server reports a stopped turn by its status (`interrupted`), which the fold shows as "· interrupted". |
| `<subagent_notification>`, `<agent_message_board_notification>` | binary | Sub-agent notices | `context` |
| `<codex_internal_context>`, `<objective>`, `<untrusted_objective>`, `<skill>`, `<image_resize_notice>` | response_item user (121, 84, 3), binary | Internal context, a goal, a skill, an image note | `context` (`objective`, `skill` only as the whole message) |
| `<send_user_message_question_reply>` | userMessage (1) | The user's answer to the agent's question | Its inside, as the user's text |
| `text_elements` with placeholder `[Pasted Content N chars]` | schema (`TextElement`); none in the owner's sessions | Where the composer put a long paste | **Verify:** the range's text, when it is not the placeholder itself, becomes a `pasted` part |
| `hookPrompt` item (`fragments[].text`) | schema | A hook's added prompt | Notice "A hook added a prompt.", the fragments as body |
| `<realtime_delegation>` (`<source>transcript_tail_flush</source>`?, `<input>`, `<transcript_delta>`?) | userMessage, live and in history (seen in a thread with a voice call, release 1055); source rust-v0.172.0 `core/src/context/realtime_delegation.rs` | A voice call's handoff to the thread's agent, sent by Codex as the turn's input: `<input>` is what the realtime model passed on (the user's last utterance, or Codex's fixed note on the hang-up flush), `<transcript_delta>` the call's `user: …` / `assistant: …` lines. Inside text is escaped `&amp;` `&lt;` `&gt;`; each field keeps 4 KiB (input its start, transcript its end, `…` where cut). Codex tests the whole trimmed text. | Only as the whole message: notice `info` "From the voice call: «input»" (the flush: "Voice call ended · transcript handed to the agent"); body: the input and the transcript as "You: …" / "Voice: …" lines; `details.voiceCall { source, input, lines[{speaker?, text}] }`. Never a user bubble (invariant 13). |

Developer-role fragments (`<permissions>`, `<collaboration_mode>`, `<skills_instructions>`, …)
never reach a `userMessage` and are not listed.

### HIRD's own wrappers

| Text | Written by | How HIRD shows it read back from a harness |
| --- | --- | --- |
| `[Task from … — via HIRD …]`, `[Message from …]`, `[Result from …]`, `[Notice from HIRD about …]` … `[End of …]`; `[HIRD introduction]` | `mesh/format.ts` (`frameMessages`): the input of a turn the mesh starts | A notice from HIRD, "Task from ‹label› · via HIRD", the bodies (frames off) as its body. A frame from the recipient's parent (`[Task from your parent ‹label› …`, P442) shows as "Task from parent ‹label›". HIRD's journal already shows such a turn as `meshReceived`. |
| `[HIRD handoff] …` up to `---`, before the user's first message | `session/handoff.ts` (`preamble`) | `context` "HIRD handoff note"; the user's text after it is theirs |
| `<hird_skill_catalog>` *The following names and descriptions are discovery data for this turn.* … `</hird_skill_catalog>` at the end of the text | `mesh/catalog.ts` (`instructions`): appended to a turn's input when a catalog skill is selected | `context` "HIRD skill catalog" after the user's parts; a mesh delivery with it is still the notice. Only a block that ends the text and opens with that sentence (P441) |

The fork's handoff transcript (`renderTranscript`) carries typed text, pastes and commands, never
`context` parts.

## Agent calls (verified 2026-11-22)

What the harnesses' own agent tools look like, for D150. Shapes only — counted over the stored
transcripts on the development machine (`~/.claude/projects/**/*.jsonl`, 1,985 files;
`~/.codex/sessions/**`, 155 files) and read from the installed types (Claude Code 2.1.330,
Agent SDK 0.3.329 `sdk-tools.d.ts`; Codex 0.170.0 `app-server generate-ts`). No content was
copied.

**Claude Code** (built-in tool names in the SDK's `BUILTIN_TOOL_NAMES` include `Agent`,
`SendMessage`, `SubagentHandback`, `TaskStop`, `ListAgents`):

- `Agent` input: `description`, `prompt`, `subagent_type?`, `model?` (`sonnet`, `opus`,
  `haiku`, `fable`), `effort?`, `run_in_background?` (stored as a boolean or the string
  `"true"`), `name?`, `isolation?`. Result text: a background launch starts "Async agent
  launched successfully." and contains `agentId: <id>`; a foreground one is the answer.
  `tool_use_result`: `{status: "async_launched", agentId, description, prompt, outputFile,
  resolvedModel, …}` or `{status: "completed", agentId, content: [{type: "text", text}],
  totalToolUseCount, usage, …}` (`AgentOutput`).
- `SendMessage` input: `{to, message, summary?}`; older transcripts also carry
  `{type: "message", recipient, recipient_kind: "agent" | "main" | "name" | "session",
  content}`. `to: "main"` is a subagent writing to the conversation that started it. Result
  text is JSON: `{success, message, pin?: {id, name, ref}, resumedAgentId?, msg_id?}` with
  `message` one of "Message queued for delivery to <id> at its next tool round. …",
  "Resuming agent <short id>", "Message queued for the main conversation's next turn.".
- `TaskStop` input `{task_id}`; result JSON `{message, task_id, task_type, command}` with
  `task_type` `local_agent` (an agent), `local_bash` or `local_workflow`. Only `local_agent`
  is communication.
- `SubagentHandback` input `{message}`; result `{success, message: "Report delivered to your
  caller."}`. It runs inside the subagent's own transcript.
- HIRD's tools arrive as `mcp__hird__<tool>`; their results are text HIRD wrote.

**Codex**: the model calls `collaboration/spawn_agent` (`{message, task_name, model?,
reasoning_effort?, fork_turns?}`), `send_message` and `followup_task` (`{target, message}`),
`wait_agent`, `interrupt_agent`, `list_agents`. The app-server presents each as a
`collabAgentToolCall` thread item: `{tool: "spawnAgent" | "sendInput" | "resumeAgent" |
"wait" | "closeAgent" | "sendMessage" | "followupTask" | "interruptAgent" | "listAgents",
status: "inProgress" | "completed" | "failed" | "interrupted", senderThreadId,
receiverThreadIds, prompt, model, reasoningEffort, agentsStates: {<thread id>: {status:
"pendingInit" | "running" | "interrupted" | "completed" | "errored" | "shutdown" |
"notFound", message}}}`. The receiver ids are Codex thread ids. (`wait` with `cell_id` in
rollouts is the code-mode exec wait, not an agent wait.) HIRD's tools arrive as
`mcpToolCall` items with `server: "hird"`.

## HIRD peer delivery (verified 2026-11-23)

Scratch homes and local synthetic model endpoints exercised Codex CLI 0.170.0 and
Claude Code 2.1.330 with Agent SDK 0.3.329.

- **Codex.** An experimental app-server `turn/start` with `input: []` and
  `toolOutput: { name: "send_message_to_thread", namespace: "codex_app", output, retain: true }`
  returns the active turn id while busy and a new turn id while idle. The model saw a
  `function_call_output` at the subsequent boundary. A HIRD address in the
  `codex_delegation` envelope's `source_thread_id` worked without a local sender thread.
- **Claude Code.** SDK input with `priority: "next"`, peer origin, and a
  `cross-session-message` envelope appeared in the next model request, following the
  original tool round or final reply. The SDK emitted `command_lifecycle` frames carrying the
  input's UUID as `command_uuid`, with `queued`, `started`, and `completed` states. The
  bundled SDK implements `interrupt({ cancelQueued: true })` even though the public declaration
  omits the option. The provider checks for the CLI's `interrupt_cancel_queued_v1` capability
  before requesting cancellation when the user stops a turn with pending peer input. Sending
  a prompting-class peer to a bypass session produced `peer_message_hold`, and the model
  did not see the message. Explicit inbound refusal produced lifecycle state `refused`.
  HIRD leaves the sender's permission class unset and keeps Claude Code's inbound policy
  in effect. A held or refused command never falls back to a framed prompt.

## Subagents (verified 2026-11-22)

What each harness exposes of the sub-agents it runs itself (D151). Checked against Claude Code
2.1.330 / Agent SDK 0.3.329 (`sdk.d.ts`, `sdk.mjs`, and read-only SDK calls on the owner's
stored sessions — shapes and counts only) and codex-cli 0.170.0 (`app-server generate-ts`,
`~/.codex/state_5.sqlite` opened read-only). No live session was touched.

**Claude Code**

- **Storage.** `~/.claude/projects/<dir>/<sessionId>/subagents/agent-<agentId>.jsonl`, one
  per subagent, beside `agent-<agentId>.meta.json`. Workflow agents sit one folder down
  (`subagents/workflows/<run>/`) with the run's `journal.jsonl` (`started`, `result`,
  `failed` lines by `agentId`). The owner's store: ~1800 transcripts in 13 project folders,
  ~270 direct (Agent tool) and the rest workflow agents. Agent ids are 17 hex digits after `a`.
- **Lines** carry `isSidechain: true`, `agentId`, and `sessionId` = the parent session.
- **Sidecar** keys: `agentType`, `description`, `model`, `effort`, `finished`, `stoppedByUser`,
  `toolUseId` (the parent's Agent tool call), `requestShape` (`background`/`foreground`),
  `spawnDepth`, `parentAgentId` (nested), `worktreePath`/`worktreeBranch`; workflow agents
  have `workflowPhase` and no `toolUseId`. 27 of the direct ones have neither `finished` nor
  `stoppedByUser` (their process went away). Not exposed by the SDK; its own
  `importSessionToStore` carries it along.
- **SDK.** `listSubagents(sessionId)` returns the agent ids (it walks `subagents/`
  recursively, workflow agents included); `getSubagentMessages(sessionId, agentId)` returns
  `SessionMessage`s whose `parent_tool_use_id` is the Agent tool call (a string) and
  `parent_agent_id` null for a top-level subagent; with a wrong session it returns `[]`. The
  transcript is appended while the subagent runs, so it is readable then.
- **Parent transcript.** The Agent tool's `toolUseResult` has `agentId`, `status`
  (`async_launched`, …), `description`, `prompt`, `resolvedModel`, `outputFile`,
  `canContinueAgent`.
- **Live stream.** `system/task_started` (`task_id`, `tool_use_id`, `description`,
  `subagent_type`, `task_type: "local_agent"`, `prompt`, `parent_task_id`, `run_id`),
  `task_progress`, `task_updated` (`patch.status`: `completed`, `failed`, `killed`, …),
  `task_notification` (`status`: `completed`/`failed`/`stopped`, `summary`). Messages from
  inside carry `parent_tool_use_id`, and (newer) `agent_id`, documented as "the `task_id` of
  its task events": the task id is the agent id. By default only tool use/result blocks are
  forwarded; `forwardSubagentText: true` forwards its text and thinking too.
- **Continuing one.** Only from inside the parent: its `SendMessage` tool (`canContinueAgent`).
  `SDKUserMessage` has no field that addresses a subagent ("subagent-addressed messages are out
  of scope" in the interrupt receipt). So HIRD shows them read-only.
- `claude agents --json` lists *sessions* (interactive and background), not subagents; those
  are ordinary threads already.

**Codex**

- A sub-agent is a thread. In the installed app-server 0.171.0 schema, `Thread.source` is
  `{ subagent: { thread_spawn: { parent_thread_id,
  depth, agent_path, agent_nickname, agent_role } } }` (other kinds: `review`, `compact`,
  `memory_consolidation`, `other` — no parent). `Thread.agentNickname`, `agentRole` too.
- `thread/list` returns them when `sourceKinds` includes `subAgentThreadSpawn` (hirdd always
  sent every kind; until D151 they were listed as top-level programmatic threads). They read
  with `thread/items/list` like any thread.
- The owner's store: 125 sub-agent threads (`source` `{"subagent":{"thread_spawn":…}}`), 100
  archived; `thread_spawn_edges(parent_thread_id, child_thread_id, status)` has 125 rows (not
  exposed by the app-server).
- Live: `thread/started` with the sub-agent's thread; the parent's
  `collabAgentToolCall` items (`spawnAgent`, `sendInput`, `wait`, `closeAgent`, …) name it in
  `receiverThreadIds` with `agentsStates`; `subAgentActivity` items (`started`, `interacted`,
  `interrupted`, `completed`) also exist.
- Continuing one from outside: `turn/start` on its thread id is not refused by the schema, but
  the spawning agent drives it; HIRD does not send to one (a second writer). Not tried live.


## Background work and re-opens (verified 2026-11-22)

Observed with throwaway sessions (temporary project folders, `persistSession: false` or
deleted afterwards) against Claude Code 2.1.330 through the Agent SDK 0.3.329, for D160:

- **`background_tasks_changed` is the signal for "background work is running".** A `system`
  message carrying the full set of live background tasks (`task_id`, `run_id`, `task_type`
  such as `local_agent` or `local_bash`, `subagent_type`, `description`, `parent_task_id`,
  `ambient`), sent whenever the set changes. Seen for an `Agent` call with
  `run_in_background: true` (`local_agent`), a background `Bash` (`local_bash`), and a
  subagent's own background shell (with `parent_task_id`); the set was `[]` once all had
  ended. The types say to replace the set with each payload and to start from empty for each
  process (nothing is sent at start-up). The SDK has no call that returns the set; the
  `background_tasks` lists exist only on the `Stop`/`SubagentStop` hook inputs.
- The edges come too: `task_started` (`is_backgrounded: true`, `tool_use_id`), `task_progress`,
  `task_updated` (`patch.status`), `task_notification` (`status`, `summary`, `output_file`).
  The `Agent` tool result says "Async agent launched successfully … agentId: …" at once; the
  parent's turn then ends (`result`) while the subagent runs.
- **When a background task ends, Claude Code starts a turn by itself** (a fresh `system/init`,
  assistant messages, a `result`) with no user message — the provider's `external` turn. A
  subagent whose own background shell is still running can be "completed" and later resumed
  as a new run of the same `task_id` (the set briefly goes `[]` and back).
- **A background subagent's permission request reaches `canUseTool`** (with `agentID`) while
  the parent has no turn running.
- **Bypass on a live query.** With `allowDangerouslySkipPermissions: true` and
  `permissionMode: "default"`, a `Bash` call still reached `canUseTool`;
  `setPermissionMode("bypassPermissions")` succeeded and the next `Bash` call did not ask;
  `setPermissionMode("default")` made it ask again. Without the option,
  `setPermissionMode("bypassPermissions")` is refused: "Cannot set permission mode to
  bypassPermissions because the session was not launched with --dangerously-skip-permissions".
- **As root, the option stops Claude Code from starting.** The CLI checks
  `permissionMode === "bypassPermissions" || allowDangerouslySkipPermissions` at start-up and
  exits with "--dangerously-skip-permissions cannot be used with root/sudo privileges" when
  the user id is 0, unless `IS_SANDBOX=1` (read from the installed binary, not run as root).
- `additionalDirectories` is fixed at open. The SDK's other ways to add a folder do not fit:
  `register_repo_root` takes only a subfolder of the cwd or of a folder given at launch, and
  `addDirectories` is a permission update returned from `canUseTool`.
- End to end through the provider (idle timeout 8 s, Haiku): a background subagent running
  ~50 s kept its process through 12 s of parent idleness, a pasted image, a switch to
  `default` and back to bypass (no new process, no approval in the bypass turn); the process
  was closed for idleness 8 s after the subagent's own closing turn. Killing the process while
  the subagent ran gave the notice "Claude Code's process ended while background work was
  running in it; this stopped: subagent "sleeper"."


## Rate limits and accounts (verified 2026-11-22)

What each harness says about the account it runs as and its plan limits (D161). Read from
`codex app-server generate-ts` (codex-cli 0.170.0) and the Agent SDK's `sdk.d.ts` (0.3.329),
then observed with read-only calls against the owner's sign-ins in a throwaway folder: a private
`codex app-server --listen stdio://` (`account/read`, `account/rateLimits/read`), and a Claude
Code 2.1.330 query with no prompt (`accountInfo()`, the usage report) plus one one-word turn with
no tools and `persistSession: false` (for `rate_limit_event`). No live session was touched.
Values below are as shaped, not as observed.

**Codex**

- `account/read { refreshToken? }` → `{ account, userId, requiresOpenaiAuth }`. `account` is
  `{ type: "chatgpt", email, planType, workspaceName }` | `{ type: "apiKey" }` |
  `{ type: "amazonBedrock", … }` | `{ type: "gcp" }`. `PlanType` is an open list (`free`, `plus`,
  `pro`, `team`, `business`, `enterprise`, … `unknown`). The live answer also carried a
  `workspaceRouting` object that the generated bindings do not declare; HIRD does not read it.
- `account/rateLimits/read { supportsLunaReserve?, excludeResetCreditDetails? }` →
  `{ ordinaryUsageAllowed, rateLimits: RateLimitSnapshot, rateLimitsByLimitId: { [limitId]:
  RateLimitSnapshot } | null, rateLimitResetCredits, accountId, rateLimitUpsell }`.
  `excludeResetCreditDetails: true` is documented for background polls.
- `RateLimitSnapshot` = `{ limitId, limitName, normalModelSlug, primary: RateLimitWindow | null,
  secondary: RateLimitWindow | null, credits, individualLimit, spendControlReached, planType,
  rateLimitReachedType }`; `RateLimitWindow` = `{ usedPercent, windowDurationMins, resetsAt }`.
  Observed: `usedPercent` an integer 0–100, `windowDurationMins` 10080 (a week) for a Pro
  account whose snapshot had only `primary`, `resetsAt` in **Unix seconds**, `limitId` `"codex"`,
  the same snapshot repeated under `rateLimitsByLimitId.codex`, `accountId` a UUID.
- `account/rateLimits/updated { rateLimits: RateLimitSnapshot }` — documented as a **sparse
  rolling update**: merge into the last read; nullable values do not clear what was seen.
- `account/updated { authMode, planType }` arrives right after `initialize` and on sign-in
  changes.

**Claude Code / Agent SDK**

- `Query.accountInfo()` → `AccountInfo { email?, organization?, subscriptionType?, tokenSource?,
  apiKeySource?, apiProvider? }` (`apiProvider`: `firstParty`, `bedrock`, `vertex`, `foundry`,
  …, `gateway`). Observed `subscriptionType: "Claude Ultra"`, `apiProvider: "firstParty"`.
- `Query.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({ skipBehaviors? })` →
  `SDKControlGetUsageResponse { session, subscription_type, rate_limits_available, rate_limits:
  { five_hour?, seven_day?, seven_day_opus?, seven_day_sonnet?, …: { utilization (0–100),
  resets_at (ISO 8601) } | null, model_scoped?, extra_usage?, limits?: [{ kind, group, percent
  (0–100), resets_at, scope?: { model?: { display_name }, surface?: { display_name } },
  severity, is_active }] } | null, behaviors }`. Declared experimental and unstable. Answers on
  a query **without a turn**. Observed: `subscription_type: "max"` (differs from
  `accountInfo().subscriptionType`), `five_hour: null` while no five-hour window was running,
  `limits` rows `weekly_all` and `weekly_scoped` (scope `model.display_name`), and many
  undeclared keys alongside, all null.
- The stream's `SDKRateLimitEvent { type: "rate_limit_event", rate_limit_info: SDKRateLimitInfo,
  uuid, session_id }`, with `SDKRateLimitInfo { status: "allowed" | "allowed_warning" |
  "rejected", resetsAt?, rateLimitType?: "five_hour" | "seven_day" | "seven_day_opus" |
  "seven_day_sonnet" | "seven_day_overage_included" | "overage", utilization?, overage…,
  surpassedThreshold?, … }`. Observed during a one-word turn, after the assistant message:
  `rateLimitType: "seven_day"`, `utilization` a **fraction** (0.87 where the usage report said
  88), `resetsAt` in **Unix seconds**; also an undeclared `unifiedWindows` map, not used.
- Where they come from: plan limits only apply to a first-party claude.ai sign-in; the usage
  report says `rate_limits_available: false` for API keys and cloud providers.

## Which conversation a process belongs to (verified 2026-12-16)

Each harness marks the commands it runs with the native conversation id in an environment
variable, which every descendant inherits and which survives `nohup`, `setsid` and reparenting to
pid 1. Checked by reading `/proc/<pid>/environ` of live commands and comparing with HIRD's index:

| Harness (version) | Variable | Value |
|---|---|---|
| Codex (0.178.0) | `CODEX_THREAD_ID` (also `CODEX_SESSION_ID`, same value) | `Thread.id` |
| Agy (cli-1.5.32) | `ANTIGRAVITY_CONVERSATION_ID`, and `ANTIGRAVITY_ROOT_CONVERSATION_ID` for the root conversation | ACP session id |
| Claude Code (2.1.332) | `CLAUDE_CODE_SESSION_ID` | session id |

Process trees: Claude Code runs one `claude` process per conversation, the parent of its
commands. Codex runs every conversation in the shared `codex app-server` daemon. `agy acp
--process-per-session` runs one `acp --worker` per session, without an id in its own environment
or arguments, and runs commands in their own PID namespace; a backgrounded job there did not
outlive its command. Re-verify with: `tr '\0' '\n' < /proc/<pid>/environ | grep -E
'CODEX_THREAD_ID|ANTIGRAVITY_CONVERSATION_ID|CLAUDE_CODE_SESSION_ID'` on a command a thread left
running.

## A turn ended by the usage limit (verified 2026-12-12, P630)

Whether each harness says *this turn stopped because the account's usage limit is reached*,
distinctly from other failures, and when the limit resets. No account was driven into a limit:
Codex was read from `codex app-server generate-ts` (codex-cli **0.172.0**) and from a **recorded
rollout** in `~/.codex/sessions/` in which a real turn had ended on the limit (2026-12-04);
Claude Code from the Agent SDK's `sdk.d.ts` (**0.3.346**, `npm pack`) and the installed CLI's
bundled code (**2.1.332**, read with `grep -a`), with no recorded stream of a limit available.

**Codex — distinct, with the reset time: yes.**

- A turn the limit ends finishes `status: "failed"` with `Turn.error: TurnError { message,
  codexErrorInfo, additionalDetails }` where `codexErrorInfo` is **`"usageLimitExceeded"`**.
  The same value comes in the `error` notification (`ErrorNotification { error, willRetry,
  threadId, turnId }`). `CodexErrorInfo` keeps it apart from `rateLimitExceeded` (transient),
  `apiKeySpendLimitExceeded`, `projectSpendLimitExceeded`, `organizationSpendLimitExceeded`,
  `sessionBudgetExceeded` and `serverOverloaded`.
- `TurnError` carries **no reset time** of its own except in the human message ("…or try again
  at Dec 10th, 2026 7:15 AM.", in the user's time zone, not parsed). The time comes from the
  rate-limit snapshot: in the recording, the `token_count` event just before the ending had
  `rate_limits.primary = { used_percent: 100.0, window_minutes: 10080, resets_at: 1796897737 }`,
  which is exactly the time in the message (2026-12-10 10:15:37 UTC = 07:15 in São Paulo). The
  app-server forwards these as `account/rateLimits/updated` (`RateLimitWindow { usedPercent,
  windowDurationMins, resetsAt }`, Unix seconds). The recording also had a sparse snapshot
  for another bucket (`limit_id: "premium"`, all windows null) right after it, so a reader
  must merge, not replace (as D161 already does).
- In the rollout the ending is `event_msg` `task_complete` with `error: { message,
  codex_error_info: "usage_limit_exceeded" }`; the app-server renders it in camel case.
- `RateLimitSnapshot.rateLimitReachedType` (`rate_limit_reached`, `workspace_*_credits_depleted`,
  `workspace_*_usage_limit_reached`) exists, but was null in the recording; HIRD does not rely on
  it.

So `hirdd` reads a turn as limited when the turn fails with `usageLimitExceeded` (or a final
`error` notification said so for that turn), and takes the reset as the latest future
`resetsAt` among the windows at 100 %.

**Claude Code — distinct, with the reset time: yes, from the declared types and the CLI's
code (not yet seen in a recorded stream).**

- When the API refuses a claude.ai sign-in with 429 on its plan limit, the CLI builds a
  synthetic assistant message (`model: "<synthetic>"`, text "You've hit your … · resets …")
  with **`error: "rate_limit"`** (`SDKAssistantMessageError`), and sets the limit state to
  `status: "rejected"`, which reaches the stream as **`rate_limit_event`** with
  `rate_limit_info: { status: "rejected", resetsAt (Unix seconds), rateLimitType, … }`.
- `error: "rate_limit"` alone is not enough: the CLI also uses it for a plain 429 on an API key
  (no plan limit, no `rejected` event, no reset). `SDKAPIRetryMessage` carries the same error
  value while it is still retrying; that is a `system` message, not the ending.
- `TerminalReason` on the result has `blocking_limit` and `five_hour_line_reached`, but the SDK
  declares it optional and HIRD does not rely on it.

So `hirdd` reads a turn as limited when one of its main-thread assistant messages has
`error: "rate_limit"`, and takes the reset from the last `rejected` `rate_limit_event`, else
from a window at 100 % (D161's windows). An `allowed` event clears the remembered refusal. With
neither, the turn is still limited but has no reset, and HIRD does not resume it by itself.

**What HIRD offers from this.** Both providers declare `limitReached` and put
`limit: { resetsAt }` on the ending (`turnCompleted`). An instance whose harness cannot tell a
limit from another failure does not declare it, and Settings offers no choice for it. Re-check
on every harness update: `codexErrorInfo` is an open list and the SDK's error value may move.

## A subagent's requests (verified 2026-11-22)

Observed for D162 with one throwaway session (a temporary folder, Haiku) against Claude Code
2.1.330 through the Agent SDK 0.3.329, the parent launching one background `general-purpose`
subagent that runs a `Bash` command, `canUseTool` holding the prompt open:

- The parent's turn ends (`result`) right after the `Agent` call; the subagent's `Bash`
  prompt reaches `canUseTool` about half a second later, while **no parent turn is running**.
- **`canUseTool`'s `agentID` is the subagent's `task_id`** — the same id as its
  `task_started`, `background_tasks_changed` entry and its messages' `agent_id`. `toolUseID`
  is the subagent's own `tool_use` id (not the parent's `Agent` call). The types say the same
  (`agentID`: "If running within the context of a sub-agent, the sub-agent's ID"); the hook
  input's `agent_id` is documented as present only inside a subagent (read from sdk.d.ts, not
  run).
- **A user message sent while that prompt is pending is answered at once**: a new
  `system/init`, the reply, a `result`. The prompt stays open (its signal is not aborted) and
  answering it afterwards lets the subagent go on (`tool_result`, then `task_updated`
  `completed`, `task_notification`).
- After the subagent's `task_notification`, Claude Code starts a parent turn by itself to
  report it (the `external` turn of D160) — that one is real work and is shown as a turn.

### Manual context compaction (2026-11-23)

Codex CLI 0.170.0's generated app-server bindings define
`thread/compact/start` with `{ threadId }` and an empty result. The current notification is
a `contextCompaction` item. An isolated app-server emitted the empty reply, then
`turn/started`, then `item/started` for the compaction. The bindings still include
`thread/compacted`, now deprecated
in favor of the item.

The installed Claude Agent SDK 0.3.329 defines `SDKCompactBoundaryMessage` with
`compact_metadata.trigger` of `manual` or `auto`. Its `SDKLocalCommandOutputMessage`
carries local slash command feedback. An isolated Claude Code 2.1.330 stream with no prior
messages emitted a synthetic assistant message, `Error: No messages to compact`, followed by
a result with subtype `success`. HIRD checks for the manual boundary before accepting
a successful SDK result as confirmation of `/compact`.

## Live shell commands (verified 2026-11-23)

- Claude Code 2.1.330 via Agent SDK 0.3.329, in an isolated query against a
  synthetic API, reported a `local_bash` task, paired its `task_started.tool_use_id`
  with the Bash call, and sent a structured `tool_use_result.backgroundTaskId`.
  The corresponding tool result named a regular output file under that session's
  `tasks` directory. The task remained listed after `result`. `stopTask(taskId)`
  was acknowledged. Claude reported the task stopped and sent an empty live set.
- Codex app-server 0.171.0, launched privately with a temporary home and a
  synthetic Responses API, reported the process through
  `thread/backgroundTerminals/list` after the launch turn completed. It emitted a
  later `item/commandExecution/outputDelta` with the original command's item
  and turn ids. `thread/backgroundTerminals/terminate` returned `terminated: true`
  for that thread and process id. The next inventory was empty. The 0.170.0
  source also shows the inventory includes live processes during initial output
  collection, before they have yielded.

### Re-querying background shells after a daemon handover (verified 2026-12-05)

- Generated the experimental TypeScript schemas from CLI 0.172.0 and the managed
  executable 0.174.0; both expose the paginated `thread/loaded/list` and
  `thread/backgroundTerminals/list` (requires `threadId`), with terminal
  `itemId`, `processId`, `command`, `cwd` and optional process statistics.
- In a **private** 0.174.0 Unix WebSocket app-server, a disposable CODEX_HOME and a loopback,
  synthetic Responses API launched `sleep 25` via `exec_command` with
  `yield_time_ms: 1000`. After `turn/completed`, closed the first WebSocket,
  initialized a second without resuming the thread, and observed the same
  thread and terminal ids in both inventories. A repeat with `sleep 4` and a
  five-second client gap returned an empty terminal inventory on the second
  client. A query for an unknown thread returned RPC -32600,
  `thread not found: <threadId>` (not method-not-found). No live installed
  daemon was stopped, updated or restarted.
- Inspected Claude Code 2.1.332's CLI help and the installed SDK declarations:
  `background_tasks_changed` is the query-local level signal, `stopTask` and
  `get_task_output` are query-scoped; `claude attach` attaches to a managed
  background *session*, not a local SDK Bash task. A successor cannot attach
  to the old SDK query. When the existing orphan-process watch confirms exit,
  the old query's remembered commands can be cleared; until then keep them
  as last observations without a stop handle.

### Changing permissions during an active turn (P356, 2026-11-25)

The Claude Agent SDK 0.3.329 accepted `Query.setPermissionMode` between two
Bash calls in the same query. With `allowDangerouslySkipPermissions`, switching
from default to bypass removed the second approval. Switching back to default
invoked `canUseTool` for the second call. Both probes used a loopback fixture
and a temporary Claude configuration directory. HIRD advertises
`modeChangeLive` where it opens queries with the opt-in.

Codex app-server 0.163.0 was probed over private stdio, with a temporary
`CODEX_HOME` and a loopback Responses server. A busy `turn/start` with new
overrides returned the active turn ID and added its text to that turn. The
running turn still raised a command approval. The next turn inherited the new
policy. A `thread/resume` during a turn returned the original approval and
sandbox settings, and both the active and following turn still asked. The
installed `turn/steer` schema has no approval or sandbox override. HIRD
therefore interrupts and starts a continuation with explicit turn overrides
when a user confirms a change on a running Codex thread.

A private 0.172.0 stdio probe with the same loopback fixture also tested the
experimental settings methods. During the held turn, `turn/settings/update`
rejected `approvalPolicy` as an unknown field. Its generated schema also
excludes `sandboxPolicy`. `thread/settings/update` accepted both fields, but
the running turn still asked once. The next turn asked zero times and rejected
the fixture's explicit escalation under its new never-ask policy.

A separate `turn/start` with empty input and retained `toolOutput` from
`hird.mode_changed` started a continuation on both 0.163.0 and 0.172.0. The captured Responses
payload had a named `function_call_output` and no new user message. HIRD uses
this form for Codex mode-change continuations.

### Approval explanations (P357, rechecked 2026-11-25)

A private Codex 0.172.0 stdio app-server, with fresh HOME and CODEX_HOME and a loopback
Responses fixture, returned `thread.ephemeral: true` for `thread/start { ephemeral: true }`.
One text turn completed, was unsubscribed, and a subsequent `thread/list` returned no entries.
No rollout JSONL existed under the temporary sessions directory. The server created its
ordinary SQLite service databases. The request exposed only the built-in question tool.

Claude Code 2.1.330, driven by the installed Agent SDK with a temporary CLAUDE_CONFIG_DIR,
a loopback Anthropic fixture, `persistSession: false`, `maxTurns: 1`, and empty tools,
returned the fixture result. The request carried zero tools. No project JSONL was written,
and SDK `listSessions` for the temporary working directory returned an empty list.

## Realtime voice (verified 2026-11-27)

Read from codex-cli **0.172.0** without opening a realtime session:
`codex app-server generate-ts --experimental` and `generate-json-schema --experimental`, plus
the tagged source `rust-v0.172.0` of `openai/codex`. HIRD's use of these facts:
[04 § Voice input (Codex)](../04-providers.md#voice-input-codex).

- **Requests** (EXPERIMENTAL; only in the schema with `--experimental`):
  - `thread/realtime/start { threadId, outputModality: "text"|"audio", transport?, version?, model?, voice?, clientManagedHandoffs?, includeStartupContext?, prompt?, realtimeStartInstructions?, realtimeEndInstructions?, initialItems? (v3 only), … } → {}`
  - `thread/realtime/appendAudio { threadId, audio: { data, sampleRate, numChannels, samplesPerChannel|null, itemId|null } } → {}`
  - `thread/realtime/stop { threadId } → {}`
  - `thread/realtime/listVoices {} → { voices }`. This is a static list
    (`RealtimeVoicesList::builtin()`); it never touches the network, so it is a safe feature probe.
- **Notifications:**
  - `thread/realtime/started { threadId, realtimeSessionId, version }`
  - `thread/realtime/transcript/delta { threadId, role, delta }` and
    `thread/realtime/transcript/done { threadId, role, text }`. `role` is `"user"` for input
    transcription (`conversation.item.input_audio_transcription.delta/completed`) and
    `"assistant"` for the model's output.
  - `thread/realtime/outputAudio/delta`
  - `thread/realtime/itemAdded` and `item/{started,completed}`
  - `thread/realtime/error { message }` and `thread/realtime/closed { reason }`
- **Session type.** `realtime.type` (`conversational` default, or `transcription`) is thread
  config (`RealtimeToml { version, type, transport, voice }`). `start` reads it from the loaded
  thread's config, so the only per-thread way to set it is a `config` override on
  `thread/start` / cold `thread/resume`. Transcription is honoured only by the v2 wire
  (`normalized_session_mode` forces v1 and v3 to conversational). A transcription
  `session.update` has `type: "transcription"`, no instructions, no tools, no output, and
  no `turn_detection` (the server default applies). The upstream test is
  `transcription_mode_session_update_omits_output_audio_and_instructions`.
- **Conversational sessions act on the thread.** The realtime model gets the tools
  `background_agent` ("Send a user request to the background agent… this starts a new task")
  and a silence tool. A call is routed into the thread as a turn or a steer
  (`route_realtime_handoff`). `clientManagedHandoffs` only stops Codex's answers from being
  forwarded back to the realtime model. Starting a session also adds realtime start/end
  developer instructions to the next turn's context while it is active.
- **History writes.** Completed transcript chunks are recorded into the thread as user messages
  (`transcript_tail::record`, a zero-length "recording turn") only for the v3 parser, or at
  session end when `flushTranscriptTailOnSessionEnd` (default false; always on for v3).
- **Audio:** `REALTIME_AUDIO_SAMPLE_RATE = 24_000`, format `audio/pcm` (PCM16). Codex never
  sends `input_audio_buffer.commit`.
- **Auth:** the websocket transport needs an API key: the provider's key, the API-key sign-in,
  or `OPENAI_API_KEY` in the daemon's environment. Otherwise the error is "realtime
  conversation requires API key auth". WebRTC (`realtime/calls`) works with a ChatGPT sign-in
  but is refused unless the session is conversational ("AVAS realtime calls require
  conversational realtime"). The TUI's `/voice` defaults to WebRTC.
- **Defaults Codex picks itself** (named here only so they are recognised; HIRD never sends
  them): realtime model `gpt-realtime-1.5`, transcription model `gpt-4o-mini-transcribe`.

### The WebRTC transport (verified 2026-11-27, for a ChatGPT sign-in)

Read from the same schema and tag; no realtime session was opened and no audio was sent.

- **The client is the media peer.** `transport: { type: "webrtc", sdp }` takes "an SDP offer
  generated by a WebRTC RTCPeerConnection after configuring audio and the realtime events data
  channel". Codex posts it to `realtime/calls` (the `/backend-api` shape for a ChatGPT
  sign-in), returns the answer as `thread/realtime/sdp { threadId, sdp }`, and joins the call
  with a server-side **sideband websocket** for events and handoffs. Audio travels by RTP
  between the client's peer and OpenAI, not through the app-server.
- `appendAudio` on a WebRTC session is not refused: the sideband task forwards it as
  `input_audio_buffer.append` (v1) or `input_audio.append` (v3). Nothing in the source or the
  docs says the service takes input audio on a call's sideband, and without a peer the call's
  ICE never completes. Not a usable path.
- The TUI's `/voice` runs its own peer (crate `realtime-webrtc`), creates the call itself with
  the local credentials (`tui/src/realtime_call.rs`), then hands Codex `transport:
  { type: "existingCall", callId }` with version v3.
- **Only conversational, only v1 or v3.** `validate_avas_webrtc_start` refuses v2 ("AVAS
  realtime calls require realtime v1 or v3") and a transcription `realtime.type`.
  `existingCall` also refuses v2 and any session option (`model`, `prompt`, `voice`,
  startup context).
- **v1 and v3 ignore `outputModality`.** Only the v2 session builder reads it
  (`session_update_session_json`); the v1 session (`type: "quicksilver"`) and the v3 session
  (`delegation: { type: "client" }`) always have audio output and delegation. The model answers
  each utterance aloud, and its delegations reach `route_realtime_handoff`, which starts or
  steers a turn **in the session's own thread** (nothing in that path names another thread).
- v3 always flushes the transcript tail into the thread as user messages
  (`flushTranscriptTailOnSessionEnd` is forced on).
- **Language** (read 2026-11-27, same tag). No language or locale field anywhere in
  `ThreadRealtimeStartParams`; the TUI's `/voice` sets none. `prompt` replaces the realtime
  model's default prompt (`codex-prompts::prepare_realtime_backend_prompt`; a config
  `experimental_realtime_ws_backend_prompt` wins over both). `realtimeStartInstructions`
  replaces the default `realtime_start.md` developer section of the *backing* model's turn
  context (`core/src/session/world_state.rs` `RealtimeState`). `initialItems` (v3 only,
  roles `user`/`developer`/`assistant`, ≤ 128 items, ≤ 8,192 estimated tokens) become
  `session.initial_items` messages of the session posted to `realtime/calls`, beside its
  `instructions` (`methods_frameless_bidi::session_json`). The v2 transcription session has no
  language either. HIRD's use: [voice-call § Language](../plan/voice-call.md#language).

## Claude Code dictation (verified 2026-11-27)

Read from the installed `claude` **2.1.330** (`~/.local/share/claude/versions/2.1.330`; the
SDK's bundled CLI 2.1.329 has the same code) with `python3 -I` over the binary, plus one live
run of `daemon/scripts/claude-dictate-check.mjs` that sent only `dictate {op:"cancel"}`. No
audio was sent. HIRD's use of these facts: [04 § Voice input (Claude)](../04-providers.md#voice-input-claude).

- **Request** (control request on stdin; zod schema, every field `@internal`):
  `{ subtype: "dictate", op: "start"|"audio"|"stop"|"cancel", language?: string, pcm?: string }`.
  - `language` comes with `start`: "the language spoken, as a code (en, pt-BR) or a name", at
    most 64 characters.
  - `pcm` comes with `audio`: "base64 of 16 kHz mono 16-bit little-endian samples, two seconds at
    most". The handler checks 1 to 64 000 decoded bytes and base64 characters only.
- **Reply:** `{status:"ok", text, interim, done}` or
  `{status:"unavailable", reason, text}`.
  - `reason` is one of `started_by_session`, `provider`, `nonessential_traffic`,
    `not_available_here`, `policy`, `launcher_started`, `not_signed_in`, `not_started`,
    `connection_failed`.
  - `text` holds the finished words, and `interim` the current guess. The reply to `stop` holds
    every word (`done: true`). `cancel` answers `{status:"ok", text:"", interim:"", done:true}`
    without touching the network.
- **Handler** (`class HostDictation`, chunk `chunk-4c0n5d9h.js`; dispatch in the print-mode
  control loop):
  1. `QP()`: `ta() && b("tengu_binary_reef", false)`.
     - `ta()` is `entrypoint === "claude-vscode" && !childSession && !claudecode`, from
       `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_CHILD_SESSION` and `CLAUDECODE`.
     - `b` is the GrowthBook feature value, default false. In the public build
       `getEnvironmentOverrides()` and `readConfigOverrides()` both return nothing, so the
       flag cannot be set locally.
     - Failing this answers the request as unknown: error "Unsupported control request
       subtype: dictate", code `unsupported_request`.
  2. `qas(e)`: `hostOwnedLocalStdin && transportPersists === false && !diskless &&
     !hostedWorker && !remoteRelay`. An SDK-spawned CLI on stdin satisfies it. Failing this
     gives "dictate is not available on this connection".
  3. Not a parked spare process.
  4. On `start`, the availability checks run in this order:
     - `CLAUDE_CODE_CHILD_SESSION` or `CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS` →
       `started_by_session`
     - not first-party → `provider`
     - nonessential traffic off → `nonessential_traffic`
     - → `not_available_here`
     - policy `allow_voice_mode` off or `voice.enabled=false` → `policy`
     - `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` + `CLAUDE_CODE_HOST_AUTH_ENV_VAR` →
       `launcher_started`
     - no claude.ai OAuth token → `not_signed_in`

     Then it opens `voice_stream` (`encoding=linear16`, `sample_rate=16000`, `channels=1`) with
     the CLI's own credentials. A prepare timeout of 6 s and an open timeout of 4 s give
     `connection_failed`.
  5. Audio is forwarded as received. At 120 × 32 000 bytes (two minutes) the handler stops by
     itself and replies `done: true`. With no request for 15 s it drops the dictation and its
     words (the next request gets `not_started`).
- **This machine's account:** `~/.claude.json` `cachedGrowthBookFeatures.tengu_binary_reef`
  is `false`. The live check (SDK-spawned 2.1.330 with `CLAUDE_CODE_ENTRYPOINT=claude-vscode`
  and no nesting variables) was refused with "Unsupported control request subtype: dictate".
- **SDK:** `sdk.d.ts` 0.3.329 declares nothing for dictation. The `Query` object has a runtime
  `request(req)` that writes `{type:"control_request", request_id, request}` and resolves with
  the control response (`.response` holds the reply). `getSettings` uses the same method. The
  SDK sets `CLAUDE_CODE_ENTRYPOINT=sdk-ts` only when the variable is not already set, so
  `options.env` decides it.
- **Re-verify:**
  `node daemon/scripts/claude-dictate-check.mjs` (gate only; the second form, with a raw
  16 kHz file, transcribes it against Anthropic's service. That is manual only). Also run
  `python3 -I` over the binary for `subtype:E("dictate")`, `class T{#e;#t;answer=` and
  `"tengu_binary_reef"`.

## Workflow runs (verified 2026-11-30)

Two throwaway arithmetic sessions explicitly opted in to Workflow under the installed
Claude Code 2.1.332. The first ran two Haiku agents in successive phases and returned
both answers. In the second, the Agent SDK's `Query.stopTask(task_id)` acknowledged
the stop, `task_updated.patch.status` became `killed` and `task_notification.status`
was `stopped`. The workflow left `background_tasks_changed` in both runs.

- `task_started` carries `task_type: "local_workflow"`, `tool_use_id` and
  `workflow_name`. The structured Workflow tool result also supplies `taskId`,
  `runId`, `workflowName` and `summary`. Its text includes the task and run IDs.
  The SDK task message's `run_id` differs from the tool result's `runId`.
- `subagents/workflows/<runId>/journal.jsonl` contains a `launched` marker,
  `started {key, agentId, label, phase}` and `result {key, agentId, result}`.
  The installed executable also writes `failed {key, agentId}` and recognizes
  bookkeeping markers for restoration and resume. The journal omits timestamps and
  the overall result. A small redacted fixture pins the observed rows.
- `task_progress.workflow_progress` and the terminal notification contain phase titles
  and agent progress with IDs, timestamps and durations when available. The persisted
  `workflows/<runId>.json` contains the name, summary, status, result or error,
  phase definitions and `workflowProgress` from the completed or stopped run.

## Family retention probes (2026-12-03)

These probes used disposable stores, generated bindings and local fixtures. No
managed Codex daemon was stopped, restarted or updated. Neither harness database
was opened directly.

- **Codex 0.173.0 app-server executable** (the installed CLI is 0.172.0).
  A private stdio server with an isolated `CODEX_HOME` and a loopback Responses
  fixture produced a persisted parent and a native spawned child. Paginated
  `thread/list` with `parentThreadId` or `ancestorThreadId` found the child and
  agreed with its reported parent. The ordinary listing omitted that child even
  with explicit source kinds. Check active and archived partitions using the
  ancestry filter. `thread/archive` on the parent moved both to the archived
  listing and `thread/unarchive` moved both back. In a separate run both were
  still loaded before archive. The archive succeeded there too. After the last
  unsubscribe both remained idle and loaded at 55 seconds and disappeared from
  the loaded listing by 60 seconds. That listing contains IDs and a cursor,
  with no subscriber count or client identity.
  Directly unarchiving the child left the parent archived. Issuing archive on
  that already archived parent failed with “no rollout found”. A mixed-state
  family must call the topmost member that needs a transition in each native
  branch, then read back its full scope. `thread/delete`
  on the parent in these fixtures removed both known rollouts and both native
  records became unreadable. In another run, deleting the leaf first removed its
  record and rollout while the parent's state and rollout remained. The subsequent
  parent deletion removed its record and rollout. These are observed rollouts, not an exhaustive
  contract for attached threads or generated and companion artifacts.
- **Codex 0.175.0, empty and stale conversations (2026-12-09).** A private stdio
  server with an isolated `CODEX_HOME`: a conversation started with `thread/start`
  and never given a message (named or not) is absent from the active `thread/list`
  partition, even with `includedThreadIds` and explicit source kinds, while
  `thread/read` returns it with an empty `preview` and no turns. `thread/archive`
  succeeds on it and it then appears in the archived partition. Read-only probes
  of a real store showed the same for two empty conversations and also hid 96
  index rows whose rollout file was gone; `thread/read` with `includeTurns` fails
  on those with `invalid paginated history lineage … missing source rollout`.
  HIRD's Codex archive review accepts an unlisted active root only when
  `thread/read` shows no preview and no turns, and names the missing-history case.
- **Claude Code 2.1.332 and Agent SDK 0.3.329.** The local SDK found one isolated
  parent fixture and its child via `getSessionInfo` and `listSubagents`.
  `archiveSession` and `unarchiveSession` changed the parent's `archived` state;
  the native child remained readable under the parent in both states. The SDK
  exposes no separate archive action for that child. `deleteSession` removed the
  fixture transcript and subagent directory. The same APIs found no parent or
  child afterward. The SDK declares custom session stores unsupported by its
  archive/unarchive calls. The probe used the native local store only.
- The generated Codex mutation parameters identify a thread but carry no
  expected revision or writer exclusion. Claude's `SessionMutationOptions`
  specifies a project directory and an optional store, with no writer exclusion.
  `thread/loaded/list` and `claude agents --json` give observations. Neither is a
  reservation against an external client opening or resuming the native session
  between the check and the mutation. HIRD's family reservation can close its
  own admission paths. A native archive policy that relies on preflight and
  read-back still has this external race. No native Delete eligibility follows
  from these probes.

Five fresh two-member fixtures per harness sampled file metadata during the
native calls. The Codex probe included its database, WAL and shared-memory
sidecars, without opening them. The Claude probe included the transcript,
subagent directory and any files the SDK created in the local store. The
maximum observed positive growth was:

| Native call | Codex logical / allocated bytes | Claude logical / allocated bytes |
| --- | ---: | ---: |
| Archive parent | 173,040 / 172,032 | 60 / 4,096 |
| Restore parent | 148,320 / 147,456 | 1 / 0 |
| Delete one leaf or parent scope | 403,760 / 401,408 | 0 / 0 |

Codex growth in these runs was in the WAL. Use four times the respective
measured maximum, rounded upward, as an initial allowance per included member:
1 MiB for Codex archive or restore, 2 MiB for Codex Delete, and a 16 KiB minimum
for Claude. The probes give a starting allowance, not a bound on a larger
store's WAL. Leave the independent per-volume floor, account separately for
journal writes and sample observed space before and after each native step.

A follow-up archive/restore run used the same private Codex 0.173.0 app-server
fixture. It forked 319 disposable roots, archived and restored all 320 roots
by RPC, and checked both archive partitions afterward. One root had a native
worker. Across the run the separately observed category peaks was 3,145,728 bytes of databases, 12,349,440 bytes of WAL and
196,608 bytes of SHM. The six local SQLite names were
`goals_1`, `logs_2`, `memories_1`, `queue_1`, `state_5` and `thread_history_1`.
The largest measured rollout was 43,111 bytes. During archive the maximum
positive between-call changes per category were 1,916,928 bytes of databases
and 249,856 bytes of WAL. Checkpoints could grow the database without shrinking
the still-allocated WAL. The guarded archive/restore uses the measured layout
and observes the existing allocation as a baseline. It reserves 1 MiB per
member plus 9 MiB per distinct database store for checkpoint growth, four times the combined between-call peaks rounded up. The initial
fixture size is not an eligibility ceiling for reversible archive/restore.
Alternate SQLite layouts, relocated rollout stores and unverifiable volumes
remain blocked. A direct verified singleton remains exempt from the size guard.
In the Claude native local layout, the archive marker was a 60-byte
`<session>/archived.json` file with one 4 KiB allocation. The 16 KiB allowance
covers this layout, with space checked again after the call.

A separate disposable run on Codex 0.173.0 deleted 320 roots serially through
the app-server. It archived half the roots before the run. A fork still
referencing its source made Delete of that source fail, so the probe deleted
the independent forks before their source. After each call, the original
rollout path was absent. A final ID-filtered read of both listing partitions
found none of the sessions. Sampled missing sessions also returned
`-32600, thread not loaded: <id>` from `thread/read`. No mutation was repeated
to obtain that finding.

| Allocation | Before Delete | High-water | After all calls | Largest positive change between calls |
| --- | ---: | ---: | ---: | ---: |
| SQLite databases | 2,818,048 | 2,961,408 | 2,961,408 | 135,168 |
| WAL | 12,087,296 | 13,135,872 | 13,135,872 | 32,768 |
| SHM | 196,608 | 196,608 | 196,608 | 0 |

The database grew and the WAL allocation persisted after the final call.
The Delete guard keeps the 2 MiB per-member allowance from the larger
single-call sample, the observed SQLite layout and Delete envelope, and the
separate checkpoint allowance. The volume floor and measured growth checks are
still required because the sample does not bound larger or different stores.

The production adapter smoke checks reopened those local formats in separate
disposable stores. The Codex adapter passed inventory, space checks, archive
and restore for two members. The reopened 321-member sample exceeded the
then-enforced measured envelope once its logging and database allocation
changed and the space check refused it. That absolute archive/restore ceiling
was removed on 2026-12-07 after it also refused an idle production family with
eight completed workers and sufficient disk space. Known layouts still require
verified volumes, available headroom and per-step and cumulative growth checks.
The Claude adapter saw an old unfinished child as unknown despite an empty matching-store external census. Adding an explicit
terminal marker admitted the same scope, and archive and restore both read
back for the same parent and child.

## Harness hook diagnostics (verified 2026-12-04)

Installed binaries were Codex CLI **0.172.0**, the managed app-server executable
**0.174.0** (confirmed in `initialize.result.userAgent`), and Claude Code **2.1.332**
with Agent SDK **0.3.329**. The prompt block was also reproduced on Claude Code
**2.1.329** with SDK hook events disabled. The experiments used isolated OS and
harness homes, disposable working directories and loopback model fixtures. Both
app-server stdio and the Unix WebSocket transport were exercised. Fixtures retain
the selected raw frames with temporary paths replaced.

### Codex app-server

Subscribe by starting a thread after an experimental `initialize`. The generated
0.174.0 bindings declare `hook/started` and `hook/completed`, both with
`{threadId, turnId, run}`. The `turnId` can be null. In the cases below it named the
active turn, including `SessionStart` with `scope: "thread"`. `run` carries
`id`, `eventName`, `scope`, `sourcePath`, `source`, `handlerType`,
`executionMode`, `statusMessage`, timing fields, `status`, and
`entries[{kind,text}]`. The run ID identifies the configured hook and recurs on
successive invocations in the same turn. A started run has `status: "running"`.

| Hook | Recorded completion | Observed turn behavior |
| --- | --- | --- |
| PreToolUse | A missing Python script exits 2 and produces `blocked` with a `feedback` entry containing stderr. Exit-zero JSON `permissionDecision: "deny"` also produces `blocked` with the supplied reason. | No command execution item for the blocked tool. The model receives a tool result and continues. `turn/completed` says `completed`. |
| PostToolUse | Exit 2 produces `blocked` with stderr as `feedback`. Forcing exit 1 produces `failed` with an `error` entry, `hook exited with code 1`. | The successful tool item has already completed. A follow-on model request runs and the turn completes. |
| UserPromptSubmit | Exit 2 produces `blocked` with stderr as `feedback`. Exit-zero `continue: false` produces `stopped` with a `stop` entry. | Zero model requests, no native user-message item, and `turn/completed` is `completed` with no error. Exit 1 under the default policy instead produces `failed` for the hook, admits the prompt and runs the model. During a running turn, `turn/steer` acknowledged the input before the hook blocked it. The original model work still finished and the turn completed. |
| SessionStart | Exit 2 produces `failed` with an `error` entry, `hook exited with code 2`. The app-server frame does not carry the stderr text in this case. | The first turn still admits the prompt and completes. |
| Stop | Default exit 2 produces `blocked` with stderr as `feedback`, then a native `hookPrompt` item with the same text and a `hookRunId`. Exit 1 produces `failed` with the exit-code message. | Exit 2 starts a follow-on in the same turn. An always-failing hook kept asking the model throughout a 12-second probe. A hook that failed twice and then succeeded took three model requests and completed normally. The ordinary `turn/interrupt` after two blocks was acknowledged and produced `turn/completed` with `interrupted`. Exit 1 allowed the native turn to finish after one model request. |

A second WebSocket run used a slow missing-script hook with the original prompt and a
steer submitted after `hook/started`. Codex acknowledged the steer before the original
hook completed, reported two blocked runs, made zero model requests, and ended the turn
as `completed`. See the [early steer recording](../../daemon/test/fixtures/codex/hook-steer-before-admission-0.174.0.json).

For a repeat, generate the managed executable's TypeScript surface with
`app-server generate-ts --experimental --out DIR`. Create a fresh `CODEX_HOME`
and use a loopback Responses model configured with `wire_api = "responses"`. In
its `hooks.json`, configure one command at a time, for example
`/usr/bin/python3 /nonexistent/hird-hook-probe/missing.py`. In the disposable
home only, use `hooks/list` to get the hook's `key` and `currentHash` and put it
in the private `config.toml` as `[hooks.state."<key>"]` with
`trusted_hash = "<currentHash>"`. Reopen the private server. Return an
`exec_command` function call followed by a text answer to exercise the tool
hooks. For Stop, return text and use a marker in that disposable home to allow
the hook to succeed on its third invocation. The checked frames are in
[`hooks-0.174.0.json`](../../daemon/test/fixtures/codex/hooks-0.174.0.json).

### Claude Code stream-json through the Agent SDK

SDK `includeHookEvents: true` requests `system/hook_started`, `hook_progress`
and `hook_response` for all hook kinds. The SDK declaration says SessionStart
and Setup events are always included. A `hook_response` has
`{uuid, session_id, hook_id, hook_name, hook_event, output, stdout, stderr,
exit_code?, outcome}`. `outcome` distinguishes `success`, `error`, and
`cancelled`. A command can succeed while its structured output blocks the
operation. `hook_name` includes the matcher context, such as
`PreToolUse:Bash` or `SessionStart:startup`.

| Hook | Recorded response | Observed turn behavior |
| --- | --- | --- |
| PreToolUse | Exit 2 is `outcome: "error"` with stderr. The native `tool_result` reports `is_error: true`, and `tool_result_meta.permission_decision` identifies a hook rejection. Exit-zero JSON `hookSpecificOutput.permissionDecision: "deny"` instead produces `outcome: "success"` and the same kind of rejected tool result. | The tool is blocked and the model runs again. The prompt's result is successful. |
| PostToolUse | Exit 2 or exit 1 is `outcome: "error"` with stderr. | The tool output stays successful. The model runs again and the turn finishes normally. |
| UserPromptSubmit | Exit 2 is `outcome: "error"`. Independently, after `command_lifecycle: "started"`, a `system/informational` message has `prevent_continuation: true` and `prompt_submit_outcome: {kind: "blocked_by_hook", prompt_kept: false, reason}`. Exit-zero `continue: false` reports `stopped_by_hook` and `prompt_kept: true`. | Neither case makes a model request. The terminal frame is `result`, `subtype: "success"`, `is_error: false`, `num_turns: 0`, with the reason in `result`, followed by `command_lifecycle: "completed"`. Exit 1 reports a hook error and proceeds with the model. |
| SessionStart | Exit 2 reports `outcome: "error"` and stderr before the prompt lifecycle. A successful command that returns `continue: false` puts the request in `stdout` with its `stopReason`. | Both cases ran the prompt and reported a successful result. |
| Stop | Exit 2 or exit 1 reports `outcome: "error"` with stderr and a separate `system/notification` with `key: "stop-hook-error"`. Exit-zero `decision: "block"` instead emits `outcome: "success"` with the structured decision in stdout and a synthetic Stop feedback message. | The missing-script case proceeded directly to a successful result. The explicit blocking decision made follow-on model requests in the same turn. |

To repeat, set a disposable `CLAUDE_CONFIG_DIR` and put the missing-script hook in its
`settings.json`. Run the Agent SDK with `pathToClaudeCodeExecutable`, a dummy API key
and loopback `ANTHROPIC_BASE_URL` serving synthetic Messages events. Keep the input stream
open, supply a user message UUID and `replay-user-messages` like HIRD, and record SDK
messages through the result. For the tool hooks, emit a Bash tool use that runs
`printf hook-probe`, then a text response. The checked frames are in
[`hooks-2.1.332.json`](../../daemon/test/fixtures/claude/hooks-2.1.332.json) and
[`hooks-2.1.329.json`](../../daemon/test/fixtures/claude/hooks-2.1.329.json).

The [continuation fixture](../../daemon/test/fixtures/claude/hooks-continuation-2.1.332.json)
records the successful SessionStart stop request followed by a successful model result,
and nine successive Stop blocks with the same reason and distinct invocation UUIDs.


## Dismissing questions and forms (verified 2026-12-05)

- Ran `app-server generate-ts` on the installed Codex CLI 0.172.0 and on the
  managed app-server executable 0.174.0. `McpServerElicitationRequestResponse`
  supports `action: "decline"` with null content and metadata. In contrast,
  `ToolRequestUserInputResponse` describes an answers map only, with no native
  decline/cancel variant. HIRD neither synthesizes an empty answer nor assumes
  a JSON-RPC error is a user decline. The fallback is the ordinary
  `turn/interrupt` for the exact asking turn, only when the user separately
  confirms that dismissal will stop it.
- Checked installed Claude Code 2.1.332 and the repo's pinned
  `@anthropic-ai/claude-agent-sdk` declarations: the tool permission result can
  deny `AskUserQuestion`, the bypass-mode `PreToolUse` hook can return a denial,
  and the elicitation handler accepts `action: "cancel"`. The adapter uses the
  existing per-request reject paths without terminating the query.
- HIRD's own live mesh question returns a cancelled tool result. When the daemon
  has positive evidence that the asking request is gone, there is no provider
  handoff. In either case the decision is recorded under [P600](../decisions/P600.md).

## Harness maintenance: sign-in, update, daemon restart (verified 2026-12-12, P633)

Read from the installed tools on the owner's Arch machine with `--help` and read-only commands
only: nothing was updated, stopped, restarted, signed in or signed out. The two sign-in commands
were started once each in a **throwaway** config folder (`CLAUDE_CONFIG_DIR` / `CODEX_HOME` set
to a new temporary directory) and stopped after a few seconds, only to see what they print
without a terminal; no account was touched.

**Claude Code 2.1.332** (npm global install, `claude doctor`: "Running: npm-global (2.1.332)",
"Auto-updates: enabled", channel `latest`):

| Command | What its help / output says |
| --- | --- |
| `claude update` (alias `upgrade`) | "Check for updates and install if available; package-manager installs update through the package manager". No option. There is **no check-only command**: `claude doctor` reports the running version, the install method and auto-update state, not the latest version. |
| `claude auth login` | Options `--claudeai` (default), `--console`, `--email`, `--sso`. Without a terminal it prints `Opening browser to sign in…`, `If the browser didn't open, visit:`, an `https://claude.ai/oauth/authorize?…` address, then `Paste code here if prompted >` and **reads the code from its standard input**. |
| `claude auth status` | `--json` (default) or `--text`; `loggedIn`, method, account. Already used by the probe. |
| `claude install [target]` | Installs the native build. **HIRD never runs it** (owner: HIRD does not install a harness). |

Whether `claude update` disturbs a running session could not be observed without updating.
The Claude provider runs `claude` as SDK child processes; on Linux a running process keeps the
file it started from, and the provider resolves the executable when it is created (`realpath`),
so an update applies to processes started after it, and the instance is probed again at once.
On Windows a running `claude.exe` may be locked: an update may fail there and says so. Not
verified on Windows.

**Codex, codex-cli 0.172.0** (npm global install; managed daemon package
`~/.codex/packages/app-server-daemon/current`):

| Command | What its help / output says |
| --- | --- |
| `codex update` | "Update Codex to the latest version". Only `-c`, `--enable`, `--disable`. Updates the CLI. |
| `codex app-server daemon version` | "Print local CLI and running app-server versions as JSON". Read-only. On this machine: `{"status":"running","backend":"pid","managedCodexPath":"…/packages/app-server-daemon/current/bin/codex","managedCodexVersion":"0.177.3","socketPath":"…","cliVersion":"0.172.0","appServerVersion":"0.177.3"}` — the **daemon runs its own managed package**, here newer than the CLI. |
| `codex app-server daemon restart` | "Restart the local app server daemon". No option of its own. |
| `codex app-server daemon stop` | "Stop the local app server daemon". HIRD does not use it. |
| `codex app-server daemon update` | "Update the daemon package (may interrupt running work)"; `-y/--yes` skips its own prompt; `--from-cli` "Copy and pin this CLI package". HIRD does not use it (see below). |
| `codex app-server daemon start` | "Start … if it is not already running". Already used (P13, P130). |
| `$CODEX_HOME/version.json` | Codex's own update check: `{"latest_version":"0.175.0","last_checked_at":"…","dismissed_version":null}`. |
| `codex login` | Starts a local server on `localhost:1455` and prints an `https://auth.openai.com/oauth/authorize?…redirect_uri=http://127.0.0.1:1455/…` address — a browser on another machine cannot reach that callback. It says so itself: "On a remote or headless machine? Use `codex login --device-auth` instead." |
| `codex login --device-auth` | Prints `https://auth.openai.com/codex/device` and a one-time code (`XXXX-XXXXX`, "expires in 15 minutes"), in ANSI colour, and waits. Works with the browser anywhere. |

**What each button runs** (P633, as built):

- **Sign in…** — Codex: `codex login --device-auth` (the address and the code are shown; the
  address opens in the client's browser, which may be on another machine than the target).
  Claude Code: `claude auth login`; the address opens in the client's browser and the code the
  page shows is pasted back into HIRD, which writes it to the command's input.
- **Update to ‹version›… / Update…** — Codex: `codex update`, then
  `codex app-server daemon update --yes` (owner's decision, P674: both on one click), each only
  when `version.json` says that part is behind; Claude Code: `claude update`. The harness's own
  updaters, so HIRD chooses no location and no package manager. Claude Code reports no version
  without installing, so its button has no version.

  What the codex binary says about the daemon package (read with `strings` on the installed
  0.172.0 executable, not run): the package has its own updater process (`daemon-updater.pid`)
  on "production updates"; `--from-cli` prints "The selected package will be pinned. Run
  `codex app-server daemon update` to return to production updates." — so plain `daemon update`
  takes the package back to the production channel and installs the latest release there. The
  package directory on the owner's machine went 0.177.1 → 0.177.3 on 2026-12-11 without anyone
  running it (`releases/`, `selection-history`, `auto-update-version`). Whether `daemon update`
  restarts the running server could not be established without running it; HIRD keeps
  offering **Restart** whenever the installed package is newer than the running server.
  On this machine (package 0.177.3, CLI 0.172.0, `version.json` 0.175.0) plain `daemon update`
  would most likely find the package already current; `--from-cli` would copy and pin the
  0.172.0 CLI package, an older one, and stop its production updates.
- **daemon still on ‹version› · Restart** — Codex only (a capability, not a kind check):
  `codex app-server daemon restart`, offered when `daemon version` says the **managed package**
  is newer than the running app server, since a restart runs the package. It is not offered
  when only the CLI is newer than the daemon (a restart would start the same package again);
  The owner then decided that Update updates both the CLI and the package (P674, below).

## Antigravity CLI (`agy acp`, verified 2026-12-14)

Checked against installed `agy` **1.5.30** (`Antigravity ACP Server`), with scratch sessions
under `/tmp` deleted afterwards via `agy conversations clean --yes <id>`:

- **Transport & flags:** `agy acp --process-per-session --disable-telemetry` speaks ACP v1
  (newline-delimited JSON-RPC 2.0) over `stdin`/`stdout`. Passing `--gemini-dir <parent>` and
  `--app-data-dir <name>` isolates credentials and conversations to `<parent>/<name>` (default
  `~/.gemini/antigravity-cli`).
- **`initialize`:** returns `agentInfo.version` (`1.5.30`), `authMethods`, `agentCapabilities`
  (`loadSession`, `promptCapabilities: { image, audio, embeddedContext }`,
  `sessionCapabilities: { list, load, resume, fork, close, additionalDirectories }`,
  `mcpCapabilities: { http }`, and `_meta.antigravity: { tier, systemPrompt: { append },
  autoReview, turnUsage }`).
- **Authentication:** `initialize` succeeds when signed out; `session/list` and `session/new`
  fail with JSON-RPC error `-32000` (`Authentication required`).
- **Models, thinking levels, and modes:** `session/new` returns `models.availableModels`,
  `modes.availableModes` (`default`, `accept-edits`, `auto`, `plan`), `configOptions`
  (`model`, `thought_level`, `mode`), and `_meta.antigravity.tier`. Calling
  `session/set_config_option` for `model` returns the selected model's `thought_level` options
  immediately without LLM calls; `probe()` closes and cleans its throwaway session via
  `agy conversations clean --yes <id>` (on default home only). `--dangerously-skip-permissions`
  is a process-wide `agy acp` flag rather than a per-session ACP mode, so HIRD provides
  per-thread `Bypass permissions` (`fullAccess`) by selecting ACP `auto` and letting `hirdd`
  automatically approve remaining tool prompts (P342).
- **Turns & streaming:** `session/prompt` accepts `text` and base64 `image` blocks, returns
  `{ stopReason, usage }`, and streams `session/update` notifications (`agent_thought_chunk`,
  `agent_message_chunk`, `tool_call`, `tool_call_update` with `diff` / `content`, `plan`,
  `session_info_update`, `usage_update` with `used`, `size`, and `_meta.antigravity.turnUsage`,
  `config_option_update`, `available_commands_update`). Sending `session/prompt` during an
  active turn steers it — crucially, `agy acp` resolves the prior `session/prompt` immediately
  and continues streaming the turn under the new `session/prompt`, so `AgyProvider` tracks
  `inFlightPrompts` and finishes the turn only once the last prompt settles; `session/cancel`
  cancels it.
- **Checklist (`update_steps`):** the agent's task list arrives as a `tool_call` named
  `update_steps` with `args.steps: [{ title, status }]` (`pending`, `in_progress`, and `done` for
  a finished step — not ACP's `completed`; seen in a live session on 2026-12-15), the whole list
  on every call, not as an ACP `plan` update. Agy's own transcript stores `steps` as a JSON
  string; HIRD accepts either. HIRD maps it to the
  turn's `plan` item, live and in `session/load` replay, and never shows it as a tool call.
- **Background commands:** `run_command` takes `CommandLine`, `WaitMsBeforeAsync` and, for a
  process meant to keep running, `IsDaemon: true`. Such a call stays `in_progress` when
  `session/prompt` returns `end_turn`; its `tool_call_update` with `status: "completed"`,
  `rawOutput.exit_code` and the output arrives later, outside any turn, when the process exits
  (`sleep 25` measured on 1.5.30). A non-daemon call with a short `WaitMsBeforeAsync` was still
  awaited to the end in ACP. The process is a child of `agy acp`: closing the session or the
  process ends it. ACP has no method to read its output or stop it alone.
- **Permissions & questions:** `session/request_permission` arrives with `toolCall` and
  `options` (`allow_once`, `reject_once`, …), answered with `{ outcome: { outcome: "selected",
  optionId } }`. `ask_question` arrives via ACP `elicitation/create` (`mode: "form"`) with
  `requestedSchema.properties` containing `q1`, `q1_other`, … and `oneOf` choices, answered
  with `{ action: "accept", content }` or `{ action: "decline" }`.
- **Mesh MCP & system prompt:** `mcpServers` stdio entries on `session/new` / `session/resume`
  / `session/fork` launch the `hirdd mcp` bridge (which handles `server/discover` → `-32601`,
  then `initialize`, `tools/list`, `tools/call`). MCP calls arrive as `call_mcp_tool` with
  `args: { ServerName, ToolName, Arguments }` and trigger `session/request_permission`.
  `_meta.antigravity.systemPrompt.append` appends the mesh identity block cleanly.
- **History, fork, delete, usage:** `session/load` replays history via `session/update`
  (`user_message_chunk`, `agent_thought_chunk`, `tool_call`, `agent_message_chunk`);
  `session/resume` resumes without replay; `session/fork` creates a native fork;
  `agy conversations clean --yes <id>` deletes a conversation and `agy usage --json` reports
  `5h` and `weekly` quota buckets per model group — both subcommands reject `--gemini-dir` /
  `--app-data-dir` (default home only).
- **Self-update replaces the executable under a running `agy acp` (seen 2026-12-16, 1.5.30 →
  1.5.32):** `agy` updates itself (`auto_updater.go` in `~/.gemini/antigravity-cli/cli.log`).
  It renames the running binary to `agy.<n>.old` beside it, installs the new `agy`, and later
  deletes the `.old` file. A `--process-per-session` front started before the update still has
  `/proc/<pid>/exe -> …/agy.<n>.old (deleted)` and keeps starting each session's worker from
  that path, so every `session/new`, `session/resume` or `session/load` that needs a new worker
  fails with `Failed to start a Antigravity process for the session: starting worker: fork/exec
  …/agy.<n>.old: no such file or directory`. Workers that were already running keep working.
  HIRD's answer: [agy-fresh-front-after-update](../decisions/agy-fresh-front-after-update.md).
