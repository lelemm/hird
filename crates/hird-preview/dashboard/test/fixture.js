// Drives the renderer like the window does, with test/fixture.json. Relative times in the
// fixture (negative updatedAt/at) are made absolute against now.
(async function () {
  const fixture = await (await fetch("fixture.json")).json();
  const params = new URLSearchParams(location.search);
  const now = Date.now();
  const abs = (v) => (typeof v === "number" && v <= 0 ? now + v : v);
  const values = {};
  for (const [id, e] of Object.entries(fixture.values)) {
    values[id] = { ...e, updatedAt: abs(e.updatedAt) };
    if (Array.isArray(e.value)) values[id].value = e.value.map((x) => (x && "at" in x ? { ...x, at: abs(x.at) } : x));
  }
  // Synthetic series: two build times every 20 min over two days, deploys per hour.
  const build = [], deploys = [];
  for (let i = 144; i >= 0; i--) {
    const t = now - i * 20 * 60000;
    build.push({ t, values: { linux: Math.round(410 + 60 * Math.sin(i / 9) + (i % 7) * 6), windows: Math.round(720 + 90 * Math.cos(i / 11) + (i % 5) * 11) } });
  }
  for (let i = 23; i >= 0; i--) deploys.push({ t: now - i * 3600000, v: Math.max(0, Math.round(3 + 2.5 * Math.sin(i / 3) + (i % 4))) });
  values.build_secs = { value: build, updatedAt: now - 30000, updatedBy: { title: "build-bot", machine: "windows11-pro" } };
  values.deploys = { value: deploys, updatedAt: now - 1200000, updatedBy: { title: "deployer", machine: "devbox" } };

  let theme = params.get("theme") === "dark" ? "dark" : "light";
  const out = document.getElementById("out");
  const push = (msg) => window.hirdDashboard.receive(JSON.parse(JSON.stringify(msg)));
  // Echo what the page sends to the window.
  const info = console.info.bind(console);
  console.info = (s, ...rest) => { if (typeof s === "string" && s.startsWith("hird-dashboard:")) out.textContent = s.slice(15, 120); info(s, ...rest); };
  function show(kind) {
    if (kind === "empty") push({ kind: "state", spec: null, values: {}, published: true, rev: 0, theme: fixture.theme[theme] });
    else if (kind === "unavailable") { push({ kind: "theme", theme: fixture.theme[theme] }); push({ kind: "unavailable", text: "The dashboard needs the browser runtime, which is not installed." }); }
    else push({ kind: "state", spec: fixture.spec, values, published: kind !== "settled", rev: 1, theme: fixture.theme[theme] });
  }
  document.querySelectorAll("[data-theme]").forEach((b) => b.addEventListener("click", () => { theme = b.dataset.theme; push({ kind: "theme", theme: fixture.theme[theme] }); }));
  document.querySelectorAll("[data-state]").forEach((b) => b.addEventListener("click", () => show(b.dataset.state)));
  let timer = null, rev = 1;
  document.getElementById("stream").addEventListener("click", () => {
    if (timer) { clearInterval(timer); timer = null; return; }
    timer = setInterval(() => {
      const t = Date.now();
      build.push({ t, values: { linux: 380 + Math.round(Math.random() * 120), windows: 700 + Math.round(Math.random() * 160) } });
      if (build.length > 200) build.shift();
      const by = { title: "build-bot", machine: "arch" };
      push({ kind: "delta", rev: ++rev, values: {
        build_secs: { value: build, updatedAt: t, updatedBy: by },
        open_prs: { value: 10 + Math.round(Math.random() * 8), updatedAt: t, updatedBy: by },
        ci: { value: { level: ["ok", "warn", "error"][rev % 3], text: "run " + rev }, updatedAt: t, updatedBy: by },
      } });
    }, 500);
  });
  show(params.get("state") || "full");
})();
