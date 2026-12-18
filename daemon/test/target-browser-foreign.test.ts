// P750 with a real Chromium-family browser: a tab holding another extension's frame refuses
// chrome.debugger ("Cannot access a chrome-extension:// URL of different extension", measured on
// Edge 158). HIRD opens the address once in a new tab and runs the call there; if that tab is
// refused too it says so in words and opens nothing more. Skips without Edge or Chromium.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { TargetBrowserService } from "../src/browser/service.js";
import { warmBrowser } from "./browser-warm.js";

function repoRoot(): string {
  let dir = path.dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 8; i++) {
    if (fs.existsSync(path.join(dir, "scripts", "build-extension.mjs"))) return dir;
    dir = path.dirname(dir);
  }
  throw new Error("repository root not found");
}

function findBrowser(): string | undefined {
  if (process.env.HIRD_TEST_BROWSER) return process.env.HIRD_TEST_BROWSER;
  if (process.platform !== "linux") return undefined;
  for (const name of ["microsoft-edge-stable", "microsoft-edge", "chromium", "chromium-browser"]) {
    for (const dir of (process.env.PATH ?? "").split(":")) {
      const p = path.join(dir, name);
      try { fs.accessSync(p, fs.constants.X_OK); return p; } catch { /* next */ }
    }
  }
  return undefined;
}

function killProfile(udd: string): void {
  for (const pid of fs.readdirSync("/proc").filter(p => /^\d+$/.test(p))) {
    try {
      const cmd = fs.readFileSync(`/proc/${pid}/cmdline`, "utf8");
      if (cmd.includes(`--user-data-dir=${udd}`)) process.kill(Number(pid), "SIGKILL");
    } catch { /* gone */ }
  }
}

async function until<T>(what: string, f: () => T | Promise<T>, ms = 60_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise(r => setTimeout(r, 200));
  }
}

const browser = findBrowser();

test("a tab another extension's frame holds is reopened once in a new tab; refused twice, it is said", { skip: !browser && "no Edge or Chromium here", timeout: 240_000 }, async (t) => {
  const root = repoRoot();
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-foreign-"));
  const home = path.join(work, "hird"), udd = path.join(work, "profile"), ext = path.join(work, "extension"), inject = path.join(work, "inject");
  fs.mkdirSync(home);
  const build = await import(pathToFileURL(path.join(root, "scripts", "build-extension.mjs")).href);
  for (const [name, data] of build.extensionFiles().entries as [string, Buffer][]) {
    fs.mkdirSync(path.dirname(path.join(ext, name)), { recursive: true });
    fs.writeFileSync(path.join(ext, name), data);
  }
  // Another extension that puts a frame of its own into pages, as password managers and
  // assistants do: on /always every time, on /once only in the first tab of the origin.
  fs.mkdirSync(inject);
  fs.writeFileSync(path.join(inject, "manifest.json"), JSON.stringify({ manifest_version: 3, name: "Frame injector", version: "1",
    content_scripts: [{ matches: ["http://127.0.0.1/*", "http://localhost/*"], js: ["cs.js"], run_at: "document_idle" }],
    web_accessible_resources: [{ resources: ["frame.html"], matches: ["http://127.0.0.1/*", "http://localhost/*"] }] }));
  fs.writeFileSync(path.join(inject, "cs.js"), `
    const once = location.pathname === "/once", always = location.pathname === "/always";
    if (always || (once && !localStorage.getItem("injected" + location.search))) {
      if (once) localStorage.setItem("injected" + location.search, "1");
      const f = document.createElement("iframe"); f.src = chrome.runtime.getURL("frame.html"); document.body.appendChild(f);
    }`);
  fs.writeFileSync(path.join(inject, "frame.html"), "<p>another extension</p>");
  const env = {
    HIRDD_TARGET_BROWSERS: JSON.stringify([{ id: "edge", name: "Test browser", userDataDir: udd, executable: browser,
      args: ["--headless=new", "--no-first-run", "--no-default-browser-check", `--user-data-dir=${udd}`, `--load-extension=${ext},${inject}`,
        ...(process.env.CI ? ["--no-sandbox"] : [])] }]),
  };
  const page = http.createServer((_q, r) => {
    r.writeHead(200, { "content-type": "text/html" });
    r.end("<!doctype html><title>Report</title><h1>Report</h1>");
  });
  await new Promise<void>(r => page.listen(0, "127.0.0.1", r));
  const base = `http://127.0.0.1:${(page.address() as { port: number }).port}`;
  // Another origin, for the refusals: HIRD reopens once per thread and origin.
  const other = `http://localhost:${(page.address() as { port: number }).port}`;
  const service = new TargetBrowserService({ home, env, log: () => {}, broadcast: () => {} });
  t.after(async () => {
    await service.close();
    killProfile(udd);
    page.close();
    fs.rmSync(work, { recursive: true, force: true });
  });
  await service.start();
  const { code } = await service.pair();
  fs.writeFileSync(path.join(ext, "test-pairing.json"), JSON.stringify({ code }));
  // A cold first start is the machine's time, not the pairing's (see warmBrowser).
  await warmBrowser(browser!);
  await service.open("edge", "Default");
  await until("the extension to pair", () => service.available());
  const pairing = service.bridge.pairings()[0].id;
  const conn = service.bridge.connections.get(pairing)!;
  const thread = "thread-1";
  service.grant(pairing, thread);
  const call = (action: any) => service.call({ threadId: thread, action } as any) as Promise<any>;
  const userTab = async (url: string) => {
    await conn.call("tabs.create", { url, active: false });
    return until(`the user's tab at ${url}`, async () => {
      const tabs = (await call({ kind: "list" })).tabs as any[];
      return tabs.find(x => x.url === url && !x.loading)?.tab;
    }, 30_000);
  };

  // The user's tab holds the other extension's frame: HIRD opens its address once, there the
  // frame does not come, and the call runs in the new tab; the agent is told which.
  const once = await userTab(`${base}/once`);
  await new Promise(r => setTimeout(r, 1500));
  const snap = await call({ kind: "snapshot", tab: once });
  assert.match(snap.tree, /heading "Report" level=1/);
  const note = snap.note as string;
  assert.match(note, new RegExp(`^HIRD could not control tab ${once}: another browser extension has put a frame of its own into that page`));
  const fresh = /in a new tab, (tb-[^,]+), and ran this call there/.exec(note)?.[1];
  assert.ok(fresh && fresh !== once, note);

  // Where the frame comes every time, the new tab is refused too: HIRD closes it (it opened it)
  // and says so; the user's tab stays.
  const always = await userTab(`${other}/always`);
  await new Promise(r => setTimeout(r, 1500));
  const before = ((await call({ kind: "list" })).tabs as any[]).length;
  await assert.rejects(call({ kind: "snapshot", tab: always }), /refused that tab too, so HIRD closed it and will not try again/);
  const after = (await call({ kind: "list" })).tabs as any[];
  assert.equal(after.length, before, "the reopened tab is closed; the user's is not");
  assert.ok(after.some(x => x.tab === always), "the user's own tab stays");
  // That origin was tried: words, no new tab.
  await assert.rejects(call({ kind: "snapshot", tab: always }), /already opened a page of http:\/\/localhost:\d+ in a new tab for this thread once/);
  assert.equal(((await call({ kind: "list" })).tabs as any[]).length, before);

  // The user's own cast of such a tab: HIRD opens the address once in a new tab of the thread
  // and says why; where the frame comes every time, it says so and opens nothing more.
  const viewport = { width: 800, height: 600, scale: 1, mobile: false, touch: false };
  const castOnce = await userTab(`${base}/once?cast`);
  await new Promise(r => setTimeout(r, 1500));
  (service as any).own((service as any).tabs.get(castOnce), thread);
  await assert.rejects(service.cast({ threadId: thread, tab: castOnce, cast: "c-0", viewport } as any), /HIRD opened the same address in a new tab of this thread; choose it in the tab strip/);
  const reopened = ((await call({ kind: "list" })).tabs as any[]).filter(x => x.url === `${base}/once?cast` && x.tab !== castOnce);
  assert.equal(reopened.length, 1, "the address opened once in a new tab");
  await service.cast({ threadId: thread, tab: reopened[0].tab, cast: "c-ok", viewport } as any);
  await service.uncast("c-ok");
  // Show again on the refused tab: no second reopen.
  await assert.rejects(service.cast({ threadId: thread, tab: castOnce, cast: "c-0b", viewport } as any), /already opened this address in a new tab once/);
  assert.equal(((await call({ kind: "list" })).tabs as any[]).filter(x => x.url === `${base}/once?cast`).length, 2);
  const castTab = await userTab(`${base}/always?cast`);
  await new Promise(r => setTimeout(r, 1500));
  await call({ kind: "list" });
  (service as any).own((service as any).tabs.get(castTab), thread);
  const n0 = ((await call({ kind: "list" })).tabs as any[]).length;
  await assert.rejects(service.cast({ threadId: thread, tab: castTab, cast: "c-1", viewport } as any), /opened the address in a new tab once, the same happened there, and HIRD closed that tab/);
  assert.equal(((await call({ kind: "list" })).tabs as any[]).length, n0, "the reopened tab that failed too is closed");
});
