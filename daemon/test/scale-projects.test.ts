// Placing a thread in a project runs for every thread on every index change. It uses the stored
// projects in `list()`'s order (which breaks ties in matchProject) without copying, sorting and
// checking every project's folder each time; the result must be what `list()` gave.

import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { contains, components, matchProject, ProjectStore } from "../src/session/projects.js";
import { Persistence } from "../src/util/persist.js";
import { tmpHome } from "./helpers.js";

test("projects in name order match threads as list() did, and follow renames and deletes", async (t) => {
  const home = tmpHome();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const store = new ProjectStore(path.join(home, "projects.json"), new Persistence(() => {}));
  const root = path.join(home, "w");
  // Same folder under two names: the tie goes to the first by name.
  const made = [];
  for (const [name, folder] of [["beta", "a"], ["alpha", "a"], ["gamma", "a/b"], ["delta", "c"], ["Épsilon", "a/b/c"]] as const) {
    made.push(await store.create(path.join(root, folder), name, null, null));
  }
  const folders = ["a", "a/b", "a/b/c/d", "c", "c/x", "d", "a/./b", "a//b"].map((f) => path.join(root, f));
  const check = () => {
    assert.deepEqual(store.byName().map((p) => p.id), store.list().map((p) => p.id));
    for (const folder of folders) {
      assert.equal(matchProject(store.byName(), { folder })?.id, matchProject(store.list(), { folder })?.id, folder);
    }
  };
  check();
  await store.rename(made[1]!.id, "zeta");
  check();
  assert.equal(matchProject(store.byName(), { folder: path.join(root, "a") })?.name, "beta");
  await store.delete(made[0]!.id);
  check();
  assert.equal(matchProject(store.byName(), { folder: path.join(root, "a") })?.name, "zeta");
});

test("contains compares whole path components, as before", () => {
  const cases: Array<[string, string]> = [["/a/b", "/a/b"], ["/a/b", "/a/bc"], ["/a/b", "/a/b/c"], ["a\\b", "a/b/c"], ["/a/./b", "/a/b"], ["/", "/x"], ["", "/x"], ["/x", ""]];
  for (const [outer, inner] of cases) {
    const o = components(outer);
    const i = components(inner);
    assert.equal(contains(outer, inner), o.length <= i.length && o.every((c, k) => c === i[k]), `${outer} ${inner}`);
  }
});
