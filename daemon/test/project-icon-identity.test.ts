import { test } from "node:test";
import assert from "node:assert/strict";
import { iconOrigin } from "../src/session/project-icon-identity.js";

test("forge transport folding preserves path case; credentials and host case are not identity", () => {
  assert.equal(iconOrigin("git@github.com:Org/Repo.git"), "github.com/Org/Repo");
  assert.equal(iconOrigin("https://user:token@GITHUB.COM/Org/Repo/"), "github.com/Org/Repo");
  assert.notEqual(iconOrigin("https://github.com/org/repo"), iconOrigin("https://github.com/Org/Repo"));
  assert.notEqual(iconOrigin("https://github.com:8443/Org/Repo"), iconOrigin("https://github.com/Org/Repo"));
});
test("generic endpoints preserve path, transport, explicit SSH login and port", () => {
  assert.equal(iconOrigin("ssh://alice@git.example:2222/Repo.git"), "ssh://alice@git.example:2222/Repo.git");
  assert.notEqual(iconOrigin("ssh://bob@git.example:2222/Repo.git"), iconOrigin("ssh://alice@git.example:2222/Repo.git"));
  assert.equal(iconOrigin("https://user:secret@git.example/Repo.git"), "https://git.example/Repo.git");
  for (const url of ["git@git.example:foo", "ssh://alias/Repo", "ssh://alice@alias/Repo", "file:///work/Repo", "/work/Repo", "https://git.example/Repo?token=secret"]) {
    assert.equal(iconOrigin(url), null, url);
  }
});
