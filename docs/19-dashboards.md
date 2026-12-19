# 19 — Dashboards

A **dashboard thread** is an agent whose main view is a live dashboard instead of the chat. The
user tells it what they want to see; it designs the dashboard in a small declarative language;
other agents of the same project — on any machine — feed it values through new tools on the
standard `hird` MCP server. The chat stays one toggle away.

Status: ***Proposed*** ([dashboard-agent](decisions/dashboard-agent.md)). The owner asked for
the feature on 2026-12-18 and chose: a JSON spec plus an isolated `html` widget; writes by any
agent of the project, and by agents of other projects only after the user approves; desktop
first, Android later.

```
owner agent ── dashboard_define ──▶ hirdd (owner's target): spec + values, journaled
other agents ─ dashboard_update ──▶ their hirdd ──hub──▶ owner's hirdd   (same project: allowed;
             ─ dashboard_list/get ─┘                                        other project: on approval)
window ◀── hub/dashboard/* ── hub ◀── dashboard/changed ── owner's hirdd
   └─ CEF off-screen view: bundled renderer (HTML/JS/CSS, no build), theme as CSS variables
```

## The four parts

| Part | Who | How |
| --- | --- | --- |
| Visualization | the window | the bundled renderer draws the spec and values in place of the transcript |
| Design | the owner agent only | `dashboard_define` replaces the spec |
| Update | any agent of the project; others on approval | `dashboard_update` |
| Query | any agent | `dashboard_list`, `dashboard_get` |

## A dashboard thread

- **New ▸ Dashboard** (beside Thread and Project, [07](07-ui.md)) opens the new-thread composer
  with the dashboard surface chosen. Everything else — target, project, instance, model, mode —
  is chosen as for a thread. The menu row is enabled when some target advertises the
  `dashboards` feature and has an instance with the mesh tools.
- It is an ordinary provider conversation (invariant 2). Its record in `hirdd` carries
  `surface: "dashboard"`; nothing else about the thread differs. Forking a dashboard thread
  gives a dashboard thread with a copy of the spec and no values.
- Its mesh block ([10](10-agent-mesh.md#how-an-agent-knows)) adds one paragraph: it owns the
  dashboard shown to the user in place of the chat; it designs it with `dashboard_define`; it
  learns what to show from the user; it can ask other agents of the project (`send_message`)
  to feed metrics with `dashboard_update`, naming the dashboard id and the metric ids.
- The dashboard id is the owner thread's address (`<target>/<thread>`). One dashboard per
  dashboard thread.

### Published

A dashboard is **published** — listed by `dashboard_list`, readable by `dashboard_get`,
writable by `dashboard_update` — from its first `dashboard_define` while its thread is not
settled, archived or deleted. **Settling the thread unpublishes it** (owner's requirement):
the tools then answer `dashboard_unpublished`, the window keeps showing the last values,
frozen, with *Settled — no longer updated*. Reopening the thread (a user message,
[reopen-on-user-message](decisions/reopen-on-user-message.md)) publishes it again. Archiving
or deleting the thread removes the dashboard and its values.

## The view

- The thread's main area shows the dashboard; the header has a two-way switch **Dashboard |
  Chat**. The composer stays under both, so the user talks to the owner agent while watching.
  The choice is remembered per thread in the UI state; a new dashboard thread starts on
  **Chat** until the first `dashboard_define`, then switches to **Dashboard** once.
- Needs-you items (questions, approvals, access requests) show as a bar over the dashboard;
  pressing it switches to Chat at the item.
- Before the first define, the dashboard area says *No dashboard yet — tell the agent what you
  want to see.*
- Each widget shows on hover who last wrote its metric and when ("build-bot on arch, 2 min
  ago"). A metric not written for longer than its `staleAfter` is drawn muted.

### Rendering (desktop)

The renderer is a page bundled with the window — `index.html`, `dashboard.js`,
`dashboard.css`, no build step, no third-party code — drawn by an **isolated** CEF off-screen
browser, the same adapter as the [web preview](11-preview.md):

- It is served only from the private scheme `hird-dashboard://app/` (registered as a standard,
  secure scheme in every process of the browser host). The window hands the host the three
  files when it opens the view (`OpenDashboard`); they live in
  `crates/hird-preview/dashboard/`, with a standalone `test/fixture.html` for a plain browser.
  The request context has the deliberately unreachable proxy of isolated HTML tabs; the
  resource filter allows the renderer's own files, `about:srcdoc` frames and `data:` images,
  and nothing else (no network, no `file:`, no downloads). The page's own policy is
  `default-src 'none'` with its own scripts and styles; it keeps `'unsafe-inline'` only
  because a `srcdoc` frame inherits it and the `html` widget needs inline script there.
- The window pushes JSON into `window.hirdDashboard.receive(…)` with the browser's
  `ExecuteJavaScript` on the page's own main frame: `{ kind: "state", spec, values, rev,
  published, theme? }`, then `delta { rev, values }` (each changed metric's whole value,
  `null` removed), `theme`, `published`. The page sends back only `{ kind: "openChat" }`,
  `{ kind: "copy", text }` (≤ 256 KiB) and `{ kind: "size", height }` — its first `size` also
  says it has loaded — as console messages with a private prefix that the host accepts only
  from `dashboard.js` in the page's main frame (the `html` widget's frames log from
  `about:srcdoc`). It cannot call anything else. This is the voice call's channel rather than
  CEF's message router: the router would inject `cefQuery` into every renderer of the host,
  web preview tabs included.
- Markdown links open outside only after **Open in your browser?**, as in isolated HTML tabs.
- **Theme.** The window passes the active palette as CSS variables (`--hird-bg`,
  `--hird-surface`, `--hird-fg`, `--hird-muted`, `--hird-accent`, `--hird-border`,
  `--hird-ok`, `--hird-warn`, `--hird-error`, `--hird-info`, `--hird-font`,
  `--hird-font-size`, `--hird-mono`, `--hird-radius`) and the categorical series colours
  `--hird-series-1` … `--hird-series-8`. A theme change re-sends them; the page never picks a
  colour of its own.
- **Footprint** (invariant 7). The browser exists only while a dashboard is visible and is
  closed a few seconds after it is hidden. Deltas are coalesced to at most 10 pushes a second;
  the window repaints only when CEF hands it a new frame.
- Without a CEF adapter the area says so and offers **Open chat**; nothing else changes.

Android (WebView, same bundled renderer) is later.

## The language

The spec is a JSON object, at most 64 KiB, validated by `hirdd`; errors name the JSON path.

```json
{
  "title": "Release health",
  "description": "What ships today and what blocks it",
  "metrics": {
    "open_prs":   { "type": "number", "label": "Open PRs", "staleAfter": 3600 },
    "ci":         { "type": "status", "label": "CI on main" },
    "build_secs": { "type": "series", "label": "Build time", "unit": "s", "retain": 200,
                    "series": ["linux", "windows"] },
    "release":    { "type": "progress", "label": "0.2 checklist" },
    "blockers":   { "type": "table", "label": "Blockers", "key": "id",
                    "columns": [ { "id": "id", "label": "#" }, { "id": "what", "label": "What" },
                                 { "id": "owner", "label": "Owner" } ] },
    "log":        { "type": "list", "label": "Recent events", "retain": 50 },
    "notes":      { "type": "text", "label": "Notes", "format": "markdown" }
  },
  "layout": [
    { "title": "Now", "widgets": [
      { "type": "stat", "metric": "open_prs", "width": 3 },
      { "type": "status", "metric": "ci", "width": 3 },
      { "type": "progress", "metric": "release", "width": 6 } ] },
    { "widgets": [
      { "type": "chart", "kind": "line", "metric": "build_secs", "width": 8, "height": 2 },
      { "type": "list", "metric": "log", "width": 4, "height": 2 },
      { "type": "table", "metric": "blockers", "width": 12 },
      { "type": "markdown", "metric": "notes", "width": 12 },
      { "type": "html", "width": 12, "height": 2, "metrics": ["open_prs", "ci"],
        "html": "<div id=x></div><script>hird.onValues(v => x.textContent = v.open_prs)</script>" } ] }
  ]
}
```

### Metrics

Every metric has `type`, `label`, and optionally `description` (shown to agents by
`dashboard_get`, ≤ 500 characters), `unit`, `staleAfter` (seconds). At most 128 metrics; ids
match `[a-z][a-z0-9_]{0,47}`.

| Type | Value | Extra fields |
| --- | --- | --- |
| `number` | a finite number, or `null` | `min`, `max`, `decimals` |
| `text` | a string ≤ 4 KiB | `format`: `plain` (default) or `markdown` |
| `status` | `{ level, text? }`, `level` ∈ `ok` `warn` `error` `info` `unknown` | — |
| `progress` | `{ value, max }`, `0 ≤ value ≤ max` | — |
| `series` | points `{ t, v }` (one series) or `{ t, values: { <name>: number } }` | `series` (names; omitted = one unnamed series), `retain` (points kept, 1–2000, default 500) |
| `table` | rows: objects keyed by column id, cells string or number | `columns` (1–16 `{ id, label, align? }`), `key` (column id; needed for `upsert` and `remove`), at most 500 rows |
| `list` | items `{ text, level?, at? }` | `retain` (1–500, default 100; newest kept) |

`t` and `at` are Unix milliseconds; `hirdd` fills them with its clock when omitted.

### Layout

`layout` is a list of sections (`title?`, `widgets`). Widgets sit on a 12-column grid: `width`
1–12 (default 4), `height` 1–4 rows (default 1); a narrow view stacks them. At most 64
widgets. Every widget may have `title` (default: the metric's label).

| Widget | Shows | Metric types |
| --- | --- | --- |
| `stat` | big value with unit; with `trend: <series metric>` a sparkline | `number`, `text` |
| `status` | coloured dot, level and text | `status` |
| `progress` | bar and `value / max` | `progress`, `number` with `max` |
| `chart` | `kind`: `line`, `area` or `bar`, over time | `series` |
| `table` | sortable columns | `table` |
| `list` | newest first, coloured by level | `list` |
| `markdown` | `text` (static) or a `text` metric | `text` |
| `html` | the owner's own HTML (≤ 32 KiB), for what the rest cannot show | any listed in `metrics` |

### Further limits

`hirdd` also refuses a field that does not belong to the metric's or widget's type, and
holds labels and titles to 200 characters, units to 32, at most 32 sections, 16 series names
of up to 48 characters, table cells to 1 000 characters, list item text to 1 000, a status
text to 500 and a static `markdown` text to 16 KiB. A `table` `append` that repeats a key is
refused (use `upsert`).

### The `html` widget

Drawn in a sandboxed `<iframe srcdoc>` (`sandbox="allow-scripts"`, opaque origin) with the CSP
`default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:`.
It cannot reach the network, the parent page, other widgets or HIRD. The renderer injects the
theme variables and a tiny `hird` object: `hird.onValues(cb)` calls `cb` with the current
values of the listed metrics (same shapes as `dashboard_get`) on load and on each change;
`hird.theme` holds the variables. Only the dashboard's owner writes it; other agents can only
change values.

## The tools

On the standard `hird` MCP server ([10](10-agent-mesh.md#the-tools)), on every thread of a
target that advertises `dashboards`. Errors are ordinary tool errors with a code and a
sentence, written `code: sentence`: `not_a_dashboard`, `invalid_spec` and `invalid_update`
(naming the JSON path), `not_found`, `dashboard_unpublished`, `needs_approval`,
`rate_limited` (with the wait), `too_large` (the 8 MiB value budget), `invalid_params`. `dashboard_get` answers JSON.

| Tool | Arguments | Result |
| --- | --- | --- |
| `dashboard_define` | `spec` | Replaces the caller's own spec (only a dashboard thread; else `not_a_dashboard`). Values of metrics that keep their id and type are kept; the rest are dropped and named in the answer. Publishes the dashboard. |
| `dashboard_list` | `project?` (name), `all?` | Published dashboards: `id`, `title`, `description`, owner title, machine, project, metric count, `access` (`write`, `needsApproval`). Default: the caller's project on every machine; `project` another one; `all` every project. Without the hub, the caller's target only, and the answer says so. |
| `dashboard_get` | `dashboard`, `values?` (default false), `metrics?` (ids) | `title`, `description`, `access`, and each metric's id, type, label, unit, description and constraints; with `values`, each value with `updatedAt` and `updatedBy`. The layout is not returned: other agents feed metrics, they do not design. |
| `dashboard_update` | `dashboard`, `updates`: 1–64 of `{ metric, op, … }` | Applied atomically, all or none. `op`: `set` (`value`), `append` (`points` for series, `items` for lists, `rows` for tables), `upsert` (`rows`, by `key`), `remove` (`keys`, tables), `clear`. At most 256 KiB. Returns the revision. |
| `dashboard_request_access` | `dashboard`, `reason` (≤ 400 characters) | For a caller outside the dashboard's project. Raises a `dashboardAccess` request in the owner thread and returns at once: "Asked the user …; you will be told what they decide." |

### Who may write

- The owner thread and any thread of the **same project** (on any machine,
  [cross-machine-projects](decisions/cross-machine-projects.md)) write without asking. The
  project is the caller's ticket's, stamped by `hirdd`; an agent cannot claim another. On the
  owner's machine "same project" is the same registration. Across machines it is the
  repository identity each `hirdd` **recorded when the user created the project or changed
  its folder** — never the identity re-read from the checkout's git config, which an agent can
  change (`git remote set-url`). A project registered before identities were recorded matches
  only itself until the user changes its folder. A **worker** writes as the project of its
  orchestration's root (the thread a person started), recorded by `hirdd` when it was spawned
  and carried across machines with the spawn — never as the project it was spawned into. So
  an agent cannot gain write access by spawning a worker in another project's checkout or with
  `project:`: that worker asks like any outsider. A worker spawned before this was recorded is
  of no project.
- A thread of **another project**, or of none, gets `needs_approval` and must call
  `dashboard_request_access`. The request is journaled before anything else (invariant 8),
  shown in the owner thread as a needs-you item — *"build-bot" in project "infra" on devbox
  wants to update this dashboard: <reason>* — with **Allow** and **Deny**, and answered only
  by the user (invariant 13): no agent message, not even the owner's or a parent's, answers
  it. Allow grants that thread (not its project) until the dashboard is unpublished or the user
  revokes it from the dashboard's **Access** list. The caller is told the outcome as a notice
  from HIRD. A caller has at most one open request per dashboard; after **Deny** it cannot ask
  that dashboard again for 30 minutes (`rate_limited`, kept across restarts).
- Reading (`dashboard_list`, `dashboard_get`) is open to every agent of the mesh.

### Attribution and limits

- `hirdd` stamps every update with the caller's address (invariant 13); values carry
  `updatedBy` and `updatedAt`. The owner's transcript is not flooded: updates are not
  messages. The dashboard's **Activity** (in the view's menu) lists the last 200 updates —
  who, when, which metrics.
- Each caller may make 10 updates a second to one dashboard, bursting to 30; past that,
  `rate_limited` with the wait. HIRD never retries an update (invariant 10): an uncertain
  outcome is reported to the agent as such, with the revision to check.
- All the values of one dashboard together, serialized, are at most **8 MiB**; an update that
  would pass it is refused whole with `too_large`, naming the size. This keeps the watch
  snapshot, the compaction and the window's copy small.

## Storage and protocol

- `hirdd` on the owner's target keeps `<data>/dashboards/<thread>/`: `spec.json` (`{ spec,
  rev }`), an append-only `updates.jsonl` (one accepted batch per line, normalised — `t` and
  `at` filled — and stamped with the writer; written and synced before the tool answers),
  `values.json` (the compacted values, revision and **Activity**; the journal is compacted
  into it past 4 MiB — in the background: the journal is moved aside to
  `updates.compacting.jsonl` and replayed on load until `values.json` covers it — and at once
  on every define, so the journal only holds updates checked
  against the current spec) and `meta.json` (Settled, the **Access** grants, the last 512
  operation ids: an update with an id already applied answers its revision again). Nothing is
  lost while the host is away (invariant 8): agents on the owner's target keep updating;
  agents on other targets need the hub to reach it.
- A dashboard thread's first message carries the mesh block's dashboard paragraph as text for
  the harness only (as a schedule's forge data is); later sessions get it in the identity
  block. Neither shows in the transcript.
- Daemon methods (host → daemon): `dashboard/list` → `{ dashboards: [summary] }`,
  `dashboard/get { thread }` and `dashboard/watch { thread }` → snapshot,
  `dashboard/unwatch { thread }`, `dashboard/activity { thread }` → `{ entries }` (newest
  first), `dashboard/settled { thread, settled }`, and `dashboard/access/answer { opId,
  thread, caller, allow, requestId? }` — with `requestId` it answers that `dashboardAccess`
  request (as `request/respond` with `{ requestKind: "dashboardAccess", allow }` does);
  without one it revokes `caller`'s grant. Notification `dashboard/changed { thread, rev,
  published, summary?, spec?, values?, access? }`: the summary on every change (absent: the
  dashboard was removed); what changed only to a host that watches it, coalesced to at most
  10 a second. There is no `dashboard/update` daemon method: updates come from agents, through
  the tool or, from another target, the hub-routed `dashboardUpdate` mesh query, whose caller
  the hub checks belongs to the sending target and whose title, machine and project that
  target's `hirdd` stamps from the caller's ticket.
- Hub (attach protocol): `hub/dashboard/watch { target, thread }` → snapshot `{ spec, values,
  rev, published, access }`, then `hub/dashboard/delta { target, thread, rev, published,
  values, reset, access? }` (changed metrics only; sent when values, access or `published`
  changed) and `hub/dashboard/spec { target, thread, rev, spec }`; `hub/dashboard/unwatch`.
  The window watches only the dashboard it shows: a new watch replaces its old one, and a
  window that detaches stops watching. The hub sends `dashboard/watch` to the owner's target
  for each window watch and `dashboard/unwatch` when the last watcher leaves; a target
  offline or without the feature is answered with an error that says so. When the target
  reconnects the hub watches again and pushes the fresh snapshot to each watcher (`spec`, then
  a delta with `reset: true` and every value). A change of a dashboard nobody watches only
  updates the hub's index (invariant 7).
- The hub's index: `target → thread → summary`, filled by `dashboard/list` when a target with
  the feature connects, kept by `dashboard/changed`, dropped when the target disconnects.
  `dashboard_list` (`dashboardList`) is answered from it without asking any target: published
  dashboards only; with `all` every project, with `project` the projects of that name
  (case-folded), else the caller's own project (nothing when it has none). Same project: the
  same registration on the same target, or the same recorded repository identity; `write` is
  "same project as the caller". Targets offline or without the feature are named in
  `unreachable`. `dashboardGet`, `dashboardUpdate` and `dashboardRequestAccess` are routed to
  the owner's target (refused with `capability_missing` there if it lacks the feature); only
  `dashboardGet` has a deadline — the two state-changing ones are never re-sent (invariant 10).
- **Settled** is a hub-owned view flag `hirdd` never sees otherwise: the hub sends
  `dashboard/settled` for a dashboard's owner thread when the flag changes (any cause: the
  user, `settle_thread`, a reopening user message, auto settle) and, for every dashboard of a
  target (and every thread whose `surface` is `dashboard`), once when it connects. Each value
  is sent once per connection; `hirdd` keeps the last one while the hub is away.
- The `initialize` result advertises `dashboards` in `features`; the dialect folds an older
  daemon into a missing feature, and nothing about dashboards is shown for that target.

## Not here (yet)

Android; dashboards not owned by a thread; metrics that `hirdd` polls by itself (a command or
URL on a timer); alerts; exporting a dashboard.
