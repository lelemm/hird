# Project icons — harness and image pipeline research

Verified **2026-12-03** on the WSL Ubuntu target, using installed binaries and their emitted
schemas, following [Harness surfaces](harness-surfaces.md). One real image was generated.
The Claude tool-inventory probe sent synthetic traffic to a loopback server and spent no
provider quota.

## Codex live daemon

Commands, with temporary paths shortened:

```sh
codex --version
codex app-server daemon version
codex features list | rg 'image_generation'
~/.codex/packages/app-server-daemon/current/bin/codex app-server generate-json-schema --out /tmp/hird-project-icons/schema
~/.codex/packages/app-server-daemon/current/bin/codex app-server generate-ts --experimental --out /tmp/hird-project-icons/ts-exp
rg -n 'imageGeneration|image_generation' /tmp/hird-project-icons/ts-exp
```

```text
codex-cli 0.172.0
status: running, cliVersion: 0.172.0, appServerVersion: 0.173.0
image_generation  stable  true
modelProvider/capabilities/read: { imageGeneration: boolean, webSearch: boolean }
Model: inputModalities; no output or image-generation field
ThreadItem: imageGeneration; savedPath optional, result or fileId
ImageGenerationFailure: usageLimitExceeded { limitId, resetsAt }
```

A small Python 3 WebSocket probe ran against the managed daemon's existing Unix control
socket (`~/.codex/app-server-control/app-server-control.sock`). These are the RPCs to
reproduce the read-only portion after the WebSocket handshake, with identifiers and
incidental fields omitted:

| RPC and parameters | Trimmed response |
| --- | --- |
| `initialize { clientInfo, capabilities: { experimentalApi: true } }`, then `initialized` | HTTP upgrade 101, daemon user agent 0.173.0 |
| `modelProvider/list {}` | One configured provider and a default id |
| `modelProvider/capabilities/read {}` | `{ imageGeneration: true, webSearch: true }` |
| `experimentalFeature/list { limit: 200 }` | `image_generation`: enabled, stable |
| `model/list { limit: 100, includeHidden: false }` | Eight live entries including the requested turn model. None has an image-output or image-generation field. |
| `mcpServerStatus/list { limit: 100 }` | Two servers. Neither advertises an image generation tool. |
| `account/read { refreshToken: false }` · `account/rateLimits/read` | ChatGPT plan sign-in; `rateLimitsByLimitId` had a Codex bucket, no separately quoted image-call amount. |

`modelProvider/capabilities/read` has no model or provider-id argument. It is useful for a
live instance's default provider and gives early evidence of the native tool alongside
the enabled feature. The live probe had one effective provider. Verify the signal's
scope on an instance with multiple backends before advertising a non-default backend as
eligible. An instance default alone supplies no evidence for its other backends. The
product treats a report that the chosen turn model lacks the tool as a specific failure
and offers another model for a new explicit attempt. Missing/false capability, inactive provider or disabled feature does not justify
offering generation. `ImageInput` and MCP listings do not describe this built-in tool.
A turn model such as Terra calls the tool; the image backend model is an implementation
detail of the harness. The signal does not guarantee a particular account has quota or
that a given turn will actually call the tool.

### One real ephemeral generation

The same Python probe ran once with `--generate` and an empty private scratch directory.
This is the substantive request sequence:

1. `config/read { cwd }` to get the configured server names. Start with
   `thread/start { cwd, model, ephemeral: true, environments: [], approvalPolicy: "never",
   sandbox: "read-only", threadSource: "hird.project-icon-research", … }`. The model value
   is `gpt-6.1-terra` from `model/list` for this experiment. Use fixed base/developer
   instructions (“Use the native image generation tool once and finish. Use no other tool.”),
   disable MCP servers and unrelated tool features like the existing explanation helper, set
   `project_doc_max_bytes = 0`, disable web search and enable `features.image_generation`.
2. Check the reply says `ephemeral: true`, has no rollout path, and matches the chosen
   model. Send `turn/start { threadId, input: [{ type: "text", text, text_elements: [] }] }`
   with the synthetic prompt “Call the built-in image generation tool once. Create a
   square icon of one solid coral diamond centered on a genuinely transparent background
   (PNG alpha, no painted checkerboard, generous margins). No text. Return the tool result.”
3. Read `item/started`, `item/completed` and `turn/completed`, matching the helper's
   thread id. Inspect the file returned in the completed native item. Read PNG IHDR and
   decompress IDAT with Python `struct` and `zlib` to inspect actual alpha. Query
   `thread/read { threadId, includeTurns: true }` and `thread/list { cwd, limit: 50 }`.
   Check `~/.codex/sessions/**/*<id>*.jsonl`. Unsubscribe the helper and remove the
   exact PNG created by this probe.

```text
thread/start: ephemeral=true, path=null, chosenModelMatches=true
 3.4 s  item/started    imageGeneration in_progress, transparentBackground=null
26.3 s  item/completed  imageGeneration completed, transparentBackground=true
        savedPath under ~/.codex/generated_images/<ephemeral-thread-id>/, readable .png
        PNG 1254 × 1254, 344724 bytes, RGBA 8-bit; alpha 0–255, all four corners alpha=0
27.9 s  turn/completed  completed
thread/read: ephemeral threads do not support includeTurns
thread/list restricted to scratch directory: 0 results
session rollout filename matches: 0
unsubscribed; removed probe image
```

The completed item carried `savedPath`, `result`, `generationId`, `revisedPrompt`,
`transparentBackground`, status, and timestamps. Readable local output is sufficient
for the current adapter. The schema also describes inline results and opaque file IDs.
HIRD already handles recognizable inline image bytes in the transcript adapter, but
this run only verified the local-file route. The generated schema has no dedicated
image call or image-file-id download RPC. An unrecognized result is an error. A natural
language request for true alpha worked on this run. Neither 1,254 px nor the timing is
a guarantee. The app checks decoded alpha and can preview an opaque result. The offline
part of the design must account for the generated file even though the provider does not
keep a transcript.

The turn emitted ordinary token-usage updates. Those and the account API did not give an
attributable price for this native image call. OpenAI says tool usage can draw on applicable
plan allowances or credits, and usage for image generation can be absent from chat-visible
totals. The separate ChatGPT image banner does not establish a Codex quota. Billing for a
particular plan/instance remains provider-defined. [Codex plan usage](https://help.openai.com/en/articles/11369540-using-codex-with-your-chatgpt-plan),
[Work and Codex usage visibility](https://help.openai.com/en/articles/20001478-reviewing-work-and-codex-usage-and-using-personal-analytics-in-chatgpt-desktop).

This verifies the local WSL install. A configured remote target runs the same app-server
exchange on that target and has its own sign-in, feature settings and output paths.
The app-server start and scratch permissions need a platform check before enabling a
target. No daemon was started, stopped or restarted in the experiment.

## Claude Code

```sh
claude --version
claude --help | rg 'tools|persist|output-format|input-format'
claude mcp list
curl -fsSL https://registry.npmjs.org/@anthropic-ai/claude-agent-sdk/-/claude-agent-sdk-0.3.329.tgz -o /tmp/hird-project-icons/claude-sdk.tgz
tar -xzOf /tmp/hird-project-icons/claude-sdk.tgz package/sdk.d.ts | rg -n 'persistSession|type ModelInfo|supportedModels|initializationResult'
```

```text
2.1.332 (Claude Code)
--tools, --strict-mcp-config, --no-session-persistence
configured MCP: Claude Docs
Agent SDK 0.3.329 (repository lock): ModelInfo, supportedModels(), initializationResult()
persistSession: false prevents saving sessions to ~/.claude/projects/
```

In an empty directory, send `control_request` messages with `request.subtype` equal to
`initialize` and `list_models` to
`claude --bare -p --no-session-persistence --strict-mcp-config --input-format stream-json --output-format stream-json --verbose`.
The live init and model list returned five models, no image-generation field, no
image-generation capability in init and no image-generation slash command. For the
tool list, run `claude -p --no-session-persistence --strict-mcp-config --output-format stream-json --verbose 'Inventory probe'`
with a fresh `CLAUDE_CONFIG_DIR`, a synthetic `ANTHROPIC_API_KEY` and an
`ANTHROPIC_BASE_URL` on 127.0.0.1. The Python HTTP fixture handles `POST /v1/messages`
by printing only tool names and rejecting the request with HTTP 400 before doing any
work. The CLI init and the requests list tools such as Bash, Edit, Read, ToolSearch, and
Workflow. Neither showed a native image-generation tool. This verifies the installed
native surface, leaving external MCP plugins and scripts outside the capability.
The no-persistence mode is available for private Claude helpers. It does not provide an
image-generation backend for this feature.

## HIRD's existing image pipeline

```sh
rg -n 'imageGeneration|restoreGeneratedImage' daemon/src/providers/codex/mapping.ts
rg -n 'resize|decode_preview_png' crates/hird-app/src/images.rs crates/hird-hub/src/core/upload_preview.rs
rg -n 'image =|name = "image"' crates/{hird-app,hird-hub}/Cargo.toml Cargo.lock
rg -n 'cache.sqlite|CREATE TABLE projects' crates/hird-hub/src/{paths.rs,cache/mod.rs}
```

| Surface | Found |
| --- | --- |
| Target | `mapping.ts` and `tool-images.ts` snapshot a generated saved path or inline bytes to the private temp upload store. The existing generation mapping creates a transcript item. The helper can reuse byte validation/storage with no transcript item. |
| Hub | `core/upload_preview.rs` reads `upload/read` in bounded chunks, decodes on a worker, resizes with Triangle and returns PNG in the attach bulk queue. It already links `image 0.25.10` with PNG, JPEG, GIF and WebP. |
| Editors | `hird-app/src/images.rs` decodes off-thread, supports PNG previews for Android, textures for egui, and a fitted image viewer. Keep the icon's exact-size sample in the Settings flow and reuse the decoding and image transport paths. |
| Cache | `<data>/cache.sqlite` is hub-written; `projects(target_id, projects)` stores a target's project snapshot as JSON. It has no project image table. The separate durable library keeps Clear cache safe. |
| Cost | The existing crate supports RGBA and premultiplied-alpha resizing can use it with explicit premultiply/unpremultiply. PNG export needs no new dependency. ICO/ICNS are outside this proposed export, so no native icon encoder is linked. |

No cargo build or test suite ran.

## Repository identity fixture

The design review also checked installed Git 2.43.0 with two throwaway local repositories.
After adding one as a submodule with `git -c protocol.file.allow=always submodule add`,
set its origin to `fake:org/nested.git` and configured distinct fetch and push rewrites:

```text
git -C deps/nested rev-parse --show-toplevel                    → <fixture>/super/deps/nested
git -C deps/nested rev-parse --show-superproject-working-tree  → <fixture>/super
git -C deps/nested remote get-url --all origin                → https://github.com/org/nested.git
git -C deps/nested remote get-url --push origin               → https://push.example/org/nested.git
```

The fixture used `url.https://github.com/.insteadOf=fake:` and
`url.https://push.example/.pushInsteadOf=fake:`. It used no network.
[Git remote documentation](https://git-scm.com/docs/git-remote#Documentation/git-remote.txt-emget-urlem)

## Arch schema verification (2026-12-05)

The installed CLI reports Codex 0.172.0, the installed app-server binary 0.174.0,
and Claude Code 2.1.332. Both Codex binaries emitted experimental schemas into
an isolated worktree. Their thread-start surfaces include ephemeral, environments,
dynamicTools, selectedCapabilityRoots, runtimeWorkspaceRoots, and
allowProviderModelFallback. The response includes instructionSources,
runtimeWorkspaceRoots and the sandbox policy (readOnly with networkAccess);
provider capability/list RPC schemas are present. Claude help confirms
no-session-persistence, strict-mcp-config and tools. No live daemon connection,
turn or provider request was made. This verifies schema shape, not whether a
particular account or configured backend honors the helper overrides.
