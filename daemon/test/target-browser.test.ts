// The browser on the target (P638) with a real Chromium-family browser and HIRD's extension,
// loaded into a throwaway profile: pairing, placing the profile, opening a profile that is not
// running, the agents' tools, refusals, and reconnecting after `hirdd` restarts.
//
// Needs a browser that still loads an unpacked extension from the command line (Microsoft Edge
// or Chromium; branded Chrome stopped in version 137). Without one the browser tests skip.
// HIRD_TEST_BROWSER names the program explicitly.
import { PASSKEY_EXTENSION_UPDATE, PASSKEY_NOTICE } from "../src/browser/passkeys.js";
import { test } from "node:test";
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { warmBrowser } from "./browser-warm.js";
import { unzipSync } from "fflate";
import { WebSocket } from "ws";
import { address, consoleEntries, keyEvents, networkEntries } from "../src/browser/actions.js";
import { base32, codeId } from "../src/browser/bridge.js";
import { EXTENSION_ID, TargetBrowserService } from "../src/browser/service.js";

// ── Pure parts ─────────────────────────────────────────────────────────────────────────────

test("addresses follow the window's rules", () => {
  assert.equal(address("5173"), "http://localhost:5173/");
  assert.equal(address(":8080"), "http://localhost:8080/");
  assert.equal(address("example.com/a"), "http://example.com/a");
  assert.throws(() => address("file:///etc/passwd"), /HTTP or HTTPS/);
  assert.throws(() => address("0"), /Invalid port/);
});

test("key names become down and up events, as in the window", () => {
  const [down, up] = keyEvents("Control+Shift+a");
  assert.deepEqual(down, { type: "rawKeyDown", key: "a", code: "KeyA", windowsVirtualKeyCode: 65, modifiers: 10 });
  assert.equal(up.type, "keyUp");
  assert.equal(keyEvents("Enter")[0].text, "\r");
  assert.equal(keyEvents("Control++")[0].key, "+");
  assert.throws(() => keyEvents("Hyper+x"), /Unknown modifier/);
});

test("console and network read after the cursor", () => {
  const events: any = [
    [1, { method: "Runtime.consoleAPICalled", params: { type: "log", args: [{ value: "hi" }, { value: 2 }] } }],
    [2, { method: "Network.requestWillBeSent", params: { requestId: "r", request: { url: "http://x/", method: "GET" }, timestamp: 1 } }],
    [3, { method: "Network.responseReceived", params: { requestId: "r", response: { status: 200 } } }],
    [4, { method: "Network.loadingFinished", params: { requestId: "r", timestamp: 1.25 } }],
    [5, { method: "Runtime.exceptionThrown", params: { exceptionDetails: { exception: { description: "Error: boom" } } } }],
  ];
  assert.deepEqual(consoleEntries(events, 0), { entries: [{ level: "log", text: "hi 2" }, { level: "exception", text: "Error: boom" }], cursor: 5 });
  assert.deepEqual(consoleEntries(events, 4).entries, [{ level: "exception", text: "Error: boom" }]);
  assert.deepEqual(networkEntries(events, 0).entries, [{ url: "http://x/", method: "GET", status: 200, durationMs: 250 }]);
  assert.deepEqual(networkEntries(events, 4).entries, []);
});

test("the packaged extension keeps hirdd's id across builds", async () => {
  const build = await import(pathToFileURL(path.join(repoRoot(), "scripts", "build-extension.mjs")).href);
  for (const id of ["1005", "1006"]) {
    const { entries, version, versionName } = build.extensionFiles(id);
    const zip = unzipSync(build.storedZip(entries));
    const manifest = JSON.parse(Buffer.from(zip["manifest.json"]).toString("utf8"));
    assert.equal(manifest.version, version);
    assert.equal(manifest.version_name, versionName);
    assert.equal(build.extensionId(manifest.key), EXTENSION_ID);
  }
});

// ── The listener ───────────────────────────────────────────────────────────────────────────

function hmac(key: string, message: string): string {
  return createHmac("sha256", key).update(message).digest("hex");
}

test("the listener refuses other origins, wrong codes and wrong proofs, and stays on loopback", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  await service.start();
  assert.equal((await service.list()).listener.listening, false, "nothing paired: not listening");
  const { code } = await service.pair();
  const [, port, secret] = code.split(":");
  const list = await service.list();
  assert.equal(list.listener.listening, true);
  assert.equal(list.listener.port, Number(port));
  assert.deepEqual(list.extensionIds, [EXTENSION_ID]);

  // A page or a local program without the extension's origin is refused at the upgrade.
  const noOrigin = new WebSocket(`ws://127.0.0.1:${port}/hird-browser`);
  const refused = await new Promise<number>(r => { noOrigin.on("unexpected-response", (_q, res) => r(res.statusCode ?? 0)); noOrigin.on("error", () => r(-1)); });
  assert.equal(refused, 401);

  const dial = () => new WebSocket(`ws://127.0.0.1:${port}/hird-browser`, { origin: `chrome-extension://${EXTENSION_ID}` });
  const next = (ws: WebSocket) => new Promise<any>(r => ws.once("message", d => r(JSON.parse(String(d)))));

  // An unknown code is refused before any proof is given.
  const a = dial();
  await new Promise(r => a.on("open", r));
  a.send(JSON.stringify({ t: "hello", v: 1, mode: "pairing", nonce: "n".repeat(32), codeId: codeId(base32(Buffer.alloc(20))) }));
  assert.equal((await next(a)).t, "refused");
  a.close();

  // The right code but a wrong proof: hirdd proved itself, the impostor cannot.
  const b = dial();
  await new Promise(r => b.on("open", r));
  b.send(JSON.stringify({ t: "hello", v: 1, mode: "pairing", nonce: "m".repeat(32), codeId: codeId(secret) }));
  const challenge = await next(b);
  assert.equal(challenge.t, "challenge");
  assert.equal(challenge.proof, hmac(secret, `hirdd|${"m".repeat(32)}|${challenge.nonce}`));
  b.send(JSON.stringify({ t: "auth", proof: "0".repeat(64), instance: "x" }));
  assert.equal((await next(b)).t, "refused");
  b.close();

  // The pairing file is user-only.
  if (process.platform !== "win32") assert.equal(fs.statSync(path.join(home, "target-browser.json")).mode & 0o777, 0o600);
});

// ── With a real browser ────────────────────────────────────────────────────────────────────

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

/** Ends every process started with this profile folder (the browser starts detached). */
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

test("a paired profile serves agents' browser tools, and comes back after hirdd restarts", { skip: !browser && "no Edge or Chromium here", timeout: 240_000 }, async (t) => {
  const root = repoRoot();
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-browser-"));
  const home = path.join(work, "hird"), udd = path.join(work, "profile"), ext = path.join(work, "extension");
  fs.mkdirSync(home);
  // The extension as the release builds it, plus the test pairing file.
  const build = await import(pathToFileURL(path.join(root, "scripts", "build-extension.mjs")).href);
  for (const [name, data] of build.extensionFiles().entries as [string, Buffer][]) {
    fs.mkdirSync(path.dirname(path.join(ext, name)), { recursive: true });
    fs.writeFileSync(path.join(ext, name), data);
  }
  const env = {
    HIRDD_TARGET_BROWSERS: JSON.stringify([{ id: "edge", name: "Test browser", userDataDir: udd, executable: browser,
      args: ["--headless=new", "--no-first-run", "--no-default-browser-check", `--user-data-dir=${udd}`, `--load-extension=${ext}`,
        // CI runners (Ubuntu 24.04) forbid the unprivileged user namespaces Chromium's sandbox needs.
        ...(process.env.CI ? ["--no-sandbox", `--enable-logging=stderr`, `--log-file=${path.join(work, "browser.log")}`] : [])] }]),
  };
  // Run at document start in the top page and in a cross-site iframe.
  const checkPasskeys = `async () => {
    const auth = globalThis.PublicKeyCredential;
    const get = { challenge: new Uint8Array(32), timeout: 60000 };
    const create = { ...get, rp: { name: "HIRD test" }, user: { id: new Uint8Array([1]), name: "test", displayName: "Test" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }] };
    const result = await Promise.race([
      Promise.all([
        navigator.credentials.get({ publicKey: get }).catch(e => e.name),
        navigator.credentials.get({ publicKey: get, mediation: "conditional" }).catch(e => e.name),
        navigator.credentials.create({ publicKey: create }).catch(e => e.name),
        navigator.credentials.create({ password: { id: "test", password: "synthetic" } }).then(c => c?.type).catch(e => e.name),
      ]),
      new Promise(resolve => setTimeout(() => resolve("still waiting for browser"), 1000)),
    ]);
    return [typeof auth, (await auth?.isConditionalMediationAvailable()) ?? false, result];
  }`;
  const blocked = ["undefined", false, ["NotAllowedError", "NotAllowedError", "NotAllowedError", "password"]];
  const checked = new Map<string, unknown>();
  let restored = false;
  // A page for the tools.
  const page = http.createServer((q, r) => {
    if (q.url === "/ping") { r.end("pong"); return; }
    const request = new URL(q.url!, "http://localhost");
    if (request.pathname === "/checked") {
      checked.set(request.searchParams.get("from")!, JSON.parse(request.searchParams.get("result")!));
      r.end();
      return;
    }
    if (request.pathname === "/restored") { restored = true; r.end(); return; }
    r.writeHead(200, { "content-type": "text/html" });
    if (request.pathname === "/passkeys" || request.pathname === "/passkey-frame") {
      const name = request.pathname;
      const iframe = name === "/passkeys" ? `<iframe src="http://localhost:${(page.address() as { port: number }).port}/passkey-frame" allow="publickey-credentials-get *; publickey-credentials-create *"></iframe>` : "";
      r.end(`<!doctype html><title>Passkeys</title><script>
        (${checkPasskeys})().then(result => fetch('/checked?from=${name}&result=' + encodeURIComponent(JSON.stringify(result))));
      </script>${iframe}`);
      return;
    }
    r.end(`<!doctype html><meta name=viewport content="width=device-width,initial-scale=1"><title>Spike page</title><h1>Hello</h1><input id=name placeholder="Your name"><button onclick="document.title='clicked'">Go</button>
<script>console.log('page says hi'); fetch('/ping');</script>`);
  });
  await new Promise<void>(r => page.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${(page.address() as { port: number }).port}/`;

  const log = (l: string) => { if (process.env.HIRD_TEST_VERBOSE) console.error(l); };
  const notes: { method: string; params: any }[] = [];
  let acking = false;
  // A client draws its pictures in order, one at a time, and acknowledges each once drawn. The
  // cast ignores an acknowledgement that arrives while it is still handling the previous one, so
  // they go out one after another, as from one client connection.
  let acks = Promise.resolve();
  const frameAck = (cast: string, seq: number) => (acks = acks.then(() => service.frameAck(cast, seq)).catch(() => {}));
  const broadcast = (method: string, params: any) => {
    notes.push({ method, params });
    if (acking && method === "targetBrowser/frame") setTimeout(() => void frameAck(params.cast, params.seq), 10);
  };
  let service = new TargetBrowserService({ home, env, log, broadcast });
  t.after(async () => {
    await service.close();
    killProfile(udd);
    page.close();
    fs.rmSync(work, { recursive: true, force: true });
  });
  await service.start();
  const { code } = await service.pair();
  fs.writeFileSync(path.join(ext, "test-pairing.json"), JSON.stringify({ code }));

  // The profile is not running: HIRD starts it with --profile-directory and its extension pairs.
  // A cold first start is the machine's time, not the pairing's (see warmBrowser).
  await warmBrowser(browser!);
  await service.open("edge", "Default");
  await until("the extension to pair", () => service.available());
  const placed = await until("the profile to be placed", async () => {
    const l = await service.list();
    const row = l.browsers.find(b => b.id === "edge")?.profiles.find(p => p.dir === "Default");
    return row?.pairing && row.connected ? row : undefined;
  }, 30_000);
  assert.ok(placed);
  assert.equal(placed.extension, "installed");
  assert.deepEqual(placed.pairing!.grants, [], "no thread may use it yet");
  assert.match(placed.pairing!.browserVersion ?? "", /\d+\./);
  assert.equal(service.bridge.connections.get(placed.pairing!.id)?.info.passkeyGuard, true);
  assert.equal(service.bridge.connections.get(placed.pairing!.id)?.info.tabGroup, true);

  // The agents' tools. Listing needs no permission; the first tool beyond it asks the user (P680).
  const thread = "thread-1";
  const asked: any[] = [];
  service.authorize = async (threadId, ask) => { asked.push({ threadId, ...ask }); service.grant(ask.pairing, threadId); };
  const call = (action: any) => service.call({ threadId: thread, action } as any) as Promise<any>;
  const opened = await call({ kind: "open", url });
  assert.equal(opened.kind, "open");
  assert.equal(opened.title, "Spike page");
  assert.equal(opened.loading, false);
  const tab = opened.tab;
  assert.match(tab, /^tb-/);
  assert.equal(asked.length, 1);
  assert.equal(asked[0].threadId, thread);
  assert.match(asked[0].summary, /^Open http:\/\/127\.0\.0\.1:\d+\/ in a new tab\. HIRD asks about this profile because/);
  assert.equal(asked[0].browser, (await service.list()).browsers.find(b => b.id === "edge")!.name, "the request names the browser");
  const listed = (await call({ kind: "list" })).tabs;
  assert.ok(listed.some((x: any) => x.tab === tab && x.title === "Spike page"), "the agent's tab is listed");
  assert.deepEqual(Object.keys(listed[0]).sort(), ["loading", "tab", "title", "url"], "titles and addresses only");
  const other = (await service.call({ threadId: "someone-else", action: { kind: "list" } } as any) as any).tabs;
  assert.ok(other.some((x: any) => x.tab === tab), "any thread here may list the profile's tabs");
  await assert.rejects(service.call({ threadId: "someone-else", action: { kind: "snapshot", tab } } as any), /There is no tab/, "but not drive another thread's tab");

  const snap = (await call({ kind: "snapshot", tab })).tree as string;
  assert.match(snap, /heading "Hello" level=1/);
  const textbox = /textbox "Your name"[^\n]*\[ref=(e\d+)\]/.exec(snap)?.[1];
  const button = /button "Go" \[ref=(e\d+)\]/.exec(snap)?.[1];
  assert.ok(textbox && button, snap);
  await call({ kind: "type", tab, ref: textbox, text: "olá" });
  assert.equal((await call({ kind: "eval", tab, expression: "document.getElementById('name').value" })).value, "olá");
  await call({ kind: "press", tab, key: "Backspace" });
  assert.equal((await call({ kind: "eval", tab, expression: "document.getElementById('name').value" })).value, "ol");
  await call({ kind: "click", tab, ref: button });
  assert.equal((await call({ kind: "eval", tab, expression: "document.title" })).value, "clicked");
  assert.equal((await call({ kind: "eval", tab, expression: "navigator.webdriver" })).value, false, "the page does not see automation");
  await assert.rejects(call({ kind: "eval", tab, expression: "(() => { throw new Error('nope') })()" }), /nope/);

  const consoleRead = await call({ kind: "console", tab });
  assert.equal(consoleRead.kind, "console");
  const network = await call({ kind: "network", tab });
  assert.ok(network.entries.some((e: any) => e.url.endsWith("/ping") && e.status === 200), JSON.stringify(network));

  const shot = await call({ kind: "screenshot", tab });
  assert.ok(Buffer.from(shot.data, "base64").subarray(0, 8).equals(Buffer.from("89504e470d0a1a0a", "hex")));
  const navigated = await call({ kind: "navigate", tab, url: url + "?again" });
  assert.equal(navigated.url, url + "?again");
  assert.equal(navigated.loading, false);
  const reloaded = await call({ kind: "navigate", tab, history: "reload" });
  assert.equal(reloaded.kind, "navigate");

  // The user's side (slice 2): a thread uses this profile, the user opens a tab, it is cast to a
  // phone-sized client, and taps and text reach the page.
  const pairingId = placed.pairing!.id;
  const thread2 = "thread-2";
  assert.equal((await service.use(thread2, pairingId)).pairing, pairingId);
  const opened2 = await service.userTab(thread2, { kind: "open", url: url + "?cast" } as any);
  assert.equal(opened2.tabs.length, 1);
  const castTab = opened2.tabs[0].tab;
  {
    // HIRD's tabs gather in one "HIRD" group (P736): the agent's tab and this one share it.
    const conn = service.bridge.connections.get(placed.pairing!.id)!;
    const ids = [...(service as any).tabs.values()].filter((x: any) => x.name === castTab || x.name === tab).map((x: any) => x.tabId);
    const groups = await Promise.all(ids.map(async (tabId: number) => (await conn.call("tabs.get", { tabId })).groupId));
    assert.ok(groups[0] >= 0 && groups.every((g: number) => g === groups[0]), `one HIRD group (${groups})`);
    assert.equal((await conn.call("tabs.groupHird", { tabId: ids[0] })).title, "HIRD", "named, and found again by its name");
    // Two tabs grouped at the same moment end up in that one group, not in two "HIRD" groups.
    const extra = await Promise.all([0, 1].map(() => conn.call("tabs.create", { url: "about:blank", active: false })));
    const both = await Promise.all(extra.map((t: any) => conn.call("tabs.groupHird", { tabId: t.tabId })));
    assert.deepEqual(both.map((g: any) => g.groupId), [groups[0], groups[0]], "grouped together, one group");
    await Promise.all(extra.map((t: any) => conn.call("tabs.remove", { tabId: t.tabId })));
  }
  await until("the user's tab to load", () => notes.some(n => n.method === "targetBrowser/tabsChanged" && n.params.threadId === thread2
    && n.params.tabs[0]?.title === "Spike page" && !n.params.tabs[0].loading));
  // Read past HIRD's agent path, which would itself turn focus emulation on.
  const rawTab = () => [...(service as any).tabs.values()].find((x: any) => x.name === castTab).tabId;
  const focusOf = async () => (await service.bridge.connections.get(placed.pairing!.id)!.call("debugger.send", {
    tabId: rawTab(), method: "Runtime.evaluate", params: { expression: "document.visibilityState + ' ' + document.hasFocus()", returnByValue: true },
  })).result.value;
  assert.equal(await focusOf(), "hidden false", "an inactive tab in the profile's window (P733)");
  await service.cast({ cast: "c1", threadId: thread2, tab: castTab, viewport: { width: 412, height: 700, scale: 2, mobile: true, touch: true } } as any);
  assert.equal(await focusOf(), "visible true", "while cast, the page draws as if it were in front (P732)");
  const frame = (await until("a frame", () => notes.find(n => n.method === "targetBrowser/frame" && n.params.cast === "c1")))!;
  assert.ok(Buffer.from(frame.params.data, "base64").subarray(0, 2).equals(Buffer.from([0xff, 0xd8])), "a JPEG");
  assert.equal((await service.call({ threadId: thread2, action: { kind: "eval", tab: castTab, expression: "innerWidth + 'x' + navigator.maxTouchPoints" } } as any) as any).value, "412x5",
    "the page lays out at the client's size, with touch");
  // Let the page finish resizing while the first frame is still with the client. Edge
  // may discard the update and leave a static page frozen until the next interaction.
  await service.input({ cast: "c1", samples: [], viewport: { width: 950, height: 800, scale: 2, mobile: true, touch: true } });
  await new Promise(resolve => setTimeout(resolve, 520));
  // The client finishes drawing the first frame, then draws whatever arrived behind it (with two
  // frames in flight the browser may already have sent one, perhaps from before the resize).
  acking = true;
  await frameAck("c1", frame.params.seq);
  for (const n of notes.filter(n => n.method === "targetBrowser/frame" && n.params.cast === "c1" && n.params.seq > frame.params.seq)) {
    if (process.env.HIRD_TEST_VERBOSE) console.error(`frame behind the first: ${n.params.seq} ${n.params.width}x${n.params.height}`);
    await frameAck("c1", n.params.seq);
  }
  await until("the larger picture without another tap", () => notes.some(n => n.method === "targetBrowser/frame"
    && n.params.cast === "c1" && n.params.seq > frame.params.seq && n.params.width === 950 && n.params.height === 800));
  const box = (await service.call({ threadId: thread2, action: { kind: "eval", tab: castTab, expression: "JSON.stringify(document.getElementById('name').getBoundingClientRect())" } } as any) as any).value;
  const r = JSON.parse(box);
  const at = { x: r.x + 5, y: r.y + r.height / 2 };
  const t0 = 100;
  await service.input({ cast: "c1", samples: [
    { kind: "touch", touch: { t: t0, kind: "down", points: [{ id: 0, ...at }], modifiers: 0 } },
    { kind: "touch", touch: { t: t0 + 60, kind: "up", points: [], modifiers: 0 } },
  ] } as any);
  await until("focus in the field", () => notes.some(n => n.method === "targetBrowser/castState" && n.params.cast === "c1" && n.params.editable === true));
  await service.input({ cast: "c1", samples: [{ kind: "text", text: { t: t0 + 400, text: "oi", composing: false } }] } as any);
  await until("the text in the page", async () => (await service.call({ threadId: thread2, action: { kind: "eval", tab: castTab, expression: "document.getElementById('name').value" } } as any) as any).value === "oi");
  const before = notes.filter(n => n.method === "targetBrowser/frame" && n.params.cast === "c1").length;
  await until("a new frame after the client's acknowledgement", () => notes.filter(n => n.method === "targetBrowser/frame" && n.params.cast === "c1").length > before);
  assert.equal((await service.call({ threadId: thread2, action: { kind: "eval", tab: castTab, expression: "navigator.webdriver" } } as any) as any).value, false);
  const castEval = (expression: string) => service.call({ threadId: thread2, action: { kind: "eval", tab: castTab, expression } } as any) as Promise<any>;
  await service.userTab(thread2, { kind: "navigate", tab: castTab, url: url + "passkeys" } as any);
  await until("the passkey checks in both frames", () => checked.size === 2, 15_000);
  assert.deepEqual(checked.get("/passkeys"), blocked);
  assert.deepEqual(checked.get("/passkey-frame"), blocked);
  const reports = () => notes.filter(n => n.method === "targetBrowser/castState" && n.params.cast === "c1" && n.params.notice);
  await until("a notice on the cast", () => reports().length, 5000);
  assert.deepEqual(reports().map(n => n.params.notice), [PASSKEY_NOTICE]);

  await castEval(`void setInterval(async () => {
    if (typeof PublicKeyCredential === 'function' && await PublicKeyCredential.isConditionalMediationAvailable()) fetch('/restored');
  }, 100)`);
  const castTabId = [...(service as any).tabs.values()].find((x: any) => x.name === castTab).tabId;
  const castConnection = service.bridge.connections.get(pairingId)!;
  await castConnection.call("debugger.detach", { tabId: castTabId });
  await until("the same document to regain native WebAuthn after detach", () => restored, 4000);
  // An updated extension still understands an older hirdd's attach operation.
  await castConnection.call("debugger.attach", { tabId: castTabId });
  const legacy = await castConnection.call("debugger.send", {
    tabId: castTabId, method: "Runtime.evaluate", params: { expression: "typeof PublicKeyCredential", returnByValue: true },
  });
  assert.equal(legacy.result.value, "function");
  assert.equal(await focusOf(), "hidden false", "a lost debugger took focus emulation with it");
  await castConnection.call("debugger.detach", { tabId: castTabId });
  // Address suggestions (P737): the extension offers the profile's history, read-only.
  assert.equal(castConnection.info.historySuggest, true);
  const suggested = await service.suggest({ threadId: thread2, tab: castTab, text: "127.0" });
  assert.ok(suggested.suggestions.some(s => s.url === url), "the agent's first page is known only to history");
  assert.ok(suggested.suggestions.some(s => s.url === url + "passkeys"));
  assert.equal(new Set(suggested.suggestions.map(s => s.url)).size, suggested.suggestions.length, "one row per address");
  assert.deepEqual((await service.suggest({ threadId: thread2, tab: castTab, text: "no-such-host-zz" })).suggestions, []);
  await service.uncast("c1");
  // Stopping closes the thread's tabs there, as a host handoff does.
  assert.deepEqual((await service.use(thread2, undefined)).tabs, []);

  // hirdd restarts: the extension finds the same port and secret, by itself. Losing hirdd, it
  // let go of every tab it held under the debugger (nothing could undo HIRD's settings there).
  const heldTab = [...(service as any).tabs.values()].find((x: any) => x.attached)?.tabId;
  await service.close();
  service = new TargetBrowserService({ home, env, log, broadcast });
  await service.start();
  await until("the extension to come back", () => service.available(), 90_000);
  assert.notEqual(heldTab, undefined, "a tab was held when hirdd stopped");
  const conn = [...service.bridge.connections.values()][0]!;
  await assert.rejects(conn.call("debugger.detach", { tabId: heldTab }), /not attached|No/i, "already released");
  assert.equal((await service.call({
    threadId: thread, action: { kind: "eval", tab, expression: "typeof PublicKeyCredential" },
  } as any) as any).value, "undefined", "reattaching the same tab reinstalls suppression");
  // The grant outlives the restart: no request this time (the new service has no way to ask).
  const again = await service.call({ threadId: thread, action: { kind: "open", url } } as any) as any;
  assert.equal(again.title, "Spike page");
  await service.call({ threadId: thread, action: { kind: "close", tab: again.tab } } as any);
  assert.ok(!((await service.call({ threadId: thread, action: { kind: "list" } } as any)) as any).tabs.some((x: any) => x.tab === again.tab));

  // Forgetting the pairing disconnects the profile; the listener stops.
  const port = (await service.list()).listener.port!;
  const pairing = (await service.list()).browsers.flatMap(b => b.profiles).find(p => p.pairing)!.pairing!.id;
  service.unpair(pairing);
  await until("the profile to disconnect", () => !service.available());
  assert.equal((await service.list()).listener.listening, false);

  // Something else takes the port and claims to be ready without proving anything: the
  // extension carries out nothing for it.
  await service.close();
  const { WebSocketServer } = await import("ws");
  const impostor = new WebSocketServer({ host: "127.0.0.1", port, path: "/hird-browser" });
  const heard: any[] = [];
  impostor.on("connection", sock => {
    sock.on("message", d => heard.push(JSON.parse(String(d))));
    sock.send(JSON.stringify({ t: "ready" }));
    sock.send(JSON.stringify({ t: "call", id: 1, op: "tabs.query", args: {} }));
    sock.send(JSON.stringify({ t: "paired", pairing: "p-evil", secret: "evil" }));
  });
  try {
    await until("the extension to dial the impostor", () => heard.some(m => m.t === "hello"), 60_000);
    await new Promise(r => setTimeout(r, 2000));
    assert.ok(!heard.some(m => m.t === "result"), "no operation was carried out for an unproven server");
  } finally {
    impostor.close();
  }
});

test("a tab that cannot be driven leaves nothing behind, and a revoked thread is refused on its tabs", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const calls: string[] = [];
  let refuseAttach = true;
  const pairing = { id: "p-test", secret: "s", pairedAt: 0, grants: [{ threadId: "th", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const fake = Object.assign(new (await import("node:events")).EventEmitter(), {
    pairing, info: { passkeyGuard: true, instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string) => {
      calls.push(op);
      if (op === "windows.create") return { windowId: 9, tabs: [{ tabId: 5, url: "about:blank", title: "" }] };
      if (op === "debugger.attachWithPasskeyGuard" && refuseAttach) throw new Error("Cannot attach to this target.");
      if (op === "tabs.update") setTimeout(() => (service as any).onEvent(fake, { name: "tabs.updated", tabId: 5, url: "http://x/", title: "X", status: "complete" }), 5);
      return {};
    },
  });
  service.bridge.connections.set("p-test", fake as any);
  await assert.rejects(service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any), /would not let HIRD drive/);
  assert.ok(calls.includes("tabs.remove"), "the window is closed again");
  assert.equal(service.servesThread("th"), false, "and the thread is not held there");

  refuseAttach = false;
  const opened = await service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any) as any;
  assert.equal(service.servesThread("th"), true);
  service.revoke("p-test", "th");
  await assert.rejects(service.call({ threadId: "th", action: { kind: "eval", tab: opened.tab, expression: "1" } } as any), /has not allowed/);
});

test("a reconnected profile's tabs are checked again: closed ones are forgotten, the rest refreshed", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0, grants: [{ threadId: "th", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const { EventEmitter } = await import("node:events");
  let windowId = 10;
  const first = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string) => {
      if (op === "windows.create") { windowId += 1; return { windowId, tabs: [{ tabId: windowId * 10, url: "about:blank", title: "" }] }; }
      if (op === "tabs.update") { const id = windowId * 10; setTimeout(() => (service as any).onEvent(first, { name: "tabs.updated", tabId: id, url: "http://x/", title: "X", status: "complete" }), 5); }
      return {};
    },
  });
  service.bridge.connections.set("p-test", first as any);
  const a = await service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any) as any;
  const b = await service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any) as any;

  // While the extension was away, the user closed tab a and moved tab b elsewhere.
  first.emit("close");
  let release!: () => void;
  const gate = new Promise<void>(r => { release = r; });
  const second = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string) => {
      if (op === "tabs.query") { await gate; return [{ tabId: 120, windowId: 12, url: "http://moved/", title: "Moved", status: "complete" }]; }
      return {};
    },
  });
  service.bridge.connections.set("p-test", second as any);
  service.bridge.emit("connected", second);
  const listed = service.call({ threadId: "th", action: { kind: "list" } } as any);
  release();
  const tabs = ((await listed) as any).tabs;
  assert.deepEqual(tabs.map((x: any) => [x.tab, x.url, x.title]), [[b.tab, "http://moved/", "Moved"]]);
  assert.notEqual(a.tab, b.tab);
  await assert.rejects(service.call({ threadId: "th", action: { kind: "eval", tab: a.tab, expression: "1" } } as any), /tab/i);
});

test("a tab dragged to another window outlives its first window; a removed tab is forgotten", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0, grants: [{ threadId: "th", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const { EventEmitter } = await import("node:events");
  let gone = false;
  const conn = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string) => {
      if (op === "windows.create") return { windowId: 9, tabs: [{ tabId: 5, url: "about:blank", title: "" }] };
      if (op === "tabs.query") return gone ? [] : [{ tabId: 5, windowId: 12, url: "http://x/", title: "X", status: "complete" }];
      if (op === "tabs.update") setTimeout(() => (service as any).onEvent(conn, { name: "tabs.updated", tabId: 5, url: "http://x/", title: "X", status: "complete" }), 5);
      return {};
    },
  });
  service.bridge.connections.set("p-test", conn as any);
  await service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any);
  const list = async () => ((await service.call({ threadId: "th", action: { kind: "list" } } as any)) as any).tabs.length;
  (service as any).onEvent(conn, { name: "windows.removed", windowId: 9 });
  assert.equal(await list(), 1, "the tab was moved out before its first window closed");
  (service as any).onEvent(conn, { name: "tabs.removed", tabId: 5, windowId: 12 });
  gone = true;
  assert.equal(await list(), 0);
});

test("a profile the user chose for a thread still needs the user's permission before its agents use it (P680)", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0 };
  (service.bridge as any).stored.pairings.push(pairing);
  const { EventEmitter } = await import("node:events");
  const conn = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async () => ({}),
  });
  service.bridge.connections.set("p-test", conn as any);
  await service.use("th", "p-test");
  assert.equal(service.servesThread("th"), true, "the thread's browser is here");
  const asked: string[] = [];
  service.authorize = async (threadId) => { asked.push(threadId); throw new Error("denied"); };
  await assert.rejects(service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any), /denied/);
  assert.deepEqual(asked, ["th"], "asked in the thread, and nothing opened");
});

test("two threads racing for a tab the user opened: one gets it, the other is refused", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0, grants: [{ threadId: "a", grantedAt: 0 }, { threadId: "b", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const { EventEmitter } = await import("node:events");
  const conn = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string, args: any) => {
      if (op === "tabs.query") return [{ tabId: 7, windowId: 1, url: "https://x/", title: "X", status: "complete" }];
      if (op === "debugger.send" && args.method === "Runtime.evaluate") return { result: { type: "number", value: 1 } };
      return {};
    },
  });
  service.bridge.connections.set("p-test", conn as any);
  const listed = ((await service.call({ threadId: "a", action: { kind: "list" } } as any)) as any).tabs;
  const tab = listed[0].tab;
  const results = await Promise.allSettled(["a", "b"].map(threadId => service.call({ threadId, action: { kind: "eval", tab, expression: "1" } } as any)));
  assert.equal(results.filter(r => r.status === "fulfilled").length, 1, JSON.stringify(results));
  assert.match(String((results.find(r => r.status === "rejected") as PromiseRejectedResult).reason), /There is no tab/);
});

test("a tab keeps its handle when hirdd restarts, and a forgotten pairing takes its tabs", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const { EventEmitter } = await import("node:events");
  const handles = async () => {
    const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
    const pairing = { id: "p-abcdef123", secret: "s", pairedAt: 0 };
    (service.bridge as any).stored.pairings.push(pairing);
    const conn = Object.assign(new EventEmitter(), {
      pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
      call: async (op: string) => op === "tabs.query"
        ? [{ tabId: 41, windowId: 1, url: "https://a/", title: "A", status: "complete" }, { tabId: 7, windowId: 2, url: "https://b/", title: "B", status: "complete" }]
        : {},
    });
    service.bridge.connections.set(pairing.id, conn as any);
    const tabs = ((await service.call({ threadId: "th", action: { kind: "list" } } as any)) as any).tabs.map((x: any) => [x.tab, x.url]);
    service.bridge.emit("forgotten", pairing.id);
    service.bridge.connections.delete(pairing.id);
    const after = ((await service.call({ threadId: "th", action: { kind: "list" } } as any)) as any).tabs;
    await service.close();
    return { tabs, after };
  };
  const first = await handles();
  const second = await handles();
  assert.deepEqual(first.tabs, [["tb-abcdef0-41", "https://a/"], ["tb-abcdef0-7", "https://b/"]]);
  assert.deepEqual(second.tabs, first.tabs, "the same tabs, the same handles, after a restart");
  assert.deepEqual(first.after, [], "a forgotten pairing's tabs are gone");
});

test("an agent tab can be stopped and cast before profile choice, with one winner across devices", async t => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const states: any[] = [];
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {},
    broadcast: (method, p) => { if (method === "targetBrowser/castState") states.push(p); } });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0, grants: [{ threadId: "th", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const calls: string[] = [];
  const fake = Object.assign(new (await import("node:events")).EventEmitter(), {
    // A paired extension from an earlier release never advertised passkeyGuard.
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string, args: any) => {
      calls.push(args.method ?? op);
      if (op === "debugger.attachWithPasskeyGuard") throw new Error("unknown operation " + op);
      if (op === "windows.create") return { windowId: 9, tabs: [{ tabId: 5 }] };
      if (op === "tabs.update") {
        for (const status of ["loading", "complete"]) (service as any).onEvent(fake, { name: "tabs.updated", tabId: 5, url: args.url, status });
      }
      return {};
    },
  });
  service.bridge.connections.set(pairing.id, fake as any);
  await service.call({ threadId: "th", action: { kind: "open", url: "http://x/" } } as any);
  const state = service.threadState("th");
  const tab = state.tabs[0].tab;
  assert.equal(state.pairing, undefined);
  assert.equal(state.connected, true);
  assert.deepEqual(state.connectedTabs, [tab]);
  fake.open = false;
  assert.deepEqual(service.threadState("th").connectedTabs, []);
  fake.open = true;
  (service as any).onEvent(fake, { name: "tabs.updated", tabId: 5, status: "loading" });
  const stopped = await service.userTab("th", { kind: "navigate", tab, history: "stop" });
  assert.equal(stopped.tabs[0].loading, false);
  assert.ok(calls.includes("Page.stopLoading"));
  assert.ok(calls.includes("debugger.attach"));
  assert.ok(!calls.includes("debugger.attachWithPasskeyGuard"));
  assert.ok(!calls.includes("tabs.reload"));

  const cast = (id: string) => service.cast({ cast: id, threadId: "th", tab,
    viewport: { width: 800, height: 600, scale: 1, mobile: false, touch: false } });
  await Promise.all([cast("first"), cast("second")]);
  assert.deepEqual(states.filter(s => s.ended), [{ cast: "first", ended: "The tab is shown on another device." }]);
  await assert.rejects(service.input({ cast: "first", samples: [] }), /ended/);
  await service.input({ cast: "second", samples: [] });
  assert.deepEqual(states.filter(s => s.cast === "second" && s.notice).map(s => s.notice), [PASSKEY_EXTENSION_UPDATE]);
  await Promise.all([cast("queued"), service.uncast("queued")]);
  await service.input({ cast: "second", samples: [] });
  await service.uncast("second");
  assert.deepEqual(calls.filter(m => m.endsWith("Screencast")),
    ["Page.startScreencast", "Page.stopScreencast", "Page.startScreencast", "Page.stopScreencast"]);
});

test("after hirdd restarts, a tab stays the thread's that drove it; another granted thread cannot take it", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const { EventEmitter } = await import("node:events");
  const start = () => {
    const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
    const stored = (service.bridge as any).stored;
    if (!stored.pairings.length) stored.pairings.push({ id: "p-abcdef1", secret: "s", pairedAt: 0, grants: [{ threadId: "a", grantedAt: 0 }, { threadId: "b", grantedAt: 0 }] });
    const pairing = stored.pairings[0];
    const conn = Object.assign(new EventEmitter(), {
      pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
      call: async (op: string, args: any) => {
        if (op === "tabs.query") return [{ tabId: 7, windowId: 1, url: "https://x/", title: "X", status: "complete" }];
        if (op === "debugger.send" && args.method === "Runtime.evaluate") return { result: { type: "number", value: 1 } };
        return {};
      },
    });
    service.bridge.connections.set(pairing.id, conn as any);
    return service;
  };
  const evalAs = (s: TargetBrowserService, threadId: string, tab: string) => s.call({ threadId, action: { kind: "eval", tab, expression: "1" } } as any);
  const first = start();
  const tab = ((await first.call({ threadId: "a", action: { kind: "list" } } as any)) as any).tabs[0].tab;
  await evalAs(first, "a", tab);
  (first.bridge as any).save();
  await first.close();
  const second = start();
  t.after(() => second.close());
  second.bridge.emit("connected", second.bridge.connections.get("p-abcdef1"));
  const restored = await second.threadTabs("a");
  assert.deepEqual(restored.tabs.map(t => t.tab), [tab], "the window needs no agent list to recover its tabs");
  assert.deepEqual((await second.threadTabs("b")).tabs, []);
  await second.cast({ cast: "restored", threadId: "a", tab, viewport: { width: 800, height: 600, scale: 1, touch: false, mobile: false } });
  await second.uncast("restored");
  await assert.rejects(evalAs(second, "b", tab), /There is no tab/, "thread b cannot take a's tab");
  await evalAs(second, "a", tab);
});

test("a restarted hirdd brings back a thread's tabs when the profile reconnects, before any listing", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const { EventEmitter } = await import("node:events");
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(() => service.close());
  const pairing = { id: "p-abcdef1", secret: "s", pairedAt: 0, grants: [{ threadId: "a", grantedAt: 0 }], owners: { "7": "a" } };
  (service.bridge as any).stored.pairings.push(pairing);
  assert.equal(service.servesThread("a"), true, "routed here before the profile is back");
  const conn = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string, args: any) => {
      if (op === "tabs.query") return [{ tabId: 7, windowId: 1, url: "https://x/", title: "X", status: "complete" }, { tabId: 8, windowId: 1, url: "https://y/", title: "Y", status: "complete" }];
      if (op === "debugger.send" && args.method === "Runtime.evaluate") return { result: { type: "number", value: 1 } };
      return {};
    },
  });
  service.bridge.connections.set(pairing.id, conn as any);
  service.bridge.emit("connected", conn);
  const r = await service.call({ threadId: "a", action: { kind: "eval", tab: "tb-abcdef0-7", expression: "1" } } as any) as any;
  assert.equal(r.kind, "eval", "the old handle works without a listing first");
  assert.equal(service.servesThread("b"), false);
});

test("a browser restart ends every tab's owner, and handles carry the browser run", async () => {
  const { noteBrowserRun } = await import("../src/browser/bridge.js");
  const pairing: any = { id: "p-abcdef1", secret: "s", pairedAt: 0, owners: { "7": "a" }, ownersSession: "s-1111aaaa" };
  noteBrowserRun(pairing, "s-1111aaaa");
  assert.deepEqual(pairing.owners, { "7": "a" }, "the same browser run keeps them (hirdd restarted)");
  noteBrowserRun(pairing, "s-2222bbbb");
  assert.deepEqual(pairing.owners, {}, "a new run: tab 7 may be another tab now");
  assert.equal(pairing.ownersSession, "s-2222bbbb");
});

test("a browser restart while hirdd runs drops the tabs of the previous run", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const { EventEmitter } = await import("node:events");
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(() => service.close());
  const pairing: any = { id: "p-abcdef1", secret: "s", pairedAt: 0, grants: [{ threadId: "a", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const conn = (session: string) => Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", session, extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string, args: any) => {
      if (op === "tabs.query") return [{ tabId: 7, windowId: 1, url: "https://x/", title: "X", status: "complete" }];
      if (op === "debugger.send" && args.method === "Runtime.evaluate") return { result: { type: "number", value: 1 } };
      return {};
    },
  });
  const first = conn("s-1111aaaa");
  service.bridge.connections.set(pairing.id, first as any);
  service.bridge.emit("connected", first);
  const old = ((await service.call({ threadId: "a", action: { kind: "list" } } as any)) as any).tabs[0].tab;
  await service.call({ threadId: "a", action: { kind: "eval", tab: old, expression: "1" } } as any);
  // The browser restarts; tab id 7 now belongs to an unrelated tab.
  const second = conn("s-2222bbbb");
  service.bridge.connections.set(pairing.id, second as any);
  service.bridge.emit("connected", second);
  await assert.rejects(service.call({ threadId: "a", action: { kind: "eval", tab: old, expression: "1" } } as any), /There is no tab/);
  const fresh = ((await service.call({ threadId: "a", action: { kind: "list" } } as any)) as any).tabs[0].tab;
  assert.notEqual(fresh, old);
});

test("the listener bounds what an unproven connection can cost", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  await service.start();
  const { code } = await service.pair();
  const port = code.split(":")[1];
  const dial = () => new WebSocket(`ws://127.0.0.1:${port}/hird-browser`, { origin: `chrome-extension://${EXTENSION_ID}` });
  const outcome = (ws: WebSocket) => new Promise<string>(r => {
    ws.once("open", () => r("open"));
    ws.once("unexpected-response", (_q, res) => r(String(res.statusCode)));
    ws.once("error", () => r("error"));
  });
  // A big first message is not the extension's hello: the connection ends.
  const big = dial();
  assert.equal(await outcome(big), "open");
  const closed = new Promise<void>(r => big.once("close", () => r()));
  big.send("x".repeat(20 * 1024));
  await closed;
  // At most four may be proving themselves at once; the fifth is refused at the upgrade.
  const held = [dial(), dial(), dial(), dial()];
  assert.deepEqual(await Promise.all(held.map(outcome)), ["open", "open", "open", "open"]);
  assert.equal(await outcome(dial()), "401");
  for (const ws of held) ws.close();
  await new Promise(r => setTimeout(r, 200));
  const again = dial();
  assert.equal(await outcome(again), "open", "room again once they left");
  again.close();
});

test("a replaced pairing clears the threads that chose it; debugger events stay within a budget", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing: any = { id: "p-abcdef1", secret: "s", pairedAt: 0, grants: [{ threadId: "th", grantedAt: 0 }] };
  (service.bridge as any).stored.pairings.push(pairing);
  const { EventEmitter } = await import("node:events");
  const conn = Object.assign(new EventEmitter(), {
    pairing, info: { instance: "", session: "s-1", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string) => op === "tabs.query" ? [{ tabId: 7, windowId: 1, url: "https://x/", title: "X", status: "complete" }] : {},
  });
  service.bridge.connections.set(pairing.id, conn as any);
  await service.use("th", pairing.id);
  const tab = ((await service.call({ threadId: "th", action: { kind: "list" } } as any)) as any).tabs[0].tab;
  const entry = (service as any).tabs.get(tab);
  for (let i = 0; i < 50; i++) {
    (service as any).onEvent(conn, { name: "debugger.event", tabId: 7, method: "Runtime.consoleAPICalled",
      params: { type: "log", args: [{ type: "string", value: "y".repeat(1024 * 1024) }] } });
  }
  const kept = JSON.stringify(entry.events).length;
  assert.ok(kept < 5 * 1024 * 1024, `kept ${kept} bytes`);
  assert.ok(entry.events.length > 0);
  assert.match(entry.events[0][1].params.args[0].value, /… \(1048576 characters\)$/);

  service.bridge.emit("forgotten", pairing.id);
  assert.equal(service.threadState("th").pairing, undefined, "the thread chooses again");
  const saved = JSON.parse(fs.readFileSync(path.join(home, "target-browser-threads.json"), "utf8"));
  assert.equal(saved.th, undefined, "and that is saved");
});
