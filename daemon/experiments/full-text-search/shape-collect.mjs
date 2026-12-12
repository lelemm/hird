// Numbers only: per real thread, the byte length of each indexable item. Written outside the repo.
import fs from "node:fs"; import path from "node:path";
const DIR = process.env.FTS_DIR ?? "/var/tmp/hird-fts"; // scratch: corpora, indexes (on disk, not tmpfs)
const DEPS = process.env.FTS_DEPS ?? DIR + "/deps"; // npm install @anthropic-ai/claude-agent-sdk minisearch
const { getSessionMessages } = await import(DEPS + "/node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs");
const out = [];
const walk=(d)=>fs.readdirSync(d,{withFileTypes:true}).flatMap(e=>e.isDirectory()?walk(path.join(d,e.name)):e.name.endsWith(".jsonl")?[path.join(d,e.name)]:[]);
for (const f of walk(path.join(process.env.HOME,".codex/sessions"))) { const L=[];
  for (const l of fs.readFileSync(f,"utf8").split("\n")) { if(!l) continue; let e; try{e=JSON.parse(l)}catch{continue}
    if (e.type==="event_msg"&&e.payload?.type==="item_completed") { const i=e.payload.item; if ((i?.type==="UserMessage"||i?.type==="AgentMessage")&&Array.isArray(i.content)) { const n=Buffer.byteLength(i.content.map(c=>c.text??"").join("\n")); if(n) L.push(n); } } }
  if (L.length) out.push(L); }
const root=path.join(process.env.HOME,".claude/projects");
for (const d of fs.readdirSync(root)) { const p=path.join(root,d); if(!fs.statSync(p).isDirectory()) continue;
  for (const f of fs.readdirSync(p)) { if(!f.endsWith(".jsonl")) continue; let msgs; try{msgs=await getSessionMessages(path.basename(f,".jsonl"))}catch{continue} const L=[];
    for (const m of msgs) { if (m.parent_tool_use_id||!(m.type==="user"||m.type==="assistant")) continue; const c=m.message?.content; const t=typeof c==="string"?c:Array.isArray(c)?c.filter(b=>b?.type==="text").map(b=>b.text).join("\n"):""; const n=Buffer.byteLength(t); if(n) L.push(n); }
    if (L.length) out.push(L); } }
fs.writeFileSync(DIR + "/shape.json", JSON.stringify(out));
const per=out.map(L=>L.reduce((a,b)=>a+b,0)).sort((a,b)=>a-b); const items=out.flat().sort((a,b)=>a-b); const q=(a,p)=>a[Math.min(a.length-1,Math.floor(a.length*p))];
console.log(JSON.stringify({threads:out.length, items:items.length, totalMB:(per.reduce((a,b)=>a+b,0)/1e6).toFixed(2), perThread:{p50:q(per,.5),p95:q(per,.95),max:per.at(-1)}, perItem:{p50:q(items,.5),p95:q(items,.95),max:items.at(-1)}, itemsPerThread:{p50:q(out.map(l=>l.length).sort((a,b)=>a-b),.5), max:Math.max(...out.map(l=>l.length))}}));
