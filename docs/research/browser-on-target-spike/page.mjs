// Serves the test page on loopback.
import http from 'node:http';
export const PAGE = `<!doctype html><html><head><meta name=viewport content="width=device-width,initial-scale=1">
<style>body{margin:0;font:16px sans-serif} .row{height:60px;border-bottom:1px solid #ccc;padding:8px;background:linear-gradient(90deg,hsl(var(--h),70%,80%),#fff)} img{display:block}</style></head><body>
<input id=inp placeholder=type><textarea id=ta></textarea>
<div id=rows></div>
<script>
const r=document.getElementById('rows');for(let i=0;i<400;i++){const d=document.createElement('div');d.className='row';d.style.setProperty('--h',(i*37)%360);d.textContent='Row '+i+' — lorem ipsum dolor sit amet, consectetur adipiscing elit '+i*i;r.appendChild(d);}
window.__ev=[];const T=e=>window.__ev.push({t:e.type,ts:e.timeStamp,now:performance.now(),x:e.clientX??(e.touches&&e.touches[0]?.clientX),y:e.clientY??(e.touches&&e.touches[0]?.clientY),n:e.touches?.length,pt:e.pointerType,tr:e.isTrusted,co:e.getCoalescedEvents?e.getCoalescedEvents().length:0});
for(const k of ['pointermove','pointerdown','pointerup','touchstart','touchmove','touchend','mousemove','wheel','scroll','scrollend'])addEventListener(k,T,{passive:true,capture:true});
document.addEventListener('focusin',e=>window.__focus&&__focus(JSON.stringify({in:e.target.tagName,editable:e.target.isContentEditable||/INPUT|TEXTAREA/.test(e.target.tagName)})));
document.addEventListener('focusout',e=>window.__focus&&__focus(JSON.stringify({out:e.target.tagName})));
</script></body></html>`;
export function serve() {
  const s = http.createServer((q, r) => { r.writeHead(200, { 'content-type': 'text/html' }); r.end(PAGE); });
  return new Promise(res => s.listen(0, '127.0.0.1', () => res({ s, url: `http://127.0.0.1:${s.address().port}/` })));
}
