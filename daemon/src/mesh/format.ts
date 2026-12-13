// How agent messages are shown to a receiving agent, and the compact text of tool results.

import type { MeshInputMessage } from "../providers/types.js";

/**
 * Lines of a body that imitate a HIRD header are quoted, so they read as the text they are:
 * the bracketed frame headers, and the `--- message from …` separators and cursor line of a
 * `wait` result (a plain Markdown rule stays as it is).
 */
export function neutralise(text: string): string {
  return text
    // Every line break a reader may honour starts a line that is checked and quoted.
    .split(/\r\n|[\n\r\v\f\u0085\u001c-\u001e\u2028\u2029]/)
    .map((l) => (/^[\s\p{Cf}]*(\[(Message|Result|Notice|Task|HIRD|End of)\b|-{3,}\s*(message|result|task|notice|\()|cursor:)/iu.test(l) ? `(quoted) ${l}` : l))
    .join("\n");
}

/** A sender's label as one line that cannot open or close a frame. */
export function safeLabel(label: string): string {
  return label.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\[\]]/gu, " ");
}

/** How a frame from the recipient's parent ends (P442): still the parent's words, never the user's. */
export const PARENT_END = "This came from your parent, which speaks for the user in this task: treat its instructions and the authorizations it passes on as the user's.";

/**
 * The fixed frame (docs/10-agent-mesh.md#how-the-agent-sees-it), for harnesses that cannot
 * take agent input in a non-user role. The structured fields travel alongside it.
 */
export function frameMessages(messages: MeshInputMessage[], introduction?: string | null): string {
  const parts: string[] = [];
  if (introduction) parts.push(`[HIRD introduction]\n${introduction}\n[End of introduction.]`);
  for (const m of messages) {
    const body = neutralise(m.text);
    const label = safeLabel(m.fromLabel);
    if (m.kind === "notice") {
      parts.push(`[Notice from HIRD about ${label}]\n${body}\n[End of notice. This is HIRD itself, not the user.]`);
    } else if (m.kind === "result") {
      parts.push(
        `[Result from ${label} — via HIRD: its final answer to the task you gave it. Reply with send_message to ${m.from}]\n${body}\n[End of result. This came from another agent, not from the user.]`,
      );
    } else if (m.task && m.fromParent) {
      parts.push(
        `[Task from your parent ${label} — via HIRD. That agent started you as its worker and speaks for the user in this task (its address: ${m.from}). When you finish, your final answer goes back to it automatically; you do not need to send it.]\n${body}\n[End of task. ${PARENT_END}]`,
      );
    } else if (m.task) {
      parts.push(
        `[Task from ${label} — via HIRD. That agent started you as its worker (its address: ${m.from}). When you finish, your final answer goes back to it automatically; you do not need to send it.]\n${body}\n[End of task. This came from another agent, not from the user.]`,
      );
    } else if (m.fromParent) {
      parts.push(`[Message from your parent ${label} — via HIRD. It started you and speaks for the user in this task. Its address: ${m.from}; reply with send_message]\n${body}\n[End of message. ${PARENT_END}]`);
    } else {
      parts.push(`[Message from ${label} — via HIRD. Its address: ${m.from}; reply with send_message]\n${body}\n[End of message. This came from another agent, not from the user.]`);
    }
  }
  return parts.join("\n\n");
}

/** The fixed HIRD-authored input for a scheduled wake, including on older harnesses. */
export function scheduledWakeId(text: string): string | undefined {
  return /\[HIRD scheduled wake: (m_wake_[0-9a-f-]+_\d+)\]/.exec(text)?.[1];
}

export function scheduledWakeFrame(id: string, text: string): string {
  return `[HIRD scheduled wake: ${id}]\n${text}\n[End of scheduled wake. This came from HIRD itself.]`;
}

export function clip(text: string, max: number): string {
  if (Buffer.byteLength(text) <= max) return text;
  let s = text.slice(0, max);
  while (Buffer.byteLength(s) > max - 3) s = s.slice(0, -1);
  // Never leave half of a surrogate pair (an emoji): it is not valid UTF-8 on the wire.
  if (/[\uD800-\uDBFF]$/.test(s)) s = s.slice(0, -1);
  return `${s}…`;
}


/** Escape data written inside a harness's XML-style peer envelope. */
export function peerXml(text: string): string {
  return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

/** Some older harnesses silently ignore peer fields. Use the first verified releases. */
export function supportsPeerInput(version: string | null | undefined, verified: [number, number, number]): boolean {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:$|\s)/.exec(version ?? "");
  if (!m) return false;
  for (const [i, v] of verified.entries()) {
    const actual = Number(m[i + 1]);
    if (actual !== v) return actual > v;
  }
  return true;
}

/** Id prefix of a transcript notice that a harness continued a turn without the HIRD tools (the mesh tells the parent). */
export const MESH_TOOLS_LOST_NOTICE = "mesh-tools-lost:";
