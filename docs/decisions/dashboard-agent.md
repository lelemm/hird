# dashboard-agent

- **Status:** Proposed (the owner's three choices below are confirmed, 2026-12-18)
- **Section:** Dashboards

**Confirmed (owner, 2026-12-18).** (a) A new agent kind opened from **New ▸ Dashboard**: an
ordinary provider thread whose main view is a live dashboard instead of the chat; the chat
stays one toggle away. (b) The owner agent describes the dashboard in a declarative JSON spec
(fixed widgets over named, typed metrics) plus an isolated `html` widget for the rest; it is
drawn by a bundled HTML/JS renderer in CEF, coloured by the active theme. (c) Any agent of the
same project, on any machine, updates its metrics through new tools on the standard `hird`
MCP server; agents of other projects may too, after the user approves each one. (d) Settling
the owner thread stops publishing the dashboard. (e) Desktop first; Android later.

**Proposed.** The language, tools, limits, storage, protocol and view in
[19](../19-dashboards.md): dashboard id = owner thread address; Dashboard | Chat switch with
the composer under both; `dashboard_define` / `_list` / `_get` / `_update` /
`_request_access`; approval per thread, answered only by the user; updates attributed and rate
limited, never retried; `hirdd` journals spec and updates on the owner's target; renderer
served from a private scheme with no network.

## Reasoning

A declarative spec keeps every dashboard consistent with the theme and lets other agents
discover exactly which metrics they can feed (`dashboard_get`), which free HTML would not; the
`html` widget covers the rest without giving it any reach. A web renderer, rather than egui
widgets, is what the owner suggested and is the one renderer Android's WebView can reuse.
Same-project writes match the mesh's trust ("project" already scopes listing and spawning);
other projects cross a boundary the user should see, so it is an approval, like the browser
permission (P680).

## Docs

[19](../19-dashboards.md), [10](../10-agent-mesh.md#the-tools), [07](../07-ui.md), [threat model](../threat-model.md#dashboards-dashboard-agent)
