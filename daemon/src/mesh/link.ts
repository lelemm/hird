// What the `hirdd mcp` bridge and the daemon share, kept free of any dependency so the bridge's
// own bundle stays small (docs/10-agent-mesh.md#attaching-the-mcp-server).

/** The 4-byte magic a bridge writes first on the daemon's socket (never the start of a HIRD frame). */
export const BRIDGE_MAGIC = Buffer.from("YMCP", "ascii");

/** A socket loss detaches the bridge. Explicit MCP cancellation can end the tool call. */
export const BRIDGE_DISCONNECTED = "bridge disconnected";

/** An error as one readable line for an agent: never a stack trace. */
export function readable(e: unknown): string {
  const m = (e as { message?: unknown })?.message;
  return typeof m === "string" && m ? m : "the hird tool failed";
}

/** MCP content of a tool result: the text, or the image after its caption if it has one. */
export function toolContent(r: { text: string; caption?: string; image?: { type: "image"; mimeType: string; data: string } }): ({ type: "text"; text: string } | { type: "image"; mimeType: string; data: string })[] {
  if (!r.image) return [{ type: "text", text: r.text }];
  return r.caption ? [{ type: "text", text: r.caption }, r.image] : [r.image];
}
