// Only loaded inside the low-priority process. The SDK parses a whole snapshot synchronously.
import { said, type SessionRead, type HistoryPage } from "../../search/records.js";
import { loadRealSdk } from "./sdk.js";
import { historyItems } from "./translate.js";

export async function sessionPage(read: SessionRead, updated: number): Promise<HistoryPage> {
  const sdk = await loadRealSdk(() => read.configDir);
  try {
    const messages = read.agent ? await sdk.getSubagentMessages(read.session, read.agent)
      : await sdk.getSessionMessages(read.session);
    const items = historyItems(messages, read.cwd, { subagent: !!read.agent, search: true });
    // When no timestamp is available, preserve order up to last activity.
    const rows = items.flatMap((item, i) => {
      const row = said(item, updated - (items.length - i - 1));
      return row ? [row] : [];
    });
    return { rows, cursor: null, full: true };
  } finally {
    sdk.dispose?.();
  }
}
