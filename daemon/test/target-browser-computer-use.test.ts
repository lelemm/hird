// Agents' pointer tools and pictures (P734) in a real Edge or Chromium, through the extension,
// in a throwaway headless profile. Correctness only: no timing is asserted.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { TargetBrowserService } from "../src/browser/service.js";
import { warmBrowser } from "./browser-warm.js";
import { imageSize } from "../src/browser/observation.js";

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
      if (fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").includes(`--user-data-dir=${udd}`)) process.kill(Number(pid), "SIGKILL");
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

const PAGE = `<!doctype html><title>Pointer page</title><style>
body { margin: 0; height: 3000px; font: 16px sans-serif }
#b { position: absolute; left: 40px; top: 40px; width: 120px; height: 60px; background: #ccc }
#b:hover { background: rgb(0, 200, 0) }
#d { position: absolute; left: 200px; top: 40px; width: 300px; height: 200px; background: #eef }
#p { position: absolute; left: 20px; top: 300px; margin: 0 }
</style><div id=b>button</div><div id=d>drag</div><p id=p>alpha beta gamma</p><script>
window.seen = [];
for (const t of ["pointerdown", "pointerup", "click", "dblclick", "contextmenu", "auxclick", "wheel", "pointermove"])
  addEventListener(t, e => seen.push({ t: e.type, trusted: e.isTrusted, button: e.button, buttons: e.buttons, detail: e.detail, target: e.target.id }), true);
</script>`;

const browser = findBrowser();

test("agents click with any button and count, hover, scroll, drag and act on pictures, with trusted input", { skip: !browser && "no Edge or Chromium here", timeout: 240_000 }, async (t) => {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-cu-"));
  const home = path.join(work, "hird"), udd = path.join(work, "profile"), ext = path.join(work, "extension");
  fs.mkdirSync(home);
  const build = await import(pathToFileURL(path.join(repoRoot(), "scripts", "build-extension.mjs")).href);
  for (const [name, data] of build.extensionFiles().entries as [string, Buffer][]) {
    fs.mkdirSync(path.dirname(path.join(ext, name)), { recursive: true });
    fs.writeFileSync(path.join(ext, name), data);
  }
  const env = {
    HIRDD_TARGET_BROWSERS: JSON.stringify([{ id: "edge", name: "Test browser", userDataDir: udd, executable: browser,
      args: ["--headless=new", "--no-first-run", "--no-default-browser-check", `--user-data-dir=${udd}`, `--load-extension=${ext}`,
        ...(process.env.CI ? ["--no-sandbox"] : [])] }]),
  };
  const page = http.createServer((_q, r) => { r.writeHead(200, { "content-type": "text/html" }); r.end(PAGE); });
  await new Promise<void>(r => page.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${(page.address() as { port: number }).port}/`;
  const service = new TargetBrowserService({ home, env, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); killProfile(udd); page.close(); fs.rmSync(work, { recursive: true, force: true }); });
  await service.start();
  const { code } = await service.pair();
  fs.writeFileSync(path.join(ext, "test-pairing.json"), JSON.stringify({ code }));
  // A cold first start is the machine's time, not the pairing's (see warmBrowser).
  await warmBrowser(browser!);
  await service.open("edge", "Default");
  await until("the extension to pair", () => service.available());
  service.authorize = async (threadId, ask) => { service.grant(ask.pairing, threadId); };
  const call = (action: any) => service.call({ threadId: "thread-1", action } as any) as Promise<any>;
  const tab = (await call({ kind: "open", url })).tab;
  const seen = async () => (await call({ kind: "eval", tab, expression: "seen.splice(0)" })).value as any[];
  const value = async (expression: string) => (await call({ kind: "eval", tab, expression })).value;
  await seen();
  // The browser's own "debugging this browser" bar may still be appearing and shrink the page.
  let last = "";
  await until("the visible page to keep its size", async () => {
    const now = String(await value("innerWidth + 'x' + innerHeight"));
    const same = now === last;
    last = now;
    if (!same) await new Promise(r => setTimeout(r, 1000));
    return same;
  });

  // A CSS-sized JPEG with its observation.
  const shot = await call({ kind: "screenshot", tab, format: "jpeg" });
  const o = shot.observation;
  assert.equal(shot.format, "jpeg");
  assert.deepEqual(imageSize(shot.data), o.image);
  assert.deepEqual(o.image, o.area, "one image pixel per CSS pixel");
  assert.ok(o.area.width >= o.viewport.width && o.area.height >= o.viewport.height, "the whole viewport, scrollbars included");
  assert.deepEqual(o.scroll, { x: 0, y: 0 });

  // Hover is real: :hover applies.
  await call({ kind: "move", tab, x: 100, y: 70, observation: o.id });
  assert.equal(await value("getComputedStyle(document.getElementById('b')).backgroundColor"), "rgb(0, 200, 0)");

  // A double click is two pairs, fires dblclick and selects a word; a triple selects the paragraph.
  await seen();
  await call({ kind: "pointerClick", tab, x: 100, y: 70, count: 2, observation: o.id });
  const dbl = await seen();
  assert.deepEqual(dbl.filter(e => e.t === "click" || e.t === "dblclick").map(e => [e.t, e.detail, e.trusted]),
    [["click", 1, true], ["click", 2, true], ["dblclick", 2, true]]);
  await call({ kind: "pointerClick", tab, x: 30, y: 310, count: 2 });
  assert.equal(await value("getSelection().toString()"), "alpha");
  await call({ kind: "pointerClick", tab, x: 30, y: 310, count: 3 });
  assert.match(await value("getSelection().toString()"), /^alpha beta gamma\s*$/);

  // Right and middle buttons.
  await seen();
  await call({ kind: "pointerClick", tab, x: 100, y: 70, button: "right" });
  await call({ kind: "pointerClick", tab, x: 100, y: 70, button: "middle" });
  const buttons = await seen();
  assert.ok(buttons.some(e => e.t === "contextmenu" && e.trusted && e.button === 2), JSON.stringify(buttons));
  assert.ok(buttons.some(e => e.t === "auxclick" && e.trusted && e.button === 1), JSON.stringify(buttons));

  // A drag holds the button through its moves and releases at the end.
  await seen();
  await call({ kind: "drag", tab, path: [{ x: 220, y: 60 }, { x: 400, y: 150 }, { x: 450, y: 200 }] });
  const dragged = await seen();
  const held = dragged.filter(e => e.t === "pointermove" && e.buttons === 1);
  assert.ok(held.length >= 5 && held.every(e => e.trusted), JSON.stringify(dragged));
  assert.equal(dragged.filter(e => e.t === "pointerup").length, 1);
  assert.equal(await value("navigator.webdriver"), false);

  // A wheel scrolls; the old picture is then out of date and refused, and observe gives a new one.
  const after = await call({ kind: "scroll", tab, x: 300, y: 300, dy: 400, observe: true });
  assert.ok(after.picture?.observation, "a new picture after the scroll");
  assert.ok(after.picture.observation.scroll.y > 0, JSON.stringify(after.picture.observation));
  assert.ok(Number(await value("scrollY")) > 0);
  await seen();
  await assert.rejects(call({ kind: "pointerClick", tab, x: 100, y: 70, observation: o.id }), /out of date: the page scrolled from 0,0 to 0,\d+/);
  assert.deepEqual((await seen()).filter(e => e.t !== "pointermove"), [], "nothing was clicked");
  // The new picture works.
  await call({ kind: "move", tab, x: 10, y: 10, observation: after.picture.observation.id });

  // A navigation makes it out of date too.
  await call({ kind: "navigate", tab, url: url + "?again" });
  await assert.rejects(call({ kind: "move", tab, x: 10, y: 10, observation: after.picture.observation.id }), /out of date: the page (loaded a new document|moved to)/);
  await assert.rejects(call({ kind: "move", tab, x: 5000, y: 10 }), /outside the visible page/);
});
