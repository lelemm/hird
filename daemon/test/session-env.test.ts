import { test } from "node:test";
import assert from "node:assert/strict";
import { forgetStartingSession } from "../src/util/session-env.js";

test("forgetStartingSession drops the starting SSH session and keeps everything else", () => {
  const env: NodeJS.ProcessEnv = {
    SSH_CONNECTION: "100.114.71.106 42684 100.102.148.120 22",
    SSH_CLIENT: "100.114.71.106 42684 22",
    SSH_TTY: "/dev/pts/3",
    SSH_AUTH_SOCK: "/run/user/1000/ssh-agent.socket",
    PATH: "/usr/bin",
    HOME: "/home/u",
  };
  assert.deepEqual(forgetStartingSession(env), ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]);
  assert.deepEqual(env, { SSH_AUTH_SOCK: "/run/user/1000/ssh-agent.socket", PATH: "/usr/bin", HOME: "/home/u" });
  assert.deepEqual(forgetStartingSession(env), [], "nothing left to remove");
});
