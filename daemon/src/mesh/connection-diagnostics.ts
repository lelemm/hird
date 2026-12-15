import { z } from "zod";
import type { ConnectionDiagnosticsReply, MeshQuery } from "../protocol/generated/types.js";
import type { MeshToolResult } from "../providers/types.js";

const client = z.uint32().positive();
const cursor = z.string().max(52).regex(/^\d+\.-?\d+\.\d+$/);
const request = z.strictObject({
  client: client.optional(),
  fresh: z.boolean().optional(),
  limit: z.int().min(1).max(50).optional(),
  cursor: cursor.optional(),
});

// Strip extra fields at every level. Neither arbitrary event labels nor a hub's
// error text may enter the transcript through this tool.
const event = z.object({
  atMs: z.int(),
  source: z.enum(["phone", "hub"]),
  kind: z.enum([
    "attached", "retry", "probe", "answered", "roundTrip", "timeout", "eof",
    "readError", "writeError", "decodeError", "encodeError", "app", "service", "network", "power",
    "accepted", "hello", "bytes", "stall", "direct", "derp", "unknownPath", "peerClosed",
    "memoryCap", "backpressure", "socketTimeout", "listenerStopped",
  ]),
  value: z.int(),
  detail: z.int(),
});
const response = z.object({
  client: client.optional(),
  status: z.enum(["offline", "cached", "fresh", "disabled", "unsupported", "timeout", "busy", "unknown"]),
  enabled: z.boolean(),
  clients: z.array(z.object({ client, online: z.boolean(), capable: z.boolean() })).max(16),
  events: z.array(event).max(50),
  cursor: cursor.optional(),
});

export async function connectionDiagnostics(
  args: Record<string, unknown>,
  query: (request: MeshQuery) => Promise<unknown>,
): Promise<MeshToolResult> {
  const input = request.safeParse(args);
  if (!input.success || (input.data.fresh && input.data.cursor)) {
    return { isError: true, text: "Use a numeric client, limit 1–50, and either fresh: true or a previous cursor." };
  }
  const reply = await query({ tool: "connectionDiagnostics", ...input.data }).catch(() => null);
  if (!reply) return { isError: true, text: "Connection diagnostics are unavailable from this hub." };
  const page = response.safeParse(reply);
  if (!page.success || page.data.events.length > (input.data.limit ?? 20)) {
    return { isError: true, text: "Invalid connection diagnostics page from the hub." };
  }
  return { isError: false, text: JSON.stringify(page.data satisfies ConnectionDiagnosticsReply) };
}
