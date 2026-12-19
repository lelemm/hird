// The dashboard language (docs/19-dashboards.md#the-language): validating a spec, and applying
// a batch of updates to its values. Pure: no I/O, no clock of its own. Every error names the
// JSON path it is about, so an agent can fix its spec or its update.

import type {
  DashboardMetric, DashboardMetricValue, DashboardSpec, DashboardUpdate, DashboardWidget,
} from "../protocol/generated/types.js";

/** A refusal an agent reads: a code and a sentence. */
export class DashboardError extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
  }
}

export const SPEC_MAX_BYTES = 64 * 1024;
export const UPDATE_MAX_BYTES = 256 * 1024;
export const UPDATES_MAX = 64;
export const METRICS_MAX = 128;
export const WIDGETS_MAX = 64;
export const SECTIONS_MAX = 32;
export const HTML_MAX_BYTES = 32 * 1024;
export const TEXT_MAX_BYTES = 4 * 1024;
export const TABLE_ROWS_MAX = 500;
/**
 * All the values of one dashboard together, serialized (docs/19, Attribution and limits): keeps
 * its snapshot, its compaction and the window's copy small whatever the agents write.
 */
export const VALUES_MAX_BYTES = 8 * 1024 * 1024;
export const SERIES_RETAIN = { min: 1, max: 2000, default: 500 };
export const LIST_RETAIN = { min: 1, max: 500, default: 100 };
const ID = /^[a-z][a-z0-9_]{0,47}$/;
const LABEL_MAX = 200;
const DESCRIPTION_MAX = 500;
const UNIT_MAX = 32;
const SERIES_NAMES_MAX = 16;
const COLUMNS_MAX = 16;
const CELL_MAX = 1000;
const ITEM_TEXT_MAX = 1000;
const STATUS_TEXT_MAX = 500;
const STATIC_TEXT_MAX = 16 * 1024;
const LEVELS = ["ok", "warn", "error", "info", "unknown"];
const METRIC_TYPES = ["number", "text", "status", "progress", "series", "table", "list"] as const;
const WIDGET_TYPES = ["stat", "status", "progress", "chart", "table", "list", "markdown", "html"] as const;
/** Ten years: longer is a mistake. */
const STALE_MAX = 10 * 365 * 24 * 3600;

const COMMON_METRIC = ["type", "label", "description", "unit", "staleAfter"];
const METRIC_FIELDS: Record<string, string[]> = {
  number: [...COMMON_METRIC, "min", "max", "decimals"],
  text: [...COMMON_METRIC, "format"],
  status: COMMON_METRIC,
  progress: COMMON_METRIC,
  series: [...COMMON_METRIC, "series", "retain"],
  table: [...COMMON_METRIC, "columns", "key"],
  list: [...COMMON_METRIC, "retain"],
};
const COMMON_WIDGET = ["type", "title", "width", "height"];
const WIDGET_FIELDS: Record<string, string[]> = {
  stat: [...COMMON_WIDGET, "metric", "trend"],
  status: [...COMMON_WIDGET, "metric"],
  progress: [...COMMON_WIDGET, "metric"],
  chart: [...COMMON_WIDGET, "metric", "kind"],
  table: [...COMMON_WIDGET, "metric"],
  list: [...COMMON_WIDGET, "metric"],
  markdown: [...COMMON_WIDGET, "metric", "text"],
  html: [...COMMON_WIDGET, "html", "metrics"],
};
/** Which metric types each widget shows. */
const WIDGET_METRICS: Record<string, string[]> = {
  stat: ["number", "text"],
  status: ["status"],
  progress: ["progress", "number"],
  chart: ["series"],
  table: ["table"],
  list: ["list"],
  markdown: ["text"],
};

const bytes = (s: string) => Buffer.byteLength(s, "utf8");
const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const int = (v: unknown, min: number, max: number) => Number.isInteger(v) && (v as number) >= min && (v as number) <= max;

function bad(path: string, message: string): never {
  throw new DashboardError("invalid_spec", `${path}: ${message}`);
}

function onlyFields(o: Record<string, unknown>, allowed: string[], path: string, what: string): void {
  for (const k of Object.keys(o)) if (!allowed.includes(k)) bad(`${path}.${k}`, `is not a field of ${what} (allowed: ${allowed.join(", ")})`);
}

function text(o: Record<string, unknown>, key: string, path: string, max: number, required = false): string | undefined {
  const v = o[key];
  if (v === undefined && !required) return undefined;
  if (typeof v !== "string" || (required && !v.trim())) bad(`${path}.${key}`, required ? "must be a non-empty string" : "must be a string");
  if (v.length > max) bad(`${path}.${key}`, `is longer than ${max} characters`);
  return v;
}

function validateMetric(id: string, raw: unknown, path: string): DashboardMetric {
  if (!ID.test(id)) bad(path, "metric ids match [a-z][a-z0-9_]{0,47}");
  if (!isObject(raw)) bad(path, "must be an object");
  const type = raw.type;
  if (typeof type !== "string" || !(METRIC_TYPES as readonly string[]).includes(type)) bad(`${path}.type`, `must be one of ${METRIC_TYPES.join(", ")}`);
  onlyFields(raw, METRIC_FIELDS[type]!, path, `a ${type} metric`);
  const m: DashboardMetric = { type: type as DashboardMetric["type"], label: text(raw, "label", path, LABEL_MAX, true)! };
  const description = text(raw, "description", path, DESCRIPTION_MAX);
  if (description !== undefined) m.description = description;
  const unit = text(raw, "unit", path, UNIT_MAX);
  if (unit !== undefined) m.unit = unit;
  if (raw.staleAfter !== undefined) {
    if (!int(raw.staleAfter, 1, STALE_MAX)) bad(`${path}.staleAfter`, "must be a whole number of seconds, at least 1");
    m.staleAfter = raw.staleAfter as number;
  }
  switch (type) {
    case "number":
      for (const k of ["min", "max"] as const) {
        if (raw[k] !== undefined) {
          if (!finite(raw[k])) bad(`${path}.${k}`, "must be a finite number");
          m[k] = raw[k] as number;
        }
      }
      if (m.min != null && m.max != null && m.min > m.max) bad(`${path}.min`, "must not be greater than max");
      if (raw.decimals !== undefined) {
        if (!int(raw.decimals, 0, 10)) bad(`${path}.decimals`, "must be a whole number from 0 to 10");
        m.decimals = raw.decimals as number;
      }
      break;
    case "text":
      if (raw.format !== undefined) {
        if (raw.format !== "plain" && raw.format !== "markdown") bad(`${path}.format`, "must be plain or markdown");
        m.format = raw.format;
      }
      break;
    case "series":
      if (raw.series !== undefined) {
        const names = raw.series;
        if (!Array.isArray(names) || names.length < 1 || names.length > SERIES_NAMES_MAX) bad(`${path}.series`, `must list 1 to ${SERIES_NAMES_MAX} names`);
        names.forEach((n, i) => {
          if (typeof n !== "string" || !n.trim() || n.length > 48) bad(`${path}.series[${i}]`, "must be a name of 1 to 48 characters");
        });
        if (new Set(names).size !== names.length) bad(`${path}.series`, "names must be unique");
        m.series = names as string[];
      }
      m.retain = retain(raw.retain, SERIES_RETAIN, `${path}.retain`);
      break;
    case "list":
      m.retain = retain(raw.retain, LIST_RETAIN, `${path}.retain`);
      break;
    case "table": {
      const cols = raw.columns;
      if (!Array.isArray(cols) || cols.length < 1 || cols.length > COLUMNS_MAX) bad(`${path}.columns`, `must list 1 to ${COLUMNS_MAX} columns`);
      m.columns = cols.map((c, i) => {
        const cp = `${path}.columns[${i}]`;
        if (!isObject(c)) bad(cp, "must be an object");
        onlyFields(c, ["id", "label", "align"], cp, "a column");
        if (typeof c.id !== "string" || !ID.test(c.id)) bad(`${cp}.id`, "column ids match [a-z][a-z0-9_]{0,47}");
        const col: NonNullable<DashboardMetric["columns"]>[number] = { id: c.id, label: text(c, "label", cp, LABEL_MAX, true)! };
        if (c.align !== undefined) {
          if (c.align !== "left" && c.align !== "center" && c.align !== "right") bad(`${cp}.align`, "must be left, center or right");
          col.align = c.align;
        }
        return col;
      });
      if (new Set(m.columns.map((c) => c.id)).size !== m.columns.length) bad(`${path}.columns`, "column ids must be unique");
      if (raw.key !== undefined) {
        if (typeof raw.key !== "string" || !m.columns.some((c) => c.id === raw.key)) bad(`${path}.key`, "must be one of the column ids");
        m.key = raw.key;
      }
      break;
    }
  }
  return m;
}

function retain(v: unknown, r: { min: number; max: number; default: number }, path: string): number {
  if (v === undefined) return r.default;
  if (!int(v, r.min, r.max)) bad(path, `must be a whole number from ${r.min} to ${r.max}`);
  return v as number;
}

function validateWidget(raw: unknown, path: string, metrics: Record<string, DashboardMetric>): DashboardWidget {
  if (!isObject(raw)) bad(path, "must be an object");
  const type = raw.type;
  if (typeof type !== "string" || !(WIDGET_TYPES as readonly string[]).includes(type)) bad(`${path}.type`, `must be one of ${WIDGET_TYPES.join(", ")}`);
  onlyFields(raw, WIDGET_FIELDS[type]!, path, `a ${type} widget`);
  const w: DashboardWidget = { type: type as DashboardWidget["type"] };
  const title = text(raw, "title", path, LABEL_MAX);
  if (title !== undefined) w.title = title;
  if (raw.width !== undefined) {
    if (!int(raw.width, 1, 12)) bad(`${path}.width`, "must be a whole number from 1 to 12");
    w.width = raw.width as number;
  }
  if (raw.height !== undefined) {
    if (!int(raw.height, 1, 4)) bad(`${path}.height`, "must be a whole number from 1 to 4");
    w.height = raw.height as number;
  }
  const metricOf = (key: string, kinds: string[], required: boolean): string | undefined => {
    const id = raw[key];
    if (id === undefined) {
      if (required) bad(`${path}.${key}`, "is required");
      return undefined;
    }
    if (typeof id !== "string" || !metrics[id]) bad(`${path}.${key}`, `names no metric of this spec (${JSON.stringify(id)})`);
    if (!kinds.includes(metrics[id]!.type)) bad(`${path}.${key}`, `a ${type} widget shows ${kinds.join(" or ")} metrics, not ${metrics[id]!.type}`);
    return id;
  };
  switch (type) {
    case "markdown": {
      const hasText = raw.text !== undefined;
      if (hasText === (raw.metric !== undefined)) bad(path, "a markdown widget has either text or a text metric");
      if (hasText) w.text = text(raw, "text", path, STATIC_TEXT_MAX)!;
      else w.metric = metricOf("metric", ["text"], true);
      break;
    }
    case "html": {
      if (typeof raw.html !== "string" || !raw.html) bad(`${path}.html`, "must be a non-empty string");
      if (bytes(raw.html) > HTML_MAX_BYTES) bad(`${path}.html`, `is larger than ${HTML_MAX_BYTES / 1024} KiB`);
      w.html = raw.html;
      if (raw.metrics !== undefined) {
        if (!Array.isArray(raw.metrics)) bad(`${path}.metrics`, "must be a list of metric ids");
        raw.metrics.forEach((id, i) => {
          if (typeof id !== "string" || !metrics[id]) bad(`${path}.metrics[${i}]`, `names no metric of this spec (${JSON.stringify(id)})`);
        });
        w.metrics = [...new Set(raw.metrics as string[])];
      }
      break;
    }
    case "progress": {
      const id = metricOf("metric", WIDGET_METRICS.progress!, true)!;
      if (metrics[id]!.type === "number" && metrics[id]!.max === undefined) bad(`${path}.metric`, "a progress widget over a number metric needs that metric's max");
      w.metric = id;
      break;
    }
    case "chart":
      w.metric = metricOf("metric", WIDGET_METRICS.chart!, true);
      if (raw.kind !== undefined) {
        if (raw.kind !== "line" && raw.kind !== "area" && raw.kind !== "bar") bad(`${path}.kind`, "must be line, area or bar");
        w.kind = raw.kind;
      }
      break;
    case "stat":
      w.metric = metricOf("metric", WIDGET_METRICS.stat!, true);
      if (raw.trend !== undefined) w.trend = metricOf("trend", ["series"], true);
      break;
    default:
      w.metric = metricOf("metric", WIDGET_METRICS[type]!, true);
  }
  return w;
}

/** Validates an agent's spec, with the defaults (`retain`) filled in. */
export function validateSpec(raw: unknown): DashboardSpec {
  if (!isObject(raw)) bad("spec", "must be an object");
  const size = bytes(JSON.stringify(raw));
  if (size > SPEC_MAX_BYTES) bad("spec", `is ${Math.ceil(size / 1024)} KiB; at most ${SPEC_MAX_BYTES / 1024} KiB`);
  onlyFields(raw, ["title", "description", "metrics", "layout"], "spec", "a spec");
  const spec: DashboardSpec = { title: text(raw, "title", "spec", LABEL_MAX, true)!, metrics: {}, layout: [] };
  const description = text(raw, "description", "spec", DESCRIPTION_MAX);
  if (description !== undefined) spec.description = description;
  if (!isObject(raw.metrics)) bad("spec.metrics", "must be an object of metric id → metric");
  const ids = Object.keys(raw.metrics);
  if (ids.length > METRICS_MAX) bad("spec.metrics", `has ${ids.length} metrics; at most ${METRICS_MAX}`);
  for (const id of ids) spec.metrics[id] = validateMetric(id, raw.metrics[id], `spec.metrics.${id}`);
  if (!Array.isArray(raw.layout)) bad("spec.layout", "must be a list of sections");
  if (raw.layout.length > SECTIONS_MAX) bad("spec.layout", `has ${raw.layout.length} sections; at most ${SECTIONS_MAX}`);
  let widgets = 0;
  raw.layout.forEach((s, i) => {
    const sp = `spec.layout[${i}]`;
    if (!isObject(s)) bad(sp, "must be an object");
    onlyFields(s, ["title", "widgets"], sp, "a section");
    if (!Array.isArray(s.widgets)) bad(`${sp}.widgets`, "must be a list of widgets");
    widgets += s.widgets.length;
    if (widgets > WIDGETS_MAX) bad(`${sp}.widgets`, `the layout has more than ${WIDGETS_MAX} widgets`);
    const section: DashboardSpec["layout"][number] = { widgets: s.widgets.map((w, j) => validateWidget(w, `${sp}.widgets[${j}]`, spec.metrics)) };
    const title = text(s, "title", sp, LABEL_MAX);
    if (title !== undefined) section.title = title;
    spec.layout.push(section);
  });
  return spec;
}

// ── Values ─────────────────────────────────────────────────────────────────────────────

function wrong(path: string, message: string): never {
  throw new DashboardError("invalid_update", `${path}: ${message}`);
}

/** A series point, with `t` filled. */
function point(m: DashboardMetric, raw: unknown, path: string, now: number): Record<string, unknown> {
  if (!isObject(raw)) wrong(path, "a point is an object");
  const t = raw.t ?? now;
  if (!Number.isSafeInteger(t) || (t as number) < 0) wrong(`${path}.t`, "must be Unix milliseconds");
  if (m.series) {
    if (Object.keys(raw).some((k) => k !== "t" && k !== "values")) wrong(path, `a point of a named series is { t?, values: { ${m.series.join(", ")} } }`);
    if (!isObject(raw.values)) wrong(`${path}.values`, "must be an object of series name → number");
    for (const [name, v] of Object.entries(raw.values)) {
      if (!m.series.includes(name)) wrong(`${path}.values.${name}`, `is not a series of this metric (${m.series.join(", ")})`);
      if (!finite(v)) wrong(`${path}.values.${name}`, "must be a finite number");
    }
    return { t, values: { ...raw.values } };
  }
  if (Object.keys(raw).some((k) => k !== "t" && k !== "v")) wrong(path, "a point is { t?, v }");
  if (!finite(raw.v)) wrong(`${path}.v`, "must be a finite number");
  return { t, v: raw.v };
}

function item(raw: unknown, path: string, now: number): Record<string, unknown> {
  if (!isObject(raw)) wrong(path, "an item is { text, level?, at? }");
  if (Object.keys(raw).some((k) => !["text", "level", "at"].includes(k))) wrong(path, "an item is { text, level?, at? }");
  if (typeof raw.text !== "string" || !raw.text) wrong(`${path}.text`, "must be a non-empty string");
  if (raw.text.length > ITEM_TEXT_MAX) wrong(`${path}.text`, `is longer than ${ITEM_TEXT_MAX} characters`);
  if (raw.level !== undefined && !LEVELS.includes(raw.level as string)) wrong(`${path}.level`, `must be one of ${LEVELS.join(", ")}`);
  const at = raw.at ?? now;
  if (!Number.isSafeInteger(at) || (at as number) < 0) wrong(`${path}.at`, "must be Unix milliseconds");
  return { text: raw.text, ...(raw.level !== undefined ? { level: raw.level } : {}), at };
}

function row(m: DashboardMetric, raw: unknown, path: string): Record<string, unknown> {
  if (!isObject(raw)) wrong(path, "a row is an object of column id → cell");
  const cols = m.columns ?? [];
  for (const [k, v] of Object.entries(raw)) {
    if (!cols.some((c) => c.id === k)) wrong(`${path}.${k}`, `is not a column (${cols.map((c) => c.id).join(", ")})`);
    if (!(typeof v === "string" && v.length <= CELL_MAX) && !finite(v)) wrong(`${path}.${k}`, `a cell is a string (≤ ${CELL_MAX} characters) or a number`);
  }
  if (m.key && (raw[m.key] === undefined)) wrong(`${path}.${m.key}`, "the key column is required");
  return { ...raw };
}

const keyOf = (v: unknown) => typeof v === "number" ? `n:${v}` : `s:${String(v)}`;

/** A whole value of `m`, as `set` gives it (also used to check kept values after a define). */
function wholeValue(m: DashboardMetric, v: unknown, path: string, now: number): unknown {
  switch (m.type) {
    case "number":
      if (v !== null && !finite(v)) wrong(path, "a number metric takes a finite number or null");
      return v;
    case "text":
      if (typeof v !== "string") wrong(path, "a text metric takes a string");
      if (bytes(v) > TEXT_MAX_BYTES) wrong(path, `is larger than ${TEXT_MAX_BYTES / 1024} KiB`);
      return v;
    case "status": {
      if (!isObject(v) || Object.keys(v).some((k) => k !== "level" && k !== "text")) wrong(path, "a status is { level, text? }");
      if (!LEVELS.includes(v.level as string)) wrong(`${path}.level`, `must be one of ${LEVELS.join(", ")}`);
      if (v.text !== undefined && (typeof v.text !== "string" || v.text.length > STATUS_TEXT_MAX)) wrong(`${path}.text`, `must be a string of at most ${STATUS_TEXT_MAX} characters`);
      return { level: v.level, ...(v.text !== undefined ? { text: v.text } : {}) };
    }
    case "progress":
      if (!isObject(v) || Object.keys(v).some((k) => k !== "value" && k !== "max")) wrong(path, "a progress is { value, max }");
      if (!finite(v.max) || v.max < 0) wrong(`${path}.max`, "must be a finite number, at least 0");
      if (!finite(v.value) || v.value < 0 || v.value > v.max) wrong(`${path}.value`, "must be a finite number from 0 to max");
      return { value: v.value, max: v.max };
    case "series":
      if (!Array.isArray(v)) wrong(path, "a series takes a list of points");
      return v.map((p, i) => point(m, p, `${path}[${i}]`, now)).slice(-(m.retain ?? SERIES_RETAIN.default));
    case "list":
      if (!Array.isArray(v)) wrong(path, "a list takes a list of items");
      return v.map((x, i) => item(x, `${path}[${i}]`, now)).slice(-(m.retain ?? LIST_RETAIN.default));
    case "table": {
      if (!Array.isArray(v)) wrong(path, "a table takes a list of rows");
      if (v.length > TABLE_ROWS_MAX) wrong(path, `a table has at most ${TABLE_ROWS_MAX} rows`);
      const rows = v.map((r, i) => row(m, r, `${path}[${i}]`));
      if (m.key) {
        const seen = new Set<string>();
        rows.forEach((r, i) => {
          const k = keyOf(r[m.key!]);
          if (seen.has(k)) wrong(`${path}[${i}].${m.key}`, "repeats a key");
          seen.add(k);
        });
      }
      return rows;
    }
    default:
      wrong(path, `metrics of type ${String(m.type)} cannot be written`);
  }
}

/** Whether a stored value still fits `m` (a kept value after a define). */
export function fits(m: DashboardMetric, v: unknown): unknown | undefined {
  try { return wholeValue(m, v, "value", 0); } catch { return undefined; }
}

/** Who writes, and when (stamped by hirdd, never taken from the agent). */
export interface WriteStamp {
  at: number;
  by: string;
  byLabel?: string;
}

/**
 * Checks a batch and normalises it (fills `t` and `at`), without applying it. Throws for the
 * first wrong update: a batch is applied all or none.
 */
export function normaliseUpdates(spec: DashboardSpec, raw: unknown, now: number): DashboardUpdate[] {
  if (!Array.isArray(raw) || raw.length < 1 || raw.length > UPDATES_MAX) wrong("updates", `must list 1 to ${UPDATES_MAX} updates`);
  const size = bytes(JSON.stringify(raw));
  if (size > UPDATE_MAX_BYTES) wrong("updates", `is ${Math.ceil(size / 1024)} KiB; at most ${UPDATE_MAX_BYTES / 1024} KiB`);
  return raw.map((u, i): DashboardUpdate => {
    const path = `updates[${i}]`;
    if (!isObject(u)) wrong(path, "an update is { metric, op, … }");
    const m = typeof u.metric === "string" ? spec.metrics[u.metric] : undefined;
    if (!m) wrong(`${path}.metric`, `names no metric of this dashboard (${JSON.stringify(u.metric)}); dashboard_get lists them`);
    const metric = u.metric as string;
    const only = (fields: string[]) => {
      for (const k of Object.keys(u)) if (!["metric", "op", ...fields].includes(k)) wrong(`${path}.${k}`, `is not used by op ${String(u.op)}`);
    };
    const list = (key: string) => {
      if (!Array.isArray(u[key]) || (u[key] as unknown[]).length === 0) wrong(`${path}.${key}`, "must be a non-empty list");
      return u[key] as unknown[];
    };
    switch (u.op) {
      case "set":
        only(["value"]);
        if (!("value" in u)) wrong(`${path}.value`, "is required");
        return { metric, op: "set", value: wholeValue(m, u.value, `${path}.value`, now) as never };
      case "append":
        if (m.type === "series") { only(["points"]); return { metric, op: "append", points: list("points").map((p, j) => point(m, p, `${path}.points[${j}]`, now)) as never }; }
        if (m.type === "list") { only(["items"]); return { metric, op: "append", items: list("items").map((x, j) => item(x, `${path}.items[${j}]`, now)) as never }; }
        if (m.type === "table") { only(["rows"]); return { metric, op: "append", rows: list("rows").map((r, j) => row(m, r, `${path}.rows[${j}]`)) as never }; }
        wrong(`${path}.op`, `append works on series, lists and tables, not a ${m.type} metric`);
      case "upsert":
        if (m.type !== "table") wrong(`${path}.op`, `upsert works on tables, not a ${m.type} metric`);
        if (!m.key) wrong(`${path}.op`, "upsert needs the table's key, which this metric does not have");
        only(["rows"]);
        return { metric, op: "upsert", rows: list("rows").map((r, j) => row(m, r, `${path}.rows[${j}]`)) as never };
      case "remove":
        if (m.type !== "table") wrong(`${path}.op`, `remove works on tables, not a ${m.type} metric`);
        if (!m.key) wrong(`${path}.op`, "remove needs the table's key, which this metric does not have");
        only(["keys"]);
        list("keys").forEach((k, j) => { if (typeof k !== "string" && !finite(k)) wrong(`${path}.keys[${j}]`, "a key is a string or a number"); });
        return { metric, op: "remove", keys: u.keys as never };
      case "clear":
        only([]);
        return { metric, op: "clear" };
      default:
        wrong(`${path}.op`, "must be set, append, upsert, remove or clear");
    }
  });
}

/**
 * Applies normalised updates to `values` (not changed): the new values of the metrics they
 * touched, `null` for a cleared one. Throws if the result breaks a limit (table rows).
 */
export function applyUpdates(spec: DashboardSpec, values: ReadonlyMap<string, DashboardMetricValue>, updates: DashboardUpdate[], stamp: WriteStamp):
  Map<string, DashboardMetricValue | null> {
  const out = new Map<string, DashboardMetricValue | null>();
  const current = (id: string): unknown => out.has(id) ? out.get(id)?.value : values.get(id)?.value;
  const put = (id: string, value: unknown) => out.set(id, { value: value as never, updatedAt: stamp.at, updatedBy: stamp.by, ...(stamp.byLabel ? { updatedByLabel: stamp.byLabel } : {}) });
  updates.forEach((u, i) => {
    const m = spec.metrics[u.metric]!;
    const path = `updates[${i}]`;
    switch (u.op) {
      case "set": put(u.metric, u.value ?? null); break;
      case "clear": out.set(u.metric, null); break;
      case "append": {
        const before = Array.isArray(current(u.metric)) ? current(u.metric) as unknown[] : [];
        const added = (u.points ?? u.items ?? u.rows ?? []) as unknown[];
        let next = [...before, ...added];
        if (m.type === "table") {
          if (next.length > TABLE_ROWS_MAX) wrong(path, `the table would have ${next.length} rows; at most ${TABLE_ROWS_MAX}`);
          if (m.key) {
            const seen = new Set<string>();
            for (const r of next as Record<string, unknown>[]) {
              const k = keyOf(r[m.key]);
              if (seen.has(k)) wrong(`${path}.rows`, `a row with key ${JSON.stringify(r[m.key])} is already there; use upsert`);
              seen.add(k);
            }
          }
        } else {
          next = next.slice(-(m.retain ?? (m.type === "series" ? SERIES_RETAIN.default : LIST_RETAIN.default)));
        }
        put(u.metric, next);
        break;
      }
      case "upsert": {
        const rows = [...(Array.isArray(current(u.metric)) ? current(u.metric) as Record<string, unknown>[] : [])];
        for (const r of (u.rows ?? []) as Record<string, unknown>[]) {
          const at = rows.findIndex((x) => keyOf(x[m.key!]) === keyOf(r[m.key!]));
          if (at >= 0) rows[at] = r; else rows.push(r);
        }
        if (rows.length > TABLE_ROWS_MAX) wrong(path, `the table would have ${rows.length} rows; at most ${TABLE_ROWS_MAX}`);
        put(u.metric, rows);
        break;
      }
      case "remove": {
        const gone = new Set(((u.keys ?? []) as unknown[]).map(keyOf));
        const rows = (Array.isArray(current(u.metric)) ? current(u.metric) as Record<string, unknown>[] : []).filter((x) => !gone.has(keyOf(x[m.key!])));
        put(u.metric, rows);
        break;
      }
    }
  });
  return out;
}

/** The serialized size of one stored value, as it counts against [`VALUES_MAX_BYTES`]. */
export function valueBytes(v: DashboardMetricValue): number {
  return Buffer.byteLength(JSON.stringify(v));
}
