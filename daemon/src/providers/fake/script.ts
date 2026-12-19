// The fake provider's script language: directives in the user's message text, one per line,
// each starting with `/fake`. Documented in README.md next to this file.

export type Step =
  | { k: "say"; text: string }
  | { k: "reason"; text: string }
  | { k: "tool"; command: string; output: string; exitCode: number; userShell?: boolean }
  | { k: "bigOutput"; bytes: number }
  | { k: "approve"; command: string }
  | { k: "planExit" }
  | { k: "proposePlan"; markdown: string }
  | { k: "ask"; text: string; options: string[]; multi: boolean; secret: boolean }
  | { k: "plan"; steps: string[] }
  | { k: "stall" }
  | { k: "deaf" }
  | { k: "edit"; path: string }
  | { k: "sleep"; ms: number }
  | { k: "pace"; ms: number }
  | { k: "fail"; message: string }
  /** The account's usage limit ends the turn (P630); it resets `resetSeconds` from now, or the harness does not say. */
  | { k: "limit"; resetSeconds: number | null }
  | { k: "inUse"; holder: string; ms: number | null }
  | { k: "externalTurn"; ms: number; text: string }
  /** After the turn, the harness starts a turn of its own (background work finished) that says `text`. */
  | { k: "harnessTurn"; ms: number; text: string }
  | { k: "outsideThread"; title: string }
  /** One of the harness's own sub-agents (D151), run inside this turn. */
  | { k: "subagent"; agentType: string; description: string; reply: string; fail: boolean; approve: string | null; background: number | null }
  | { k: "usage" }
  | { k: "crash" }
  /** The harness process is lost mid-turn: no completion ever comes, and it knows no turn. */
  | { k: "vanish" }
  /** The harness fails before its first event: the turn is never accepted. */
  | { k: "spawnFail"; message: string }
  | { k: "crashOnAnswer" }
  | { k: "resolveElsewhere"; ms: number }
  | { k: "expire"; ms: number }
  /** Reports the input the provider was handed: each image (path, media type) and file (path, name). */
  | { k: "inputs" }
  /** A call of a `hird` mesh tool (README.md): `args` is resolved when the step runs. */
  | { k: "mesh"; tool: string; args: string; form: "json" | "send" | "spawn" | "kv" | "positional" };

export interface Script {
  steps: Step[];
  /** No directive at all: the fake echoes the message. */
  plain: boolean;
}

function num(s: string | undefined, fallback: number): number {
  const n = Number.parseInt(s ?? "", 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
}

export function parseScript(text: string): Script {
  const steps: Step[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line.startsWith("/fake ") && line !== "/fake") continue;
    const body = line.slice(5).trim();
    const sp = body.indexOf(" ");
    const cmd = (sp < 0 ? body : body.slice(0, sp)).toLowerCase();
    const rest = sp < 0 ? "" : body.slice(sp + 1).trim();
    const words = rest.split(/\s+/).filter(Boolean);
    switch (cmd) {
      case "say":
        steps.push({ k: "say", text: rest || "Hello from the fake provider." });
        break;
      case "reason":
        steps.push({ k: "reason", text: rest || "Thinking about it." });
        break;
      case "tool": {
        const [command, output] = rest.split("=>").map((s) => s.trim());
        steps.push({ k: "tool", command: command || "echo hello", output: output ?? `ran ${command || "echo hello"}`, exitCode: 0 });
        break;
      }
      case "tool-fail": {
        const [command, output] = rest.split("=>").map((s) => s.trim());
        steps.push({ k: "tool", command: command || "false", output: output ?? "error", exitCode: 1 });
        break;
      }
      case "big-output":
        steps.push({ k: "bigOutput", bytes: num(words[0], 2 * 1024 * 1024) });
        break;
      case "propose-plan":
        steps.push({ k: "proposePlan", markdown: rest });
        break;
      case "plan-exit":
        steps.push({ k: "planExit" });
        break;
      case "approve":
        steps.push({ k: "approve", command: rest || "rm -rf build" });
        break;
      case "ask":
      case "ask-multi":
      case "ask-secret": {
        const [q, ...opts] = rest.split("|").map((s) => s.trim());
        steps.push({
          k: "ask",
          text: q || (cmd === "ask-secret" ? "Enter the token" : "Which approach do you want?"),
          options: cmd === "ask-secret" ? [] : opts.filter(Boolean),
          multi: cmd === "ask-multi",
          secret: cmd === "ask-secret",
        });
        break;
      }
      case "plan":
        steps.push({ k: "plan", steps: rest.split("|").map((s) => s.trim()).filter(Boolean) });
        break;
      case "deaf":
        steps.push({ k: "deaf" });
        break;
      case "edit":
        steps.push({ k: "edit", path: words[0] ?? "src/main.rs" });
        break;
      case "stall":
        steps.push({ k: "stall" });
        break;
      case "sleep":
        steps.push({ k: "sleep", ms: num(words[0], 1000) });
        break;
      case "pace":
        steps.push({ k: "pace", ms: num(words[0], 20) });
        break;
      case "fail":
        steps.push({ k: "fail", message: rest || "the fake provider failed this turn" });
        break;
      case "limit":
        steps.push({ k: "limit", resetSeconds: words[0] !== undefined && /^\d+$/.test(words[0]) ? num(words[0], 0) : null });
        break;
      case "in-use": {
        const last = words.at(-1);
        const ms = last !== undefined && /^\d+$/.test(last) ? num(last, 0) : null;
        const holder = (ms === null ? rest : words.slice(0, -1).join(" ")) || "a terminal";
        steps.push({ k: "inUse", holder, ms });
        break;
      }
      case "external-turn": {
        const ms = /^\d+$/.test(words[0] ?? "") ? num(words[0], 2000) : 2000;
        const text = (/^\d+$/.test(words[0] ?? "") ? words.slice(1) : words).join(" ");
        steps.push({ k: "externalTurn", ms, text: text || "Working on it from the terminal." });
        break;
      }
      case "harness-turn": {
        const ms = /^\d+$/.test(words[0] ?? "") ? num(words[0], 100) : 100;
        const text = (/^\d+$/.test(words[0] ?? "") ? words.slice(1) : words).join(" ");
        steps.push({ k: "harnessTurn", ms, text: text || "The background task finished." });
        break;
      }
      case "outside-thread":
        steps.push({ k: "outsideThread", title: rest || "A conversation started in a terminal" });
        break;
      case "subagent": {
        const [agentType, description, reply, outcome] = rest.split("|").map((s) => s.trim());
        const approve = /^approve\s+(.+)$/.exec(outcome ?? "");
        const background = /^background(?:\s+(\d+))?$/.exec(outcome ?? "");
        steps.push({
          k: "subagent",
          agentType: agentType || "general-purpose",
          description: description || "A sub-agent",
          reply: reply || "Sub-agent done.",
          fail: outcome === "fail",
          approve: approve ? approve[1]! : null,
          background: background ? num(background[1], 300) : null,
        });
        break;
      }
      case "usage":
        steps.push({ k: "usage" });
        break;
      case "inputs":
        steps.push({ k: "inputs" });
        break;
      case "crash":
        steps.push({ k: "crash" });
        break;
      case "vanish":
        steps.push({ k: "vanish" });
        break;
      case "spawn-fail":
        steps.push({ k: "spawnFail", message: rest || "the fake harness exited before it took the prompt" });
        break;
      case "crash-on-answer":
        steps.push({ k: "crashOnAnswer" });
        break;
      case "resolve-elsewhere":
        steps.push({ k: "resolveElsewhere", ms: num(words[0], 200) });
        break;
      case "expire":
        steps.push({ k: "expire", ms: num(words[0], 200) });
        break;
      case "mesh": {
        const sp2 = rest.indexOf(" ");
        steps.push({ k: "mesh", tool: sp2 < 0 ? rest : rest.slice(0, sp2), args: sp2 < 0 ? "" : rest.slice(sp2 + 1).trim(), form: "json" });
        break;
      }
      case "mesh-send":
        steps.push({ k: "mesh", tool: "send_message", args: rest, form: "send" });
        break;
      case "mesh-spawn":
        steps.push({ k: "mesh", tool: "spawn_thread", args: rest, form: "spawn" });
        break;
      case "mesh-wait":
        steps.push({ k: "mesh", tool: "wait", args: rest, form: "kv" });
        break;
      case "mesh-list":
        steps.push({ k: "mesh", tool: "list_threads", args: rest, form: "kv" });
        break;
      case "mesh-find":
        steps.push({ k: "mesh", tool: "find_thread", args: rest, form: "positional" });
        break;
      case "mesh-notify-when-done":
        steps.push({ k: "mesh", tool: "notify_when_done", args: rest, form: "positional" });
        break;
      case "mesh-stop":
        steps.push({ k: "mesh", tool: "stop_thread", args: rest, form: "positional" });
        break;
      case "mesh-read":
        steps.push({ k: "mesh", tool: "read_thread", args: rest, form: "positional" });
        break;
      case "mesh-whoami":
        steps.push({ k: "mesh", tool: "whoami", args: "", form: "kv" });
        break;
      case "mesh-targets":
        steps.push({ k: "mesh", tool: "list_targets", args: "", form: "kv" });
        break;
      case "mesh-models":
        steps.push({ k: "mesh", tool: "list_models", args: rest ? `target=${rest}` : "", form: "kv" });
        break;
      default:
        steps.push({ k: "say", text: `Unknown fake directive: ${cmd}` });
    }
  }
  return { steps, plain: steps.length === 0 };
}

/** Splits text into at least `min` pieces (for streaming in several deltas). */
export function chunks(text: string, min = 4): string[] {
  if (text.length === 0) return [];
  const words = text.match(/\S+\s*|\s+/g) ?? [text];
  if (words.length >= min) return words;
  const size = Math.max(1, Math.ceil(text.length / min));
  const out: string[] = [];
  for (let i = 0; i < text.length; i += size) out.push(text.slice(i, i + size));
  return out;
}
