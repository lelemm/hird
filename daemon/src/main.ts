// hirdd — the HIRD daemon that runs on each target.
//
//   hirdd serve      the persistent per-user daemon, on a user-only Unix socket
//   hirdd connect    a stdio ⇄ socket bridge; starts the daemon (detached) if none is serving
//   hirdd listen     the tailnet listener (port 47381 on this machine's Tailscale addresses only;
//                    run by the user service `tailnet/enroll` installs, src/tailnet/service.ts);
//                    each accepted connection becomes one stage 0 / `hirdd connect` stream
//                    (src/tailnet/listener.ts, docs/decisions/tailnet-transport.md)
//   hirdd channel    debug bridge to the local channel endpoint
//   hirdd mcp        the `hird` MCP server on stdio, for one harness thread (started by the
//                    harness; see src/mesh/bridge.ts)
//   hirdd load       inspect the latest load sample and the current stop marker
//   hirdd restore --fence  replace restored journal epochs at the next start
//   hirdd version    print the build
//
// Environment: HIRD_HOME (state directory, default ~/.hird), HIRD_SOCKET (socket path),
// HIRD_IDLE_TIMEOUT_MS (idle exit, default 10 minutes; 0 = never), HIRD_FAKE_PROVIDER=1 (an
// implicit fake provider instance), HIRD_MESH_WORKER_POLL_MS (how often remote workers' states
// are asked for).

import { spawn } from "node:child_process";
import { isMainThread, workerData } from "node:worker_threads";
// Each subcommand loads only what it needs: `hirdd mcp` runs once per Codex thread and must
// stay small, so the daemon's modules are imported lazily.

declare const __HIRD_BUILD__: string | undefined;
export const BUILD: string = typeof __HIRD_BUILD__ === "string" ? __HIRD_BUILD__ : "0.1.0+dev";
const STARTUP_BLOCKED = "hirdd startup blocked: ";
const STARTUP_SEALING = "hirdd startup sealing: ";
const STARTUP_PREVIOUS_WRITER = "hirdd startup waiting for previous writer";

function flag(args: string[], name: string): string | undefined {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
}

async function serve(args: string[]): Promise<void> {
  // Before anything is started: harnesses, terminals and `!` commands get the user's umask,
  // not stage 0's private 077 (hirdd's own directories set their modes explicitly).
  (await import("./util/umask.js")).restoreUserUmask();
  // The connection that started the daemon is not where its children run (agy, for one, reads
  // SSH_CONNECTION to choose where its sign-in is stored).
  (await import("./util/session-env.js")).forgetStartingSession();
  const { Daemon, DEFAULT_IDLE_TIMEOUT_MS, defaultHome } = await import("./session/daemon.js");
  const { AlreadyServing } = await import("./session/server.js");
  const env = process.env;
  const home = defaultHome(env);
  if (!args.includes("--supervised")) {
    const { logCrash } = await import("./util/crash-log.js");
    process.on("uncaughtExceptionMonitor", (error, origin) => {
      logCrash(home, { build: BUILD, pid: process.pid, origin, detail: error.stack ?? String(error) });
    });
  }
  const idleRaw = flag(args, "--idle-timeout") ?? env.HIRD_IDLE_TIMEOUT_MS;
  const idleTimeoutMs = idleRaw !== undefined && /^\d+$/.test(idleRaw) ? Number(idleRaw) : DEFAULT_IDLE_TIMEOUT_MS;
  let daemon: import("./session/daemon.js").Daemon;
  try {
    daemon = await Daemon.start({
      home,
      build: BUILD,
      env,
      idleTimeoutMs,
      // How often a parent asks other targets for its workers' states (default 10 s).
      ...(env.HIRD_MESH_WORKER_POLL_MS && /^\d+$/.test(env.HIRD_MESH_WORKER_POLL_MS) ? { mesh: { workerPollMs: Number(env.HIRD_MESH_WORKER_POLL_MS) } } : {}),
      onStartupSealing: ({ done, total }) => { process.stderr.write(`${STARTUP_SEALING}${done}/${total}\n`); },
      onStartupWaitingForWriter: () => { process.stderr.write(`${STARTUP_PREVIOUS_WRITER}\n`); },
      onExit: () => process.exit(0),
    });
  } catch (e) {
    if (e instanceof AlreadyServing) {
      process.stderr.write(`hirdd: ${e.message}\n`);
      process.exit(0);
    }
    const detail = (e as Error).message.replace(/[\r\n]+/g, " ");
    process.stderr.write(`${STARTUP_BLOCKED}${detail}\n`, () => process.exit(1));
    return;
  }
  for (const sig of ["SIGTERM", "SIGINT", "SIGHUP"] as const) {
    process.on(sig, () => void daemon.stop(`signal ${sig}`));
  }
}

async function connect(channel?: { name: string; description?: string }): Promise<void> {
  const env = process.env;
  const { defaultHome, readStartupError } = await import("./session/daemon.js");
  const { channelPathFor, connectChannelSocket, connectDaemonSocket, sealingRefusal, socketPathFor } = await import("./session/server.js");
  const home = defaultHome(env);
  const socket = channel ? channelPathFor(home) : socketPathFor(home, env);
  const dial = channel ? connectChannelSocket : connectDaemonSocket;
  const startupError = (): string | undefined => {
    try {
      return readStartupError(home);
    } catch (error) {
      return (error as Error).message;
    }
  };
  let childError = "";
  let lastSeal: import("./session/server.js").SealProgress | undefined;
  let lastWriterProgressAt = -Infinity;
  let previousWriterWaited = false;
  const blocked = (): string | undefined => childError.split("\n")
    .slice(0, -1)
    .find((line) => line.startsWith(STARTUP_BLOCKED))?.slice(STARTUP_BLOCKED.length);
  let sock = await dial(socket);
  if (!sock) {
    // Detach the watcher and daemon together so both outlive this bridge.
    const child = spawn(process.execPath, [...process.execArgv, process.argv[1]!, "watch-serve"], {
      detached: true,
      windowsHide: true,
      stdio: ["ignore", "ignore", "pipe"],
      env,
    });
    let partial = "";
    child.stderr?.setEncoding("utf8").on("data", (text: string) => {
      childError = (childError + text).slice(-8192);
      const lines = (partial + text).split("\n");
      partial = lines.pop()!.slice(-1024);
      for (const line of lines) {
        if (line === STARTUP_PREVIOUS_WRITER) {
          previousWriterWaited = true;
          process.stderr.write(`${line}\n`);
          continue;
        }
        if (!line.startsWith(STARTUP_SEALING)) continue;
        const progress = /^(\d{1,9})\/(\d{1,9})$/.exec(line.slice(STARTUP_SEALING.length));
        if (!progress) continue;
        lastSeal = { done: Number(progress[1]), total: Number(progress[2]) };
        lastWriterProgressAt = performance.now();
        process.stderr.write(`${line}\n`);
      }
    });
    child.on("error", (error) => { childError = `${STARTUP_BLOCKED}${error.message}\n`; });
    child.unref();
    const began = performance.now();
    const timeRemains = () => {
      const now = performance.now();
      return now - began < 15_000 || (now - began < 39_000 && (previousWriterWaited || now - lastWriterProgressAt < 4000));
    };
    while (!sock && !blocked() && timeRemains()) {
      await new Promise((r) => setTimeout(r, 50));
      sock = await dial(socket);
    }
    if (!sock) {
      const error = blocked() ?? (lastSeal && sealingRefusal(lastSeal)) ?? startupError() ??
        (previousWriterWaited ? "hirdd did not finish starting after waiting for the previous writer; connect again to check its state" : undefined);
      const line = error ? `${STARTUP_BLOCKED}${error}` : `hirdd ${channel ? "channel" : "connect"}: no daemon is serving on ${socket}`;
      process.stderr.write(`${line}\n`, () => process.exit(1));
      return;
    }
  }
  const s = sock;
  if (channel) {
    s.write(`${JSON.stringify({
      jsonrpc: "2.0", id: "hirdd-channel-register", method: "channel/register", params: channel,
    })}\n`);
  }
  process.stdin.pipe(s);
  s.pipe(process.stdout);
  let receivedData = false;
  let socketFailed = false;
  s.once("data", () => { receivedData = true; });
  process.stdin.on("end", () => s.end());
  s.on("close", () => {
    const error = receivedData ? undefined : blocked() ?? startupError();
    if (error) {
      process.stderr.write(`${STARTUP_BLOCKED}${error}\n`, () => process.stdout.end(() => process.exit(1)));
    } else {
      process.stdout.end(() => process.exit(socketFailed ? 1 : 0));
    }
  });
  s.on("error", () => { socketFailed = true; });
}

async function main(): Promise<void> {
  const [cmd, ...args] = process.argv.slice(2);
  switch (cmd) {
    case "search-indexer":
      (await import("./search/indexer.js")).runIndexer();
      return;
    case "serve":
      await serve(args);
      return;
    case "watch-serve": {
      const { defaultHome } = await import("./util/home.js");
      const { watchServingChild } = await import("./util/crash-log.js");
      // The startup progress pipe belongs to a disposable connect/channel command.
      let pipeAvailable = true;
      process.stderr.on("error", () => { pipeAvailable = false; });
      process.exitCode = await watchServingChild({
        executable: process.execPath,
        args: [...process.execArgv, process.argv[1]!, "serve", "--supervised"],
        home: defaultHome(),
        build: BUILD,
        startupBlocked: STARTUP_BLOCKED,
        startupMessages: [STARTUP_BLOCKED, STARTUP_SEALING, STARTUP_PREVIOUS_WRITER],
        forward: (line) => { if (pipeAvailable) process.stderr.write(line + "\n"); },
      });
      return;
    }
    case "connect":
      await connect();
      return;
    case "listen": {
      // `--home <dir>`: the Windows Run value cannot set HIRD_HOME, so a non-default home is
      // passed this way (src/tailnet/service.ts).
      const home = flag(args, "--home");
      if (home) process.env.HIRD_HOME = home;
      const { defaultHome } = await import("./util/home.js");
      const { runListen } = await import("./tailnet/listener.js");
      await runListen(process.env, defaultHome(), process.argv[1]!, BUILD);
      return;
    }
    case "channel": {
      const name = flag(args, "--name");
      if (!name?.trim() || name.startsWith("--")) {
        process.stderr.write("usage: hirdd channel --name <app> [--description <text>]\n");
        process.exit(2);
      }
      await connect({ name, description: flag(args, "--description") });
      return;
    }
    case "mcp": {
      const { runBridge } = await import("./mesh/bridge.js");
      await runBridge(process.env, [process.argv[1]!]);
      return;
    }
    case "load": {
      const { defaultHome, readLoadReport } = await import("./session/daemon.js");
      process.stdout.write(readLoadReport(defaultHome()));
      return;
    }
    case "migration-version":
      process.stdout.write(`${BUILD}\n`);
      return;
    case "import-yaac": {
      if (args.length !== 1) throw new Error("usage: hirdd import-yaac <export/daemon>");
      const { defaultHome, importYaac } = await import("./session/daemon.js");
      await importYaac(defaultHome(), args[0]!);
      return;
    }
    case "restore-yaac-home": {
      if (args.length !== 1) throw new Error("usage: hirdd restore-yaac-home <YAAC daemon directory>");
      const { defaultHome } = await import("./session/daemon.js");
      const { restoreYaacHome } = await import("./session/yaac-import.js");
      await restoreYaacHome(defaultHome(), args[0]!);
      return;
    }
    case "restore": {
      const fence = args.length === 1 && args[0] === "--fence";
      const formatOne = args.length === 3 && args[0] === "--format-1" && args[1] === "--preserved-home";
      if (!fence && !formatOne) {
        process.stderr.write("usage: hirdd restore --fence | hirdd restore --format-1 --preserved-home <path>\n");
        process.exitCode = 2;
        return;
      }
      const { defaultHome, fenceRestoredHome, restoreFormatOne } = await import("./session/daemon.js");
      try {
        const home = defaultHome();
        const result = fence ? await fenceRestoredHome(home) : await restoreFormatOne(home, args[2]!);
        process.stdout.write(`${result}\n`);
      } catch (error) {
        process.stderr.write(`hirdd restore: ${(error as Error).message}\n`);
        process.exitCode = 1;
      }
      return;
    }
    case "version":
    case "--version":
      process.stdout.write(`${BUILD}\n`);
      return;
    default:
      process.stderr.write("usage: hirdd serve [--idle-timeout <ms>] | hirdd connect | hirdd listen | hirdd channel --name <app> | hirdd mcp | hirdd load | hirdd restore --fence | hirdd version\n");
      process.exit(2);
  }
}

if (isMainThread) {
  main().catch((e) => {
    process.stderr.write(`hirdd: ${(e as Error)?.stack ?? e}\n`);
    process.exit(1);
  });
} else if (workerData?.searchHome) {
  void import("./search/processes.js").then(m => m.runReader());
} else {
  // The Claude session worker runs from this same bundle in a packaged daemon.
  void import("./providers/claude/sdk.js");
}
