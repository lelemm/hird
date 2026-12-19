//! Dashboards (docs/19-dashboards.md, decision `dashboard-agent`, *Proposed*).
//!
//! A dashboard thread (`ThreadSummary.surface == dashboard`) owns one dashboard: a declarative
//! [`DashboardSpec`] it writes with `dashboard_define`, and metric values that agents of its
//! project feed with `dashboard_update`. `hirdd` on the owner's target validates and journals
//! both; the window draws them from a [`DashboardSnapshot`] and [`DashboardDelta`]s.
//!
//! The spec types are deliberately flat (a `type` plus optional fields): `hirdd` validates the
//! combination and names the JSON path of any error, and the renderer reads the same shapes.
//! A metric's value is plain JSON whose shape depends on the metric's type:
//!
//! | Metric type | `value` |
//! | --- | --- |
//! | `number` | a number or `null` |
//! | `text` | a string |
//! | `status` | `{ level, text? }` |
//! | `progress` | `{ value, max }` |
//! | `series` | points, oldest first: `{ t, v }` or `{ t, values: { <name>: number } }` |
//! | `table` | rows: objects keyed by column id |
//! | `list` | items, oldest first: `{ text, level?, at }` |

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Address, OpId, ProjectIconRepoIdentity, ProjectId, RequestId, TargetId, ThreadId};
use crate::macros::open_enum;

open_enum! {
    /// What a thread's main view is.
    pub enum ThreadSurface fallback Other {
        /// A live dashboard, the chat one toggle away (docs/19-dashboards.md).
        Dashboard = "dashboard",
    }
}

open_enum! {
    /// A metric's type.
    pub enum DashboardMetricType fallback Other {
        /// A finite number, or `null`.
        Number = "number",
        /// A string (≤ 4 KiB).
        Text = "text",
        /// `{ level, text? }`.
        Status = "status",
        /// `{ value, max }`.
        Progress = "progress",
        /// Points over time.
        Series = "series",
        /// Rows keyed by column id.
        Table = "table",
        /// Items, newest kept.
        List = "list",
    }
}

open_enum! {
    /// A widget's type.
    pub enum DashboardWidgetType fallback Other {
        /// A big value with its unit; with `trend`, a sparkline.
        Stat = "stat",
        /// A coloured dot, level and text.
        Status = "status",
        /// A bar and `value / max`.
        Progress = "progress",
        /// A series over time (`kind`).
        Chart = "chart",
        /// Sortable columns.
        Table = "table",
        /// Newest first, coloured by level.
        List = "list",
        /// Static `text` or a `text` metric, as Markdown.
        Markdown = "markdown",
        /// The owner's own HTML in a sandboxed frame.
        Html = "html",
    }
}

open_enum! {
    /// How a `chart` draws its series.
    pub enum DashboardChartKind fallback Other {
        /// Lines.
        Line = "line",
        /// Filled areas.
        Area = "area",
        /// Bars.
        Bar = "bar",
    }
}

open_enum! {
    /// A `status` level, or a `list` item's.
    pub enum DashboardLevel fallback Other {
        /// Good.
        Ok = "ok",
        /// Needs a look.
        Warn = "warn",
        /// Broken.
        Error = "error",
        /// For information.
        Info = "info",
        /// Not known.
        Unknown = "unknown",
    }
}

open_enum! {
    /// How a `text` metric is drawn.
    pub enum DashboardTextFormat fallback Other {
        /// As text (the default).
        Plain = "plain",
        /// As Markdown, without raw HTML.
        Markdown = "markdown",
    }
}

open_enum! {
    /// A table column's alignment.
    pub enum DashboardAlign fallback Other {
        /// Left (the default).
        Left = "left",
        /// Centred.
        Center = "center",
        /// Right.
        Right = "right",
    }
}

/// One column of a `table` metric.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardColumn {
    /// The cell key in each row (`[a-z][a-z0-9_]{0,47}`).
    pub id: String,
    /// The header.
    pub label: String,
    /// Alignment; left when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<DashboardAlign>,
}

/// One metric of a spec. Which optional fields apply depends on `type` (docs/19-dashboards.md#metrics).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardMetric {
    /// The metric's type.
    #[serde(rename = "type")]
    pub kind: DashboardMetricType,
    /// The label shown with it.
    pub label: String,
    /// What it means, for agents that feed it (≤ 500 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unit shown after the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Seconds after which an unwritten value is drawn muted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_after: Option<u64>,
    /// `number`: lower bound (for display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// `number`: upper bound; lets a `progress` widget draw a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// `number`: decimals shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    /// `text`: plain (default) or Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<DashboardTextFormat>,
    /// `series`: the names of the series; absent = one unnamed series (points `{ t, v }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<String>>,
    /// `series` (1–2000, default 500) and `list` (1–500, default 100): how many are kept,
    /// newest kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain: Option<u32>,
    /// `table`: 1–16 columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<DashboardColumn>>,
    /// `table`: the key column, needed for `upsert` and `remove`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// One widget of a section. Which optional fields apply depends on `type` (docs/19-dashboards.md#layout).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardWidget {
    /// The widget's type.
    #[serde(rename = "type")]
    pub widget: DashboardWidgetType,
    /// The metric it shows (every widget but `html`, and `markdown` with static `text`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    /// `html`: the metrics its page receives through `hird.onValues`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Vec<String>>,
    /// Title; the metric's label when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Columns of the 12-column grid, 1–12 (default 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u8>,
    /// Rows, 1–4 (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u8>,
    /// `chart`: line, area or bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DashboardChartKind>,
    /// `stat`: a `series` metric drawn as a sparkline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trend: Option<String>,
    /// `markdown`: static text, instead of a metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `html`: the page (≤ 32 KiB), drawn in a sandboxed frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

/// A section of the layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSection {
    /// Heading; none when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its widgets, in order.
    pub widgets: Vec<DashboardWidget>,
}

/// A dashboard's design, as its owner wrote it with `dashboard_define` (≤ 64 KiB).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSpec {
    /// Title.
    pub title: String,
    /// One line about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Metric id (`[a-z][a-z0-9_]{0,47}`) → metric. At most 128.
    pub metrics: BTreeMap<String, DashboardMetric>,
    /// Sections, in order. At most 64 widgets in all.
    pub layout: Vec<DashboardSection>,
}

/// A metric's current value and who wrote it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardMetricValue {
    /// The value; its shape depends on the metric's type (see the module docs).
    pub value: Value,
    /// When it was last written, Unix milliseconds (`hirdd`'s clock).
    pub updated_at: i64,
    /// Who last wrote it, stamped by `hirdd` from the caller's ticket.
    pub updated_by: Address,
    /// That writer, readable: `"build-bot" on arch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by_label: Option<String>,
}

/// A thread of another project the user allowed to write to a dashboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardGrant {
    /// The allowed thread.
    pub caller: Address,
    /// Readable: `"build-bot" on devbox`.
    pub label: String,
    /// Its project's name, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// When the user allowed it, Unix milliseconds.
    pub granted_at: i64,
}

/// The project a dashboard or a caller belongs to, for the same-project rule: two are the same
/// project when they are the same registration on the same target, or, across targets, when
/// their recorded repository identities are equal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardProject {
    /// The target of the registration.
    pub target: TargetId,
    /// The registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ProjectId>,
    /// Its name.
    pub name: String,
    /// Its repository identity as recorded when the user added the project or changed its
    /// folder (never re-read from git later), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ProjectIconRepoIdentity>,
}

/// One dashboard, as listed (`dashboard/list`, `dashboard_list`, `dashboard/changed`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSummary {
    /// The dashboard's id: its owner thread's address.
    pub id: Address,
    /// The owner thread.
    pub thread: ThreadId,
    /// The spec's title.
    pub title: String,
    /// The spec's description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The owner thread's title.
    pub owner_title: String,
    /// The owner thread's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<DashboardProject>,
    /// How many metrics the spec has.
    pub metric_count: u32,
    /// Listed and writable: defined, and the owner is not settled.
    pub published: bool,
    /// The revision.
    pub rev: u64,
}

/// The whole of a dashboard, for a window that starts watching it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    /// The owner thread.
    pub thread: ThreadId,
    /// The spec; absent before the first `dashboard_define`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<DashboardSpec>,
    /// Metric id → value. A metric never written is absent.
    #[serde(default)]
    pub values: BTreeMap<String, DashboardMetricValue>,
    /// The revision: grows by one with each accepted define or update.
    pub rev: u64,
    /// Whether it is published. A settled owner's dashboard is shown frozen.
    pub published: bool,
    /// Threads of other projects the user allowed (the **Access** list).
    #[serde(default)]
    pub access: Vec<DashboardGrant>,
}

/// One update operation (`dashboard_update`'s `updates[]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardUpdate {
    /// The metric.
    pub metric: String,
    /// `set`, `append`, `upsert`, `remove` or `clear`.
    pub op: DashboardOp,
    /// `set`: the new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// `append` to a `series`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<Value>>,
    /// `append` to a `list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Value>>,
    /// `append` or `upsert` to a `table`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Value>>,
    /// `remove` from a `table`: key cell values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<Value>>,
}

open_enum! {
    /// What an update does to a metric.
    pub enum DashboardOp fallback Other {
        /// Replace the value.
        Set = "set",
        /// Add points, items or rows.
        Append = "append",
        /// Replace or add table rows by key.
        Upsert = "upsert",
        /// Remove table rows by key.
        Remove = "remove",
        /// Forget the value.
        Clear = "clear",
    }
}

/// One accepted update, for the dashboard's **Activity**.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardActivityEntry {
    /// The revision it made.
    pub rev: u64,
    /// When, Unix milliseconds.
    pub at: i64,
    /// Who.
    pub by: Address,
    /// Who, readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_label: Option<String>,
    /// The metrics it changed.
    pub metrics: Vec<String>,
    /// A define, not an update.
    #[serde(default)]
    pub define: bool,
}

/// "An agent of another project wants to update this dashboard" (`dashboard_request_access`):
/// raised by `hirdd` in the owner thread, answered only by the user from a client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAccessRequest {
    /// The thread that asks.
    pub caller: Address,
    /// Its title.
    pub caller_title: String,
    /// Its machine's name.
    pub machine: String,
    /// Its project's name, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Why, in the agent's words (≤ 400 characters).
    pub reason: String,
}

/// The answer to a `dashboardAccess` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAccessAnswer {
    /// Whether the user allowed it.
    pub allow: bool,
}

// ── Daemon methods (host → hirdd on the owner's target) ─────────────────────────────────────

/// `dashboard/list`: every dashboard of the target, published or not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardListParams {}

/// `dashboard/list` result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardListResult {
    /// The dashboards.
    pub dashboards: Vec<DashboardSummary>,
}

/// `dashboard/get`, `dashboard/watch`, `dashboard/unwatch`, `dashboard/activity`: one dashboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardThreadParams {
    /// The owner thread.
    pub thread: ThreadId,
}

/// `dashboard/activity` result: the last 200 accepted updates, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardActivityResult {
    /// The entries.
    pub entries: Vec<DashboardActivityEntry>,
}

/// `dashboard/access/answer`: the user's change to a dashboard's **Access** list. Pending
/// `dashboardAccess` requests are answered with `request/respond`; this revokes a grant
/// (`allow: false`) or grants a thread directly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardAccessAnswerParams {
    /// Operation id.
    pub op_id: OpId,
    /// The owner thread.
    pub thread: ThreadId,
    /// The thread allowed or revoked.
    pub caller: Address,
    /// Allow, or revoke.
    pub allow: bool,
    /// The pending request this answers, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<RequestId>,
}

/// `dashboard/settled` (hub → hirdd): the owner thread's hub-owned **Settled** flag, sent when it
/// changes (settle, unsettle, reopen on a user message, auto settle) and, for every dashboard
/// of the target, when the target connects. A settled owner's dashboard is unpublished; `hirdd`
/// keeps the last value it was told while the hub is away.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSettledParams {
    /// The owner thread.
    pub thread: ThreadId,
    /// Whether it is settled now.
    pub settled: bool,
}

/// `dashboard/changed` (hirdd → host): a dashboard changed. Every change carries `summary`
/// (absent once the dashboard was removed). For a dashboard the host watches
/// (`dashboard/watch`), it also carries what changed — `spec` after a define, `values` of the
/// changed metrics (`null`: the value was cleared or dropped), `access` when the list changed —
/// coalesced to at most 10 a second.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardChangedParams {
    /// The owner thread.
    pub thread: ThreadId,
    /// The revision now.
    pub rev: u64,
    /// Whether it is published now.
    pub published: bool,
    /// The dashboard as listed; absent: removed (the thread was archived or deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<DashboardSummary>,
    /// Watched only: the new spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<DashboardSpec>,
    /// Watched only: changed metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, Option<DashboardMetricValue>>>,
    /// Watched only: the **Access** list, when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Vec<DashboardGrant>>,
}

// ── Mesh queries (hub-routed `mesh/query`) ──────────────────────────────────────────────────

/// Who calls a dashboard tool from another target, stamped by the caller's `hirdd` from its
/// ticket (the hub has checked that the caller is a thread of that target).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardCaller {
    /// The caller's title.
    pub title: String,
    /// Its machine's name.
    pub machine: String,
    /// Its project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<DashboardProject>,
}

/// `dashboardList` (answered by the hub from the dashboards its targets announced).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardListQuery {
    /// The caller.
    pub caller: DashboardCaller,
    /// Another project, by name; the caller's own when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Every project.
    #[serde(default)]
    pub all: bool,
}

/// One dashboard in a `dashboardList` reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardListed {
    /// As listed.
    pub summary: DashboardSummary,
    /// The owner's machine name.
    pub machine: String,
    /// The caller may write without asking (same project, or allowed).
    pub write: bool,
}

/// `dashboardList` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardListReply {
    /// Published dashboards.
    pub dashboards: Vec<DashboardListed>,
    /// Machines that could not be asked (offline, or a `hirdd` without dashboards).
    #[serde(default)]
    pub unreachable: Vec<String>,
}

/// `dashboardGet` (routed to the owner's target): the tool's arguments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardGetQuery {
    /// The dashboard (owner thread address).
    pub dashboard: Address,
    /// The caller.
    pub caller: DashboardCaller,
    /// Include values.
    #[serde(default)]
    pub values: bool,
    /// Only these metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Vec<String>>,
}

/// `dashboardUpdate` (routed to the owner's target).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardUpdateQuery {
    /// The dashboard (owner thread address).
    pub dashboard: Address,
    /// The caller.
    pub caller: DashboardCaller,
    /// 1–64 operations, applied atomically.
    pub updates: Vec<DashboardUpdate>,
    /// The tool call's operation id: the same id is applied once.
    pub op_id: OpId,
}

/// `dashboardRequestAccess` (routed to the owner's target).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRequestAccessQuery {
    /// The dashboard (owner thread address).
    pub dashboard: Address,
    /// The caller.
    pub caller: DashboardCaller,
    /// Why (≤ 400 characters).
    pub reason: String,
}

/// The owner target's answer to `dashboardGet`, `dashboardUpdate` and `dashboardRequestAccess`:
/// the tool's text, or a tool error with its code (`dashboard_unpublished`, `needs_approval`,
/// `rate_limited`, `invalid_update`, `not_found`, …).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardToolReply {
    /// What the agent reads.
    pub text: String,
    /// The error code, for a refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The revision after an update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
}

// ── Attach protocol (window ⇄ hub) ──────────────────────────────────────────────────────────

/// `hub/dashboard/watch` and `hub/dashboard/unwatch`: the one dashboard the window shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HubDashboardWatchParams {
    /// The owner's target.
    pub target: TargetId,
    /// The owner thread.
    pub thread: ThreadId,
}

/// `hub/dashboard/delta` (hub → window): changed metrics of the watched dashboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HubDashboardDelta {
    /// The owner's target.
    pub target: TargetId,
    /// The owner thread.
    pub thread: ThreadId,
    /// The revision now.
    pub rev: u64,
    /// Whether it is published now.
    pub published: bool,
    /// Changed metrics: each the metric's whole new value; `null`: cleared or dropped.
    #[serde(default)]
    pub values: BTreeMap<String, Option<DashboardMetricValue>>,
    /// `values` is the whole set: drop every value not in it (after the owner's target
    /// reconnected and the hub watched it again).
    #[serde(default)]
    pub reset: bool,
    /// The **Access** list, when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Vec<DashboardGrant>>,
}

/// `hub/dashboard/spec` (hub → window): the watched dashboard's owner redefined it. Values of
/// metrics the define dropped follow as `null` in the same change's delta.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HubDashboardSpec {
    /// The owner's target.
    pub target: TargetId,
    /// The owner thread.
    pub thread: ThreadId,
    /// The revision now.
    pub rev: u64,
    /// The new spec.
    pub spec: DashboardSpec,
}
