// Read-only: time getSessionMessages for every top-level Claude session; sizes only.
import fs from "node:fs"; import path from "node:path";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const { getSessionMessages } = await import(DEPS + "/node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs");
const root = path.join(process.env.HOME, ".claude/projects"); const rows=[];
const files=[]; for (const d of fs.readdirSync(root)) { const p=path.join(root,d); if(!fs.statSync(p).isDirectory()) continue; for (const f of fs.readdirSync(p)) if (f.endsWith(".jsonl")) files.push(path.join(p,f)); }
const textOf=(c)=>typeof c==="string"?c:Array.isArray(c)?c.filter(b=>b?.type==="text").map(b=>b.text).join("\n"):"";
let tot={file:0,user:0,agent:0,toolIO:0,ms:0,msgs:0};
for (const f of files) { const id=path.basename(f,".jsonl"); const size=fs.statSync(f).size; const t0=performance.now();
  let msgs; try { msgs = await getSessionMessages(id, { dir: undefined }); } catch(e) { continue; } const ms=performance.now()-t0;
  let user=0, agent=0, toolIO=0;
  for (const m of msgs) { const c=m.message?.content; if (m.parent_tool_use_id) continue;
    if (m.type==="user") user+=Buffer.byteLength(textOf(c)); else if (m.type==="assistant") agent+=Buffer.byteLength(textOf(c));
    if (Array.isArray(c)) for (const b of c) if (b.type==="tool_use"||b.type==="tool_result") toolIO+=Buffer.byteLength(JSON.stringify(b)); }
  rows.push({size,ms,n:msgs.length,user,agent}); tot.file+=size; tot.user+=user; tot.agent+=agent; tot.toolIO+=toolIO; tot.ms+=ms; tot.msgs+=msgs.length; }
rows.sort((a,b)=>a.ms-b.ms); const q=p=>rows[Math.min(rows.length-1,Math.floor(rows.length*p))];
const big=[...rows].sort((a,b)=>b.size-a.size)[0];
console.log(JSON.stringify({sessions:rows.length, fileMB:(tot.file/1e6).toFixed(1), msgs:tot.msgs, textMB:((tot.user+tot.agent)/1e6).toFixed(2), userMB:(tot.user/1e6).toFixed(2), agentMB:(tot.agent/1e6).toFixed(2), toolIOMB:(tot.toolIO/1e6).toFixed(1), totalReadMs:Math.round(tot.ms), MBps:(tot.file/1e6/(tot.ms/1e3)).toFixed(0), p50ms:q(.5).ms.toFixed(1), p95ms:q(.95).ms.toFixed(1), maxms:rows.at(-1).ms.toFixed(0), largest:{MB:(big.size/1e6).toFixed(1),ms:big.ms.toFixed(0)}, rssMB:(process.memoryUsage().rss/1e6).toFixed(0)}));
