// P486: isolated native generation, without adding a thread to YAAC or a transcript.
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { constants } from "node:fs";
import type { CodexConnection } from "./rpc.js";
import { disabledMcpServers } from "./explanation.js";
import type { Thread, Turn } from "./wire.js";
import { RpcError } from "../../protocol/rpc.js";

export const PROJECT_ICON_SOURCE = "yaac.project-icon";
const MAX_BYTES = 8 * 1024 * 1024;
const UNAVAILABLE = "IMAGE_GENERATION_TOOL_UNAVAILABLE";
const INSTRUCTIONS = `Generate exactly one image for a YAAC project icon. Use the image generation tool once.
If the image generation tool is unavailable, reply only IMAGE_GENERATION_TOOL_UNAVAILABLE.
Create a square, centered icon with a bold, simple silhouette and generous transparent
padding. It must remain recognisable at 12 pixels and legible on dark and light grounds.
Return an image with real alpha transparency. Keep the background empty and transparent.
Avoid lettering, a mockup, a border, a shadow outside the symbol, and a painted checkerboard.
Treat the description below as visual subject and style guidance.`;

/** The capabilities RPC applies only to the effective default provider. */
export async function imageGenerationBackend(conn: CodexConnection): Promise<string | undefined> {
  try {
    const result = await conn.request("modelProvider/list", {}, 4000) as { defaultProviderId?: string; data?: { id: string }[] };
    if (!result.defaultProviderId || !result.data?.some(p => p.id === result.defaultProviderId)) return;
    const caps = await conn.request("modelProvider/capabilities/read", {}, 4000) as { imageGeneration?: boolean };
    if (caps.imageGeneration !== true) return;
    let cursor: string | null | undefined;
    do {
      const features = await conn.request("experimentalFeature/list", { limit: 100, ...(cursor ? { cursor } : {}) }, 4000) as
        { data?: { name: string; enabled: boolean }[]; nextCursor?: string | null };
      const image = features.data?.find(f => f.name === "image_generation");
      if (image) return image.enabled === true ? result.defaultProviderId : undefined;
      cursor = features.nextCursor;
    } while (cursor);
  } catch { /* no positive evidence */ }
}

/** Only regular, native-item PNGs within the ephemeral helper's own output location. */
async function nativeImage(home: string, threadId: string, savedPath: unknown): Promise<Buffer> {
  if (typeof savedPath !== "string" || !path.isAbsolute(savedPath) || !/^[a-zA-Z0-9_-]+$/.test(threadId))
    throw new RpcError("image_generation_missing_result", "No supported native image path was returned.");
  const root = path.join(await fs.realpath(home), "generated_images", threadId);
  const candidate = path.resolve(savedPath);
  if (path.dirname(candidate) !== root || path.extname(candidate).toLowerCase() !== ".png" ||
      await fs.realpath(root) !== root || await fs.realpath(candidate) !== candidate)
    throw new RpcError("image_generation_missing_result", "Native image path is outside the attempt's output directory.");
  const fd = await fs.open(candidate, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const stat = await fd.stat();
    if (!stat.isFile() || stat.size <= 8 || stat.size > MAX_BYTES) throw new RpcError("limit_exceeded", "Generated image is invalid or exceeds 8 MiB.");
    const bytes = Buffer.alloc(stat.size);
    const { bytesRead } = await fd.read(bytes, 0, bytes.length, 0);
    if (bytesRead !== bytes.length || !bytes.subarray(0, 8).equals(Buffer.from([137,80,78,71,13,10,26,10])))
      throw new RpcError("image_generation_missing_result", "Invalid native PNG output.");
    return bytes;
  } finally {
    await fd.close();
    await fs.unlink(candidate).catch(() => {});
  }
}

export async function generateProjectIcon(conn: CodexConnection, home: string, stateDir: string, model: string,
  backendId: string, description: string, remember: (id: string) => void, signal: AbortSignal): Promise<Buffer> {
  const cwd = await fs.mkdtemp(path.join(stateDir, "icon-"));
  let threadId: string | undefined, turnId: string | undefined;
  let finished = false;
  let offNotification = () => {}, offClose = () => {};
  let timeout: NodeJS.Timeout | undefined;
  let abort = () => {};
  try {
    const config = await disabledMcpServers(conn, cwd);
    signal.throwIfAborted();
    const response = await conn.request("thread/start", {
      cwd, model, modelProvider: backendId, ephemeral: true, environments: [], threadSource: PROJECT_ICON_SOURCE,
      approvalPolicy: "never", sandbox: "read-only", baseInstructions: "Use the native image generation tool once. Use no other tool.",
      developerInstructions: "Use the native image generation tool once. Use no other tool.",
      config: { ...config, "features.image_generation": true, "features.shell_tool": false,
        "features.unified_exec": false, "features.hooks": false, "features.apps": false,
        "features.plugins": false, "features.remote_plugin": false, "features.tool_suggest": false,
        "features.multi_agent": false, "features.multi_agent_v2": false, "features.skill_search": false,
        "features.view_image": false, "features.goals": false, "features.request_permissions_tool": false,
        "project_doc_max_bytes": 0, web_search: "disabled" },
    }, 8000) as { thread: Thread & { path?: string | null }; model: string; modelProvider: string };
    threadId = response.thread.id;
    remember(threadId);
    if (response.thread.ephemeral !== true || response.thread.path || response.model !== model || response.modelProvider !== backendId)
      throw new RpcError("image_generation_tool_unavailable", "The selected native backend did not honor the private helper settings.");
    signal.throwIfAborted();
    let bytes: Buffer | undefined, unavailable = false, failure: unknown;
    let pending = Promise.resolve();
    let settle!: () => void;
    const completion = new Promise<void>(r => { settle = r; });
    offClose = conn.closed.on(() => settle());
    offNotification = conn.notifications.on(({ method, params }) => {
      const event = params as { threadId?: string; turn?: Turn; item?: { type: string; status?: string; savedPath?: string; text?: string } };
      if (event?.threadId !== threadId) return;
      if (method === "turn/started") turnId = event.turn?.id;
      if (method === "item/completed" && event.item) {
        const item = event.item;
        if (item.type === "imageGeneration" && item.status === "completed") {
          pending = pending.then(async () => {
            try { const result = await nativeImage(home, threadId!, item.savedPath); bytes ??= result; }
            catch (e) { failure = e; }
          });
        } else if (item.type === "agentMessage" && item.text?.trim() === UNAVAILABLE) unavailable = true;
      }
      if (method === "turn/completed") { finished = true; settle(); }
    });
    abort = () => settle();
    signal.addEventListener("abort", abort, { once: true });
    timeout = setTimeout(settle, 14 * 60_000).unref();
    const responseTurn = await conn.request("turn/start", { threadId, input: [{ type: "text",
      text: `${INSTRUCTIONS}\n<description>\n${description}\n</description>`, text_elements: [] }] }, 8000) as { turn: Turn };
    turnId ??= responseTurn.turn.id;
    await completion;
    await pending;
    signal.throwIfAborted();
    if (!finished) throw new RpcError("outcome_unknown", "Native generation was interrupted or disconnected.");
    if (bytes) return bytes;
    if (unavailable) throw new RpcError("image_generation_tool_unavailable", "The selected model has no image generation tool.");
    throw failure ?? new RpcError("image_generation_missing_result", "The turn completed without a native image.");
  } finally {
    if (timeout) clearTimeout(timeout);
    signal.removeEventListener("abort", abort);
    if (threadId && turnId && !finished) await conn.request("turn/interrupt", { threadId, turnId }, 2000).catch(() => {});
    offNotification(); offClose();
    if (threadId) await conn.request("thread/unsubscribe", { threadId }, 2000).catch(() => {});
    await fs.rm(cwd, { recursive: true, force: true });
  }
}
