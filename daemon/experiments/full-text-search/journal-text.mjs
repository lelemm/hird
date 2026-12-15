// Sizes only. Final version of each item per thread; categories of indexable text.
import fs from "node:fs"; import path from "node:path";
const root = process.argv[2]; const cat = {}; const add=(c,s)=>{if(!s)return;const b=Buffer.byteLength(s);(cat[c]??={n:0,b:0});cat[c].n++;cat[c].b+=b};
let threads=0, perThread=[]; const t0=performance.now(); let bytes=0;
for (const t of fs.readdirSync(root)) {
  let j; try { j = fs.readFileSync(path.join(root,t,"journal/events.jsonl"),"utf8"); } catch { continue; }
  threads++; bytes+=j.length; const items=new Map(); let tb=0;
  for (const l of j.split("\n")) { if(!l) continue; let e; try{e=JSON.parse(l)}catch{continue}; const it=e.event?.item; if(it?.id) items.set(it.id, it); }
  try { const th=JSON.parse(fs.readFileSync(path.join(root,t,"thread.json"),"utf8")); add("title", th.title); tb+=Buffer.byteLength(th.title??""); } catch {}
  for (const it of items.values()) { let c=null, s=null;
    switch(it.kind){
      case "userMessage": c="user"; s=(it.parts??[]).filter(p=>p.type==="text").map(p=>p.text).join("\n"); break;
      case "agentMessage": c="agent"; s=it.text; break;
      case "meshSent": case "meshReceived": c="mesh"; s=it.message?.text; break;
      case "proposedPlan": c="plan"; s=it.text ?? it.plan; break;
      case "reasoning": c="reasoning(not indexed)"; s=typeof it.summary==="string"?it.summary:it.reasoning; break;
      case "toolCall": if(it.agentCall) break; c="toolCmd(opt-in)"; s=[it.title, typeof it.input?.command==="string"?it.input.command:(Array.isArray(it.input?.command)?it.input.command.join(" "):""), it.input?.file_path??it.input?.path??""].filter(Boolean).join(" ");
        add("toolOutput(not indexed)", typeof it.output==="string"?it.output:""); break;
    }
    if (c) { add(c,s); if(!c.includes("not")&&!c.includes("opt")) tb+=Buffer.byteLength(s??""); }
  }
  perThread.push(tb);
}
const ms=performance.now()-t0; perThread.sort((a,b)=>a-b);
const idx=["title","user","agent","mesh","plan"].reduce((a,c)=>a+(cat[c]?.b??0),0);
console.log(JSON.stringify({threads, journalMB:(bytes/1e6).toFixed(1), parseMs:Math.round(ms), indexableMB:(idx/1e6).toFixed(2), pctOfJournal:(idx/bytes*100).toFixed(2), cat, perThreadIndexable:{p50:perThread[perThread.length>>1],p95:perThread[Math.floor(perThread.length*.95)],max:perThread.at(-1)}},null,1));
