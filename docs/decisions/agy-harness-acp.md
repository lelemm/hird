# Antigravity (`agy`) harness via ACP

- **Status:** Proposed
- **Section:** Egui dialog and disclosure review (2026-12-03)

**Proposed (owner request, 2026-12-14).** Add provider kind `agy` backed by `agy acp --process-per-session` (`BackendKind::Acp`, open additive enum variant). Discover models, per-model `thought_level` efforts, and modes dynamically via ACP `session/new` + `configOptions`; expose HIRD's `Bypass permissions` (`fullAccess`, `skipsApprovals: true`) mode backed by ACP `auto` + HIRD's P342 automatic tool-approval resolution since `agy acp --dangerously-skip-permissions` is process-wide; track overlapping `session/prompt` RPCs (`inFlightPrompts`) across `steer` and `deliverPeer` so turns stay active until the final prompt settles; implement `userShellCommand` (`!cmd`), ephemeral tool-free `explainCommand`/`completeEphemeral`/`troubleshoot`, and `modelBestUse`; route `session/request_permission` and `elicitation/create` (`ask_question` and generic forms) into HIRD requests; attach the `hird` mesh stdio MCP bridge via `mcpServers` and `_meta.antigravity.systemPrompt.append`, auto-approving only `call_mcp_tool` for the `hird` server since HIRD gates mesh calls itself; register the `agy` logo (`#1B9678`) and show scoped-only quota accounts in the rate-limit panel on desktop and Android.

## Reasoning

Extend HIRD and the agent mesh to Google Antigravity CLI over its documented ACP surface without hardcoding models or branching UI on provider kind.

## Docs

[04](../04-providers.md#backend-selection), [07](../07-ui.md#the-rate-limit-panel), [Harness surfaces](../research/harness-surfaces.md#antigravity-cli-agy-acp-verified-2026-12-14)
