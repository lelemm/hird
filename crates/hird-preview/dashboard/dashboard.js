// HIRD dashboard renderer (docs/19-dashboards.md). Plain script, no build, no third-party code.
//
// The window pushes messages into `window.hirdDashboard.receive(msg)`:
//   { kind: "state", spec, values, theme?, published, rev, now? }  full snapshot (spec null: none yet)
//   { kind: "delta", rev, values }                                  changed metrics only
//   { kind: "spec",  rev, spec }                                    a new definition
//   { kind: "published", published }                                settled or reopened
//   { kind: "theme", theme }                                        { "--hird-…": value }
//   { kind: "unavailable", text }                                   say so and offer Open chat
// A value is `{ value, updatedAt, updatedBy }`; `updatedBy` is an address string or
// `{ title?, machine?, address? }`.
//
// The page answers with exactly three kinds, written to the console with a private prefix the
// browser host reads only from this file of this page: openChat, copy { text }, size { height }.
// Agent-written text is only ever placed with textContent; Markdown is parsed into DOM nodes
// (never innerHTML); the html widget lives in a sandboxed srcdoc iframe.
(function () {
  "use strict";

  const PREFIX = "hird-dashboard:";
  const MAX_COPY = 256 * 1024;
  const root = document.getElementById("root");
  const tip = document.getElementById("tip");
  const state = { spec: null, values: {}, published: true, rev: 0, unavailable: null, theme: {} };
  const widgets = []; // { el, def, metric, render(), stale }
  const tableSort = new Map(); // widget key -> { col, dir }
  let lastSize = -1;

  // ---------- page -> window ----------
  function send(msg) {
    try { console.info(PREFIX + JSON.stringify(msg)); } catch (_) { /* ignore */ }
  }
  function openChat() { send({ kind: "openChat" }); }
  function copy(text) {
    text = String(text);
    if (text.length > MAX_COPY) text = text.slice(0, MAX_COPY);
    send({ kind: "copy", text });
  }
  function reportSize() {
    const height = Math.ceil(document.documentElement.scrollHeight);
    if (height !== lastSize) { lastSize = height; send({ kind: "size", height }); }
  }

  // ---------- helpers ----------
  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = String(text);
    return n;
  }
  const SVGNS = "http://www.w3.org/2000/svg";
  function svg(tag, attrs) {
    const n = document.createElementNS(SVGNS, tag);
    for (const k in attrs) n.setAttribute(k, attrs[k]);
    return n;
  }
  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }
  function isNum(v) { return typeof v === "number" && isFinite(v); }
  function metricDef(id) { return state.spec && state.spec.metrics ? state.spec.metrics[id] : undefined; }
  function entry(id) { return id ? state.values[id] : undefined; }
  function val(id) { const e = entry(id); return e ? e.value : undefined; }
  function seriesColor(i) { return `var(--hird-series-${(i % 8) + 1})`; }

  function formatNumber(v, decimals, compact) {
    if (!isNum(v)) return "—";
    if (compact && Math.abs(v) >= 10000) {
      const units = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]];
      for (const [d, s] of units) {
        if (Math.abs(v) >= d) {
          const n = v / d;
          return n.toLocaleString(undefined, { maximumFractionDigits: Math.abs(n) < 100 ? 1 : 0 }) + s;
        }
      }
    }
    const opts = isNum(decimals)
      ? { minimumFractionDigits: decimals, maximumFractionDigits: decimals }
      : { maximumFractionDigits: Math.abs(v) < 10 ? 2 : Math.abs(v) < 1000 ? 1 : 0 };
    return v.toLocaleString(undefined, opts);
  }
  function ago(ms) {
    if (!isNum(ms)) return "";
    const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
    if (s < 45) return "just now";
    const m = Math.round(s / 60);
    if (m < 60) return `${m} min ago`;
    const h = Math.round(m / 60);
    if (h < 36) return `${h} h ago`;
    return `${Math.round(h / 24)} d ago`;
  }
  function clock(ms) {
    if (!isNum(ms)) return "";
    const d = new Date(ms);
    const sameDay = new Date().toDateString() === d.toDateString();
    return sameDay
      ? d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
      : d.toLocaleDateString(undefined, { month: "short", day: "numeric" }) + " " +
        d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  }
  function who(by) {
    if (!by) return "";
    if (typeof by === "string") return by;
    const name = by.title || by.name || by.address || "";
    return by.machine ? `${name} on ${by.machine}` : name;
  }
  function attribution(ids) {
    let best = null;
    for (const id of ids) {
      const e = entry(id);
      if (e && isNum(e.updatedAt) && (!best || e.updatedAt > best.updatedAt)) best = e;
    }
    if (!best) return "";
    const name = best.updatedByLabel || who(best.updatedBy);
    // The time first: a long writer name truncates, the time stays readable.
    return name ? `${ago(best.updatedAt)} · ${name}` : ago(best.updatedAt);
  }
  function isStale(ids) {
    for (const id of ids) {
      const m = metricDef(id);
      const e = entry(id);
      if (m && isNum(m.staleAfter) && m.staleAfter > 0 && e && isNum(e.updatedAt) &&
          Date.now() - e.updatedAt > m.staleAfter * 1000) return true;
    }
    return false;
  }

  // ---------- tooltip ----------
  function showTip(x, y, title, rows) {
    tip.replaceChildren();
    if (title) tip.append(el("div", "t", title));
    for (const r of rows) {
      const row = el("div", "r");
      if (r.color) {
        const k = el("span", "key");
        k.style.background = r.color;
        row.append(k);
      }
      row.append(el("b", null, r.value));
      if (r.label) row.append(el("i", null, r.label));
      tip.append(row);
    }
    tip.hidden = false;
    const w = tip.offsetWidth, h = tip.offsetHeight;
    let left = x + 14, top = y + 14;
    if (left + w > window.innerWidth - 4) left = x - w - 14;
    if (top + h > window.innerHeight - 4) top = y - h - 14;
    tip.style.left = Math.max(4, left) + "px";
    tip.style.top = Math.max(4, top) + "px";
  }
  function hideTip() { tip.hidden = true; }

  // ---------- series data ----------
  // Returns { names: [..], points: [{ t, values: {name: v} }] } sorted by t.
  function seriesData(id) {
    const m = metricDef(id) || {};
    const raw = val(id);
    const names = Array.isArray(m.series) && m.series.length ? m.series.map(String) : [""];
    const points = [];
    if (Array.isArray(raw)) {
      for (const p of raw) {
        if (!p || !isNum(p.t)) continue;
        if (p.values && typeof p.values === "object") points.push({ t: p.t, values: p.values });
        else if (isNum(p.v)) points.push({ t: p.t, values: { [names[0]]: p.v } });
      }
    }
    points.sort((a, b) => a.t - b.t);
    // Extra names written by agents but not declared keep a stable order after the declared ones.
    if (names.length === 1 && names[0] === "") {
      const extra = new Set();
      for (const p of points) for (const k in p.values) if (k !== "") extra.add(k);
      if (extra.size) return { names: [...extra].slice(0, 8), points };
    }
    return { names: names.slice(0, 8), points };
  }
  function niceTicks(lo, hi, count) {
    if (!(hi > lo)) { const pad = Math.abs(lo) || 1; lo -= pad; hi += pad; }
    const span = hi - lo;
    const step0 = Math.pow(10, Math.floor(Math.log10(span / count)));
    const err = span / count / step0;
    const step = step0 * (err >= 7.5 ? 10 : err >= 3.5 ? 5 : err >= 1.5 ? 2 : 1);
    const start = Math.floor(lo / step) * step;
    const end = Math.ceil(hi / step) * step;
    const ticks = [];
    for (let v = start; v <= end + step / 2; v += step) ticks.push(Math.round(v / step) * step);
    return { lo: start, hi: end, ticks };
  }
  function timeLabel(t, span) {
    const d = new Date(t);
    if (span < 15 * 60000) return d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
    if (span < 86400000) return d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
    if (span < 7 * 86400000) return d.toLocaleDateString(undefined, { month: "short", day: "numeric" }) + " " +
      d.toLocaleTimeString(undefined, { hour: "numeric" });
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  }

  // ---------- widgets ----------
  function renderStat(body, w) {
    const m = metricDef(w.metric) || {};
    const v = val(w.metric);
    const box = el("div", "stat");
    const value = el("div", "value");
    if (typeof v === "string") {
      value.classList.add("textual");
      value.textContent = v;
    } else {
      value.textContent = formatNumber(v, m.decimals, !isNum(m.decimals));
      if (m.unit && isNum(v)) value.append(el("span", "unit", m.unit));
    }
    box.append(value);
    if (w.trend) {
      const data = seriesData(w.trend);
      const name = data.names[0];
      const pts = data.points.filter((p) => isNum(p.values[name])).slice(-24);
      if (pts.length >= 2) {
        const holder = el("div", "spark");
        box.append(holder);
        const vs = pts.map((p) => p.values[name]);
        w._draw = () => { const n = sparkline(vs, holder.clientWidth); if (n) holder.replaceChildren(n); };
        requestAnimationFrame(w._draw);
      }
    }
    body.append(box);
  }
  function sparkline(vs, W) {
    const H = 34, P = 5;
    if (!(W > 20)) return null;
    const lo = Math.min(...vs), hi = Math.max(...vs);
    const x = (i) => P + (i / (vs.length - 1)) * (W - 2 * P);
    const y = (v) => hi === lo ? H / 2 : H - P - ((v - lo) / (hi - lo)) * (H - 2 * P);
    const s = svg("svg", { class: "spark", viewBox: `0 0 ${W} ${H}`, width: W, height: H, "aria-hidden": "true" });
    s.append(svg("polyline", {
      points: vs.map((v, i) => `${x(i)},${y(v)}`).join(" "), fill: "none",
      stroke: "var(--hird-muted)", "stroke-width": 1.5, "stroke-linejoin": "round", "stroke-linecap": "round",
    }));
    const last = vs.length - 1;
    s.append(svg("circle", { cx: x(last), cy: y(vs[last]), r: 3, fill: "var(--hird-accent)", stroke: "var(--hird-surface)", "stroke-width": 1.5 }));
    return s;
  }

  const LEVELS = { ok: "OK", warn: "Warning", error: "Error", info: "Info", unknown: "Unknown" };
  function renderStatus(body, w) {
    const v = val(w.metric);
    const level = v && LEVELS[v.level] ? v.level : "unknown";
    const box = el("div", "status");
    const head = el("div", "level");
    head.append(el("span", `dot lv-${level}`), el("span", null, LEVELS[level]));
    box.append(head);
    if (v && v.text) box.append(el("div", "text", v.text));
    if (!v) box.append(el("div", "nodata", "No value yet"));
    body.append(box);
  }

  function renderProgress(body, w) {
    const m = metricDef(w.metric) || {};
    const v = val(w.metric);
    let value, max;
    if (v && typeof v === "object") { value = v.value; max = v.max; }
    else { value = v; max = m.max; }
    const box = el("div", "progress");
    if (!isNum(value) || !isNum(max) || max <= 0) {
      box.append(el("div", "nodata", "No value yet"));
    } else {
      const pct = clamp(value / max, 0, 1);
      const nums = el("div", "nums", `${formatNumber(value, m.decimals)} / ${formatNumber(max, m.decimals)}`);
      nums.append(el("span", null, `${Math.round(pct * 100)}%`));
      const track = el("div", "track");
      track.setAttribute("role", "progressbar");
      track.setAttribute("aria-valuemin", "0");
      track.setAttribute("aria-valuemax", String(max));
      track.setAttribute("aria-valuenow", String(value));
      const fill = el("div", "fill");
      fill.style.width = (pct * 100).toFixed(2) + "%";
      track.append(fill);
      box.append(nums, track);
    }
    body.append(box);
  }

  function renderChart(body, w) {
    const m = metricDef(w.metric) || {};
    const kind = w.kind === "bar" || w.kind === "area" ? w.kind : "line";
    const data = seriesData(w.metric);
    const box = el("div", "chart");
    if (data.names.length >= 2) {
      const legend = el("div", "legend");
      data.names.forEach((n, i) => {
        const item = el("span");
        const k = el("span", kind === "line" ? "key" : "key box");
        k.style.background = seriesColor(i);
        item.append(k, document.createTextNode(n));
        legend.append(item);
      });
      box.append(legend);
    }
    const plot = el("div", "plot");
    box.append(plot);
    body.append(box);
    if (!data.points.length) { plot.append(el("div", "nodata", "No points yet")); return; }
    // Drawn once laid out, and again whenever the widget changes size.
    const draw = () => drawChart(plot, kind, data, m);
    w._draw = draw;
    requestAnimationFrame(draw);
  }

  function drawChart(plot, kind, data, m) {
    const W = plot.clientWidth, H = plot.clientHeight;
    if (W < 40 || H < 30) return;
    plot.replaceChildren();
    let pts = data.points;
    const names = data.names;
    const unit = m.unit ? ` ${m.unit}` : "";
    const L = 44, R = 10, T = 6, B = 20;
    const iw = W - L - R, ih = H - T - B;
    if (kind === "bar") {
      // Never thinner than 3px per bar: keep the newest points that fit.
      const fit = Math.max(1, Math.floor(iw / (Math.max(3, names.length * 3) + 2)));
      if (pts.length > fit) pts = pts.slice(-fit);
    }
    let lo = Infinity, hi = -Infinity;
    for (const p of pts) for (const n of names) { const v = p.values[n]; if (isNum(v)) { lo = Math.min(lo, v); hi = Math.max(hi, v); } }
    if (!isFinite(lo)) { plot.append(el("div", "nodata", "No points yet")); return; }
    if (kind !== "line" || lo > 0 && lo < (hi - lo) * 0.5) lo = Math.min(lo, 0);
    if (kind !== "line") hi = Math.max(hi, 0);
    const yt = niceTicks(lo, hi, Math.max(2, Math.min(5, Math.floor(ih / 32))));
    const y = (v) => T + ih - ((v - yt.lo) / (yt.hi - yt.lo)) * ih;
    const t0 = pts[0].t, t1 = pts[pts.length - 1].t;
    const span = t1 - t0;
    const s = svg("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", "aria-label": m.label || "chart" });
    // Recessive grid and axes
    for (const v of yt.ticks) {
      const yy = Math.round(y(v)) + 0.5;
      s.append(svg("line", { class: "gridline", x1: L, x2: W - R, y1: yy, y2: yy }));
      const lbl = svg("text", { x: L - 6, y: yy + 3.5, "text-anchor": "end" });
      lbl.textContent = formatNumber(v, undefined, true);
      s.append(lbl);
    }
    let x, band = 0;
    if (kind === "bar") {
      band = iw / pts.length;
      x = (i) => L + band * (i + 0.5);
    } else {
      x = (i) => span > 0 ? L + ((pts[i].t - t0) / span) * iw : L + iw / 2;
    }
    const xticks = Math.max(2, Math.min(6, Math.floor(iw / 90)));
    const used = new Set();
    for (let k = 0; k < xticks; k++) {
      const i = Math.round((k / (xticks - 1)) * (pts.length - 1));
      if (used.has(i)) continue;
      used.add(i);
      const text = timeLabel(pts[i].t, span || 1);
      if (used.has(text)) continue;
      used.add(text);
      const lbl = svg("text", { x: x(i), y: H - 4, "text-anchor": k === 0 ? "start" : k === xticks - 1 ? "end" : "middle" });
      lbl.textContent = text;
      s.append(lbl);
    }
    if (kind === "bar") {
      const n = names.length;
      const slot = Math.max(1, band - 2);
      const bw = Math.min(24, Math.max(1, (slot - (n - 1) * 2) / n));
      const group = bw * n + (n - 1) * 2;
      const base = y(Math.max(yt.lo, 0));
      pts.forEach((p, i) => {
        names.forEach((name, j) => {
          const v = p.values[name];
          if (!isNum(v)) return;
          const bx = x(i) - group / 2 + j * (bw + 2);
          const top = Math.min(y(v), base), h = Math.max(1, Math.abs(base - y(v)));
          s.append(svg("path", { d: barPath(bx, top, bw, h, v >= 0), fill: seriesColor(j) }));
        });
      });
    } else {
      names.forEach((name, j) => {
        const seq = [];
        pts.forEach((p, i) => { const v = p.values[name]; if (isNum(v)) seq.push([x(i), y(v)]); });
        if (!seq.length) return;
        const line = seq.map((q, i) => `${i ? "L" : "M"}${q[0].toFixed(1)},${q[1].toFixed(1)}`).join("");
        if (kind === "area") {
          const base = y(Math.max(yt.lo, 0)).toFixed(1);
          s.append(svg("path", { d: `${line}L${seq[seq.length - 1][0].toFixed(1)},${base}L${seq[0][0].toFixed(1)},${base}Z`, fill: seriesColor(j), "fill-opacity": 0.1 }));
        }
        s.append(svg("path", { d: line, fill: "none", stroke: seriesColor(j), "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }));
        const last = seq[seq.length - 1];
        s.append(svg("circle", { cx: last[0], cy: last[1], r: 4, fill: seriesColor(j), stroke: "var(--hird-surface)", "stroke-width": 2 }));
      });
    }
    // Hover: a crosshair snapping to the nearest point, one tooltip listing every series.
    const cross = svg("line", { class: "cross", y1: T, y2: T + ih, visibility: "hidden" });
    const marks = names.map((_, j) => svg("circle", { r: 4, fill: seriesColor(j), stroke: "var(--hird-surface)", "stroke-width": 2, visibility: "hidden" }));
    s.append(cross, ...marks);
    const hit = svg("rect", { x: L, y: 0, width: iw, height: H, fill: "transparent" });
    s.append(hit);
    hit.addEventListener("pointermove", (ev) => {
      const rect = s.getBoundingClientRect();
      const px = ev.clientX - rect.left;
      let best = 0, bd = Infinity;
      for (let i = 0; i < pts.length; i++) { const d = Math.abs(x(i) - px); if (d < bd) { bd = d; best = i; } }
      const p = pts[best];
      const cx = Math.round(x(best)) + 0.5;
      cross.setAttribute("x1", cx); cross.setAttribute("x2", cx); cross.setAttribute("visibility", "visible");
      const rows = [];
      names.forEach((name, j) => {
        const v = p.values[name];
        if (kind !== "bar" && isNum(v)) {
          marks[j].setAttribute("cx", x(best)); marks[j].setAttribute("cy", y(v)); marks[j].setAttribute("visibility", "visible");
        } else marks[j].setAttribute("visibility", "hidden");
        rows.push({ color: seriesColor(j), value: isNum(v) ? formatNumber(v, m.decimals) + unit : "—", label: name || m.label || "" });
      });
      showTip(ev.clientX, ev.clientY, clock(p.t), rows);
    });
    hit.addEventListener("pointerleave", () => {
      cross.setAttribute("visibility", "hidden");
      marks.forEach((c) => c.setAttribute("visibility", "hidden"));
      hideTip();
    });
    plot.append(s);
  }
  // A bar with a 4px rounded data-end and a square baseline.
  function barPath(x, top, w, h, up) {
    const r = Math.min(4, w / 2, h);
    if (up) return `M${x},${top + h}V${top + r}Q${x},${top} ${x + r},${top}H${x + w - r}Q${x + w},${top} ${x + w},${top + r}V${top + h}Z`;
    return `M${x},${top}V${top + h - r}Q${x},${top + h} ${x + r},${top + h}H${x + w - r}Q${x + w},${top + h} ${x + w},${top + h - r}V${top}Z`;
  }

  function renderTable(body, w, key) {
    const m = metricDef(w.metric) || {};
    const cols = Array.isArray(m.columns) ? m.columns : [];
    const rows = Array.isArray(val(w.metric)) ? val(w.metric).slice() : [];
    const wrap = el("div", "tablewrap");
    if (!rows.length) { wrap.append(el("div", "nodata", "No rows yet")); body.append(wrap); return; }
    const sort = tableSort.get(key);
    if (sort) {
      const cmp = (a, b) => {
        const x = a[sort.col], y = b[sort.col];
        if (isNum(x) && isNum(y)) return x - y;
        return String(x ?? "").localeCompare(String(y ?? ""), undefined, { numeric: true });
      };
      rows.sort((a, b) => sort.dir * cmp(a, b));
    }
    const table = el("table");
    const thead = el("thead"), hr = el("tr");
    // A column without an alignment is right-aligned when its values are numbers.
    const align = (c) => c.align === "left" || c.align === "right" || c.align === "center" ? `al-${c.align}`
      : rows.some((r) => r && isNum(r[c.id])) && rows.every((r) => !r || r[c.id] == null || isNum(r[c.id])) ? "al-right" : "";
    const aligns = new Map(cols.map((c) => [c.id, align(c)]));
    for (const c of cols) {
      const th = el("th", aligns.get(c.id), c.label || c.id);
      th.tabIndex = 0;
      th.setAttribute("aria-sort", sort && sort.col === c.id ? (sort.dir > 0 ? "ascending" : "descending") : "none");
      const toggle = () => {
        const cur = tableSort.get(key);
        tableSort.set(key, { col: c.id, dir: cur && cur.col === c.id ? -cur.dir : 1 });
        renderAll();
      };
      th.addEventListener("click", toggle);
      th.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); toggle(); } });
      hr.append(th);
    }
    thead.append(hr);
    const tbody = el("tbody");
    for (const r of rows.slice(0, 500)) {
      const tr = el("tr");
      for (const c of cols) {
        const v = r ? r[c.id] : undefined;
        tr.append(el("td", aligns.get(c.id), isNum(v) ? String(v) : v ?? ""));
      }
      tbody.append(tr);
    }
    table.append(thead, tbody);
    wrap.append(table);
    body.append(wrap);
  }
  function tableText(w) {
    const m = metricDef(w.metric) || {};
    const cols = Array.isArray(m.columns) ? m.columns : [];
    const rows = Array.isArray(val(w.metric)) ? val(w.metric) : [];
    const clean = (v) => String(v ?? "").replace(/[\t\n]/g, " ");
    return [cols.map((c) => clean(c.label || c.id)).join("\t"),
      ...rows.map((r) => cols.map((c) => clean(r && r[c.id])).join("\t"))].join("\n");
  }

  function renderList(body, w) {
    const items = Array.isArray(val(w.metric)) ? val(w.metric).slice() : [];
    const ul = el("ul", "list");
    if (!items.length) { body.append(el("div", "nodata", "Nothing yet")); return; }
    items.sort((a, b) => (b && isNum(b.at) ? b.at : 0) - (a && isNum(a.at) ? a.at : 0));
    for (const it of items.slice(0, 500)) {
      if (!it) continue;
      const li = el("li");
      const level = LEVELS[it.level] ? it.level : null;
      if (level) {
        const d = el("span", `dot lv-${level}`);
        d.setAttribute("aria-label", LEVELS[level]);
        li.append(d);
      }
      li.append(el("span", "msg", it.text ?? ""));
      if (isNum(it.at)) {
        const t = el("time", null, clock(it.at));
        t.dateTime = new Date(it.at).toISOString();
        li.append(t);
      }
      ul.append(li);
    }
    body.append(ul);
  }

  // ---------- Markdown, into DOM nodes only (no raw HTML) ----------
  function renderMarkdown(body, w) {
    const text = typeof w.text === "string" ? w.text : val(w.metric);
    const m = metricDef(w.metric) || {};
    const box = el("div", "md");
    if (typeof text !== "string" || !text) { box.append(el("div", "nodata", "Nothing yet")); }
    else if (w.metric && m.format !== "markdown") { const p = el("p"); p.textContent = text; p.style.whiteSpace = "pre-wrap"; box.append(p); }
    else markdown(box, text);
    body.append(box);
  }
  function markdown(parent, src) {
    const lines = src.replace(/\r\n?/g, "\n").split("\n");
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      if (/^\s*$/.test(line)) { i++; continue; }
      let mm;
      if ((mm = /^```/.exec(line))) {
        const code = [];
        i++;
        while (i < lines.length && !/^```/.test(lines[i])) code.push(lines[i++]);
        i++;
        const pre = el("pre"); pre.append(el("code", null, code.join("\n"))); parent.append(pre);
        continue;
      }
      if ((mm = /^(#{1,4})\s+(.*)$/.exec(line))) {
        const h = el(`h${mm[1].length}`); inline(h, mm[2]); parent.append(h); i++; continue;
      }
      if (/^\s*([-*_])\s*(\1\s*){2,}$/.test(line)) { parent.append(el("hr")); i++; continue; }
      if (/^>\s?/.test(line)) {
        const q = [];
        while (i < lines.length && /^>\s?/.test(lines[i])) q.push(lines[i++].replace(/^>\s?/, ""));
        const bq = el("blockquote"); markdown(bq, q.join("\n")); parent.append(bq); continue;
      }
      if (/^\s*([-*+]|\d+[.)])\s+/.test(line)) {
        const ordered = /^\s*\d/.test(line);
        const list = el(ordered ? "ol" : "ul");
        while (i < lines.length && /^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
          let item = lines[i++].replace(/^\s*([-*+]|\d+[.)])\s+/, "");
          while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !/^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) item += " " + lines[i++].trim();
          const li = el("li");
          const task = /^\[( |x|X)\]\s+/.exec(item);
          if (task) { li.className = "task"; li.append(document.createTextNode(task[1] === " " ? "☐ " : "☑ ")); item = item.slice(task[0].length); }
          inline(li, item); list.append(li);
        }
        parent.append(list); continue;
      }
      const para = [];
      while (i < lines.length && !/^\s*$/.test(lines[i]) && !/^(#{1,4}\s|```|>|\s*([-*+]|\d+[.)])\s+)/.test(lines[i])) para.push(lines[i++]);
      const p = el("p"); inline(p, para.join("\n")); parent.append(p);
    }
  }
  // Inline: `code`, **bold**, *em*/_em_, ~~del~~, [text](http…), bare URLs, hard breaks.
  function inline(parent, s) {
    const re = /(`+)([\s\S]*?)\1|\*\*([\s\S]+?)\*\*|__([\s\S]+?)__|\*([^*\s][^*]*?)\*|(?<![\w])_([^_\s][^_]*?)_(?![\w])|~~([\s\S]+?)~~|\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])|(\s*\n)/g;
    let last = 0, m;
    while ((m = re.exec(s))) {
      if (m.index > last) parent.append(document.createTextNode(s.slice(last, m.index)));
      last = re.lastIndex;
      if (m[1]) parent.append(el("code", null, m[2]));
      else if (m[3] || m[4]) { const b = el("strong"); inline(b, m[3] || m[4]); parent.append(b); }
      else if (m[5] || m[6]) { const e = el("em"); inline(e, m[5] || m[6]); parent.append(e); }
      else if (m[7]) { const d = el("del"); inline(d, m[7]); parent.append(d); }
      else if (m[8]) parent.append(link(m[8], m[9]));
      else if (m[10]) parent.append(link(m[10], m[10]));
      else if (m[11] !== undefined) parent.append(m[11].includes("\n") ? el("br") : document.createTextNode(m[11]));
    }
    if (last < s.length) parent.append(document.createTextNode(s.slice(last)));
  }
  // Only http(s) links; they open outside, after the window's "Open in your browser?".
  function link(text, href) {
    let url = null;
    try { url = new URL(href); } catch (_) { /* relative or invalid */ }
    if (!url || (url.protocol !== "http:" && url.protocol !== "https:")) return document.createTextNode(text);
    const a = el("a", null, text);
    a.href = url.href;
    a.target = "_blank";
    a.rel = "noopener noreferrer";
    return a;
  }

  // ---------- the html widget ----------
  const CSP = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:";
  const BRIDGE = "(function(){var cbs=[],last=null;" +
    "window.hird={theme:__THEME__,onValues:function(cb){if(typeof cb==='function'){cbs.push(cb);if(last)try{cb(last)}catch(e){console.error(e)}}}};" +
    "window.addEventListener('message',function(e){if(e.source!==window.parent||!e.data||e.data.kind!=='values')return;" +
    "last=e.data.values;cbs.forEach(function(cb){try{cb(last)}catch(err){console.error(err)}})});})();";
  function darkBackground() {
    const m = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(getComputedStyle(document.body).backgroundColor || "");
    if (!m) return false;
    const [r, g, b] = m.slice(1, 4).map(Number);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b < 128;
  }
  function themeCss() {
    return Object.entries(state.theme).map(([k, v]) => `${k}:${v};`).join("");
  }
  function renderHtml(body, w) {
    const html = typeof w.html === "string" ? w.html : "";
    const frame = document.createElement("iframe");
    frame.className = "htmlw";
    frame.setAttribute("sandbox", "allow-scripts");
    frame.setAttribute("referrerpolicy", "no-referrer");
    frame.setAttribute("title", w.title || "Custom widget");
    frame.setAttribute("csp", CSP);
    const theme = JSON.stringify(state.theme).replace(/</g, "\\u003c");
    frame.srcdoc = `<!doctype html><html><head><meta charset="utf-8">` +
      `<meta http-equiv="Content-Security-Policy" content="${CSP}">` +
      `<style>:root{${themeCss().replace(/</g, "")}color-scheme:${state.scheme || "light"}}html,body{margin:0;background:transparent;color:var(--hird-fg);` +
      `font-family:var(--hird-font);font-size:var(--hird-font-size)}</style>` +
      `<script>${BRIDGE.replace("__THEME__", theme)}</` + `script></head><body>${html}</body></html>`;
    frame.addEventListener("load", () => postValues(frame, w));
    w._frame = frame;
    body.append(frame);
  }
  function htmlValues(w) {
    const out = {};
    for (const id of Array.isArray(w.metrics) ? w.metrics : []) out[id] = val(id) ?? null;
    return out;
  }
  function postValues(frame, w) {
    if (frame.contentWindow) frame.contentWindow.postMessage({ kind: "values", values: htmlValues(w) }, "*");
  }

  // ---------- layout ----------
  const RENDER = { stat: renderStat, status: renderStatus, progress: renderProgress, chart: renderChart,
    table: renderTable, list: renderList, markdown: renderMarkdown, html: renderHtml };

  function widgetMetrics(w) {
    const ids = [];
    if (typeof w.metric === "string") ids.push(w.metric);
    if (typeof w.trend === "string") ids.push(w.trend);
    if (w.type === "html" && Array.isArray(w.metrics)) ids.push(...w.metrics.filter((x) => typeof x === "string"));
    return ids;
  }
  function widgetText(w) {
    const v = val(w.metric);
    const m = metricDef(w.metric) || {};
    switch (w.type) {
      case "table": return tableText(w);
      case "list": return (Array.isArray(v) ? v : []).map((it) => it && it.text).filter(Boolean).join("\n");
      case "markdown": return typeof w.text === "string" ? w.text : typeof v === "string" ? v : "";
      case "chart": {
        const d = seriesData(w.metric);
        return ["time\t" + d.names.map((n) => n || m.label || "value").join("\t"),
          ...d.points.map((p) => new Date(p.t).toISOString() + "\t" + d.names.map((n) => p.values[n] ?? "").join("\t"))].join("\n");
      }
      case "status": return v ? `${LEVELS[v.level] || v.level}${v.text ? ": " + v.text : ""}` : "";
      case "progress": return v && typeof v === "object" ? `${v.value} / ${v.max}` : v ?? "";
      default: return v === undefined || v === null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v) + (m.unit ? " " + m.unit : "");
    }
  }

  function buildWidget(w, key) {
    const card = el("section", "widget");
    const width = clamp(Math.round(isNum(w.width) ? w.width : 4), 1, 12);
    const height = clamp(Math.round(isNum(w.height) ? w.height : 1), 1, 4);
    card.classList.add(`w${width}`, `h${height}`);
    const m = metricDef(w.metric);
    const title = w.title || (m && m.label) || "";
    if (title) card.append(el("h3", null, title));
    card.setAttribute("aria-label", title || w.type);
    const attr = el("div", "attr");
    card.append(attr);
    const body = el("div", "body");
    card.append(body);
    const ids = widgetMetrics(w);
    const item = { card, body, attr, def: w, ids, key, stale: false };
    if (w.type !== "html") {
      const c = el("button", "copy", "Copy");
      c.type = "button";
      c.addEventListener("click", () => copy(widgetText(w)));
      card.append(c);
    }
    fill(item);
    return item;
  }
  function fill(item) {
    item.body.replaceChildren();
    const fn = RENDER[item.def.type];
    if (fn) fn(item.body, item.def, item.key);
    else item.body.append(el("div", "nodata", `Unknown widget "${item.def.type}"`));
    refreshMeta(item);
  }
  function refreshMeta(item) {
    const a = attribution(item.ids);
    if (item.attr.textContent !== a) { item.attr.textContent = a; item.card.classList.toggle("attributed", !!a); }
    const stale = isStale(item.ids);
    if (stale !== item.stale) { item.stale = stale; item.card.classList.toggle("stale", stale); }
  }

  let resize = null;
  function renderAll() {
    hideTip();
    widgets.length = 0;
    root.replaceChildren();
    document.body.classList.toggle("frozen", !!state.spec && !state.published);
    if (state.unavailable) {
      const box = el("div", "empty");
      box.append(el("p", null, state.unavailable));
      const b = el("button", "btn", "Open chat"); b.type = "button"; b.addEventListener("click", openChat);
      box.append(b);
      root.append(box);
      return afterRender();
    }
    const spec = state.spec;
    if (!spec || typeof spec !== "object") {
      const box = el("div", "empty");
      box.append(el("p", null, "No dashboard yet — tell the agent what you want to see."));
      const b = el("button", "btn", "Open chat"); b.type = "button"; b.addEventListener("click", openChat);
      box.append(b);
      root.append(box);
      return afterRender();
    }
    document.title = spec.title || "Dashboard";
    if (spec.title || spec.description) {
      const head = el("header", "dash-head");
      if (spec.title) head.append(el("h1", null, spec.title));
      if (spec.description) head.append(el("p", null, spec.description));
      root.append(head);
    }
    if (!state.published) {
      const b = el("div", "banner");
      b.append(el("span", "dot"), el("span", null, "Settled — no longer updated"));
      root.append(b);
    }
    const sections = Array.isArray(spec.layout) ? spec.layout : [];
    sections.forEach((sec, si) => {
      if (!sec || !Array.isArray(sec.widgets)) return;
      const s = el("div", "section");
      if (sec.title) s.append(el("h2", null, sec.title));
      const grid = el("div", "grid");
      sec.widgets.forEach((w, wi) => {
        if (!w || typeof w !== "object") return;
        const item = buildWidget(w, `${si}.${wi}`);
        widgets.push(item);
        grid.append(item.card);
      });
      s.append(grid);
      root.append(s);
    });
    afterRender();
  }
  function afterRender() {
    if (resize) resize.disconnect();
    resize = new ResizeObserver((entries) => {
      for (const e of entries) {
        const item = widgets.find((x) => x.body === e.target);
        if (item && item.def._draw) item.def._draw();
      }
      reportSize();
    });
    for (const item of widgets) resize.observe(item.body);
    resize.observe(document.documentElement);
    requestAnimationFrame(reportSize);
  }
  function applyDelta(values) {
    const changed = new Set(Object.keys(values || {}));
    for (const id of changed) {
      if (values[id] === null) delete state.values[id];
      else state.values[id] = values[id];
    }
    for (const item of widgets) {
      if (!item.ids.some((id) => changed.has(id))) continue;
      if (item.def.type === "html") { if (item.def._frame) postValues(item.def._frame, item.def); refreshMeta(item); }
      else fill(item);
    }
  }
  function applyTheme(theme) {
    if (!theme || typeof theme !== "object") return;
    const clean = {};
    for (const [k, v] of Object.entries(theme)) {
      // Only HIRD's own variables, and only plain values (no url(), no rule breaks).
      if (!/^--hird-[a-z0-9-]{1,40}$/.test(k) || typeof v !== "string" || v.length > 200 || /[;{}<>\\]|url\(/i.test(v)) continue;
      clean[k] = v;
    }
    for (const k of Object.keys(state.theme)) if (!(k in clean)) document.documentElement.style.removeProperty(k);
    for (const [k, v] of Object.entries(clean)) document.documentElement.style.setProperty(k, v);
    state.theme = clean;
    // Scrollbars and controls follow the theme; the html widget's frames use the same scheme,
    // or Chromium would paint them opaque.
    state.scheme = darkBackground() ? "dark" : "light";
    document.documentElement.style.colorScheme = state.scheme;
  }

  // Relative times and staleness move with the clock; touch the DOM only when text changes.
  setInterval(() => { for (const item of widgets) refreshMeta(item); }, 30000);

  function receive(msg) {
    if (typeof msg === "string") { try { msg = JSON.parse(msg); } catch (_) { return; } }
    if (!msg || typeof msg !== "object") return;
    switch (msg.kind) {
      case "state":
        state.unavailable = null;
        if (msg.theme) applyTheme(msg.theme);
        state.spec = msg.spec || null;
        state.values = msg.values && typeof msg.values === "object" ? { ...msg.values } : {};
        state.published = msg.published !== false;
        state.rev = msg.rev || 0;
        renderAll();
        break;
      case "delta":
        if (isNum(msg.rev) && msg.rev < state.rev) return;
        state.rev = msg.rev || state.rev;
        applyDelta(msg.values);
        break;
      case "spec":
        state.spec = msg.spec || null;
        state.rev = msg.rev || state.rev;
        renderAll();
        break;
      case "published":
        if (state.published !== (msg.published !== false)) { state.published = msg.published !== false; renderAll(); }
        break;
      case "theme": {
        applyTheme(msg.theme);
        // Charts and the html widgets read the variables when drawn.
        renderAll();
        break;
      }
      case "unavailable":
        state.unavailable = String(msg.text || "The dashboard cannot be shown here.");
        renderAll();
        break;
    }
  }

  Object.defineProperty(window, "hirdDashboard", { value: Object.freeze({ receive }), writable: false, configurable: false });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") hideTip();
  });
  afterRender();
})();
