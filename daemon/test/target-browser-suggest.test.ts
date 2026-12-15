// Address suggestions for a target tab's address field (P737): ranking, the sources hirdd merges,
// and the fallback for an extension without `historySuggest`. The real-browser check is in
// target-browser.test.ts.
import { test } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { matchTier, rank, RecentAddresses } from "../src/browser/suggest.js";
import { TargetBrowserService } from "../src/browser/service.js";

test("a host that starts with the text comes first, then typed, visits and recency", () => {
  const ranked = rank("dev", [
    { url: "https://example.com/dev/notes", title: "Notes", typed: 5, visits: 50, last: 9 },
    { url: "https://learn.microsoft.com/", title: "Azure DevOps docs", typed: 0, visits: 90, last: 9 },
    { url: "https://dev.azure.com/org/project", title: "Project", typed: 0, visits: 3, last: 1 },
    { url: "https://dev.azure.com/org", title: "Org", typed: 2, visits: 1, last: 1 },
    { url: "https://www.devblogs.example/", title: "Blogs", typed: 0, visits: 1, last: 5 },
    { url: "https://dev.azure.com/org", title: "", typed: 1, visits: 7, last: 3 },
    { url: "javascript:alert(1)//dev", title: "dev", typed: 9, visits: 9, last: 9 },
    { url: "edge://settings/dev", title: "dev", typed: 9, visits: 9, last: 9 },
    { url: "https://nothing.example/", title: "Nothing", typed: 9, visits: 9, last: 9 },
  ]);
  assert.deepEqual(ranked.map(s => s.url), [
    "https://dev.azure.com/org",
    "https://dev.azure.com/org/project",
    "https://www.devblogs.example/",
    "https://example.com/dev/notes",
    "https://learn.microsoft.com/",
  ]);
  assert.equal(ranked[0].title, "Org", "merged by address, the known title kept");
});

test("matching ignores the scheme and www, and offers only web addresses", () => {
  assert.equal(matchTier("https://dev", "https://dev.azure.com/", ""), 0);
  assert.equal(matchTier("www.git", "https://www.github.com/", ""), 0);
  assert.equal(matchTier("github.com/o", "https://github.com/org", ""), 1);
  assert.equal(matchTier("pull", "https://github.com/o/r/pull/1", ""), 2);
  assert.equal(matchTier("ull", "https://github.com/o/r/pull/1", ""), 3);
  assert.equal(matchTier("board", "https://x.example/", "Sprint board"), 4);
  assert.equal(matchTier("", "https://x.example/", ""), undefined);
  assert.equal(matchTier("x", "https://user:pw@x.example/", ""), undefined);
  assert.equal(matchTier("x", "file:///x", ""), undefined);
});

test("at most eight suggestions", () => {
  const many = Array.from({ length: 30 }, (_, i) => ({ url: `https://a${i}.example/`, title: "", typed: 0, visits: i, last: 0 }));
  assert.equal(rank("a", many).length, 8);
});

test("HIRD's own addresses are remembered per profile, newest first, and forgotten with it", () => {
  const r = new RecentAddresses();
  r.note("p", "https://a.example/", 1);
  r.note("p", "https://b.example/", 2);
  r.note("p", "https://a.example/", 3);
  r.note("p", "chrome://settings", 4);
  assert.deepEqual(r.of("p").map(c => [c.url, c.typed, c.last]), [["https://a.example/", 2, 3], ["https://b.example/", 1, 2]]);
  assert.deepEqual(r.of("q"), []);
  r.forget("p");
  assert.deepEqual(r.of("p"), []);
});

async function withFake(t: any, features: { historySuggest?: boolean }) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "hird-tb-suggest-"));
  const service = new TargetBrowserService({ home, env: { HIRDD_TARGET_BROWSERS: "[]" }, log: () => {}, broadcast: () => {} });
  t.after(async () => { await service.close(); fs.rmSync(home, { recursive: true, force: true }); });
  const pairing = { id: "p-test", secret: "s", pairedAt: 0 };
  (service.bridge as any).stored.pairings.push(pairing);
  const calls: { op: string; args: any }[] = [];
  const fake = Object.assign(new EventEmitter(), {
    pairing, info: { passkeyGuard: true, ...features, instance: "", extensionVersion: "", browser: "", platform: "" }, open: true, close: () => {},
    call: async (op: string, args: any) => {
      calls.push({ op, args });
      if (op === "windows.create") return { windowId: 9, tabs: [{ tabId: 5 }] };
      if (op === "tabs.query") return [{ tabId: 5, windowId: 9, url: "https://dev.example.net/open-tab", title: "Open tab", status: "complete" }];
      if (op === "history.search") {
        if (!features.historySuggest) throw new Error("unknown operation history.search");
        return [
          { url: "https://dev.azure.com/org", title: "Azure DevOps", typed: 3, visits: 40, last: 2 },
          { url: "https://docs.example/dev", title: "Docs", typed: 0, visits: 1, last: 1 },
        ];
      }
      return {};
    },
  });
  service.bridge.connections.set(pairing.id, fake as any);
  await service.use("th", pairing.id);
  return { service, calls, fake };
}

test("with history: the profile's history, HIRD's addresses and open tabs, ranked together", async t => {
  const { service, calls } = await withFake(t, { historySuggest: true });
  await service.userTab("th", { kind: "open", url: "dev.local:8080/app" });
  const r = await service.suggest({ threadId: "th", text: "dev" });
  assert.equal(r.text, "dev");
  assert.deepEqual(r.suggestions.map(s => s.url), [
    "https://dev.azure.com/org", "http://dev.local:8080/app", "https://dev.example.net/open-tab", "https://docs.example/dev",
  ]);
  const asked = calls.find(c => c.op === "history.search")!;
  assert.deepEqual(asked.args, { text: "dev", maxResults: 20, days: 90 }, "short text, at most 20, the last 90 days");
  assert.ok(!calls.some(c => /delete|add|remove/i.test(c.op) && c.op.startsWith("history")), "never writes history");
});

test("an extension without historySuggest: HIRD's addresses and open tabs only, no error", async t => {
  const { service, calls } = await withFake(t, {});
  await service.userTab("th", { kind: "open", url: "https://dev.internal/x" });
  const r = await service.suggest({ threadId: "th", text: "dev" });
  assert.deepEqual(r.suggestions.map(s => s.url), ["https://dev.internal/x", "https://dev.example.net/open-tab"]);
  assert.ok(!calls.some(c => c.op === "history.search"), "history is not asked of an extension that does not offer it");
});

test("a tab of another thread, an empty text or no profile gives nothing", async t => {
  const { service, fake } = await withFake(t, { historySuggest: true });
  const opened = await service.userTab("th", { kind: "open", url: "https://dev.internal/x" });
  const tab = opened.tabs[0].tab;
  assert.equal((await service.suggest({ threadId: "th", tab, text: "dev" })).suggestions.length > 0, true);
  assert.deepEqual((await service.suggest({ threadId: "other", tab, text: "dev" })).suggestions, []);
  assert.deepEqual((await service.suggest({ threadId: "other", text: "dev" })).suggestions, []);
  assert.deepEqual((await service.suggest({ threadId: "th", text: "   " })).suggestions, []);
  // A disconnected profile still offers what HIRD opened there.
  fake.open = false;
  assert.deepEqual((await service.suggest({ threadId: "th", text: "dev" })).suggestions.map(s => s.url), ["https://dev.internal/x"]);
});

test("a failing source is left out", async t => {
  const { service, fake } = await withFake(t, { historySuggest: true });
  (fake as any).call = async (op: string) => { if (op === "windows.create") return { windowId: 9, tabs: [{ tabId: 5 }] }; if (op === "history.search" || op === "tabs.query") throw new Error("boom"); return {}; };
  await service.userTab("th", { kind: "open", url: "https://dev.internal/x" });
  assert.deepEqual((await service.suggest({ threadId: "th", text: "dev" })).suggestions.map(s => s.url), ["https://dev.internal/x"]);
});
