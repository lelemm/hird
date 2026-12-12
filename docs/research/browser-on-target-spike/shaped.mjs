// A port of crates/hird-app/tests/support/link.rs `pipe` + `Shape::mobile()`: per chunk, one-way 75 ms +
// uniform jitter [0,30] ms, never reordered, serialized at 125 000 B/s, at most 64 KiB in flight per
// direction (reading stops beyond it), and a whole-link stall gate.
import net from 'node:net';
export const MOBILE = { oneWay: 75, jitter: 30, bps: 125000, window: 64 * 1024 };
export function shapedPair(shape = MOBILE) {
  // returns { a, b, stall(ms), bytes } : a and b are duplex endpoints (net.Socket via loopback)
  const gate = { until: 0 };
  const bytes = { up: 0, down: 0 };
  return new Promise(res => {
    const srv = net.createServer(inner => {
      const outer = net.connect(srvB.address().port, '127.0.0.1');
      outer.setNoDelay(true); inner.setNoDelay(true);
      pipe(inner, outer, 'up'); pipe(outer, inner, 'down');
    });
    const srvB = net.createServer();
    let a, b;
    srvB.on('connection', s => { b = s; s.setNoDelay(true); if (a) res({ a, b, stall: ms => { gate.until = Math.max(gate.until, performance.now() + ms); }, bytes, close: () => { srv.close(); srvB.close(); } }); });
    srvB.listen(0, '127.0.0.1', () => srv.listen(0, '127.0.0.1', () => { a = net.connect(srv.address().port, '127.0.0.1', () => { a.setNoDelay(true); if (b) res({ a, b, stall: ms => { gate.until = Math.max(gate.until, performance.now() + ms); }, bytes, close: () => { srv.close(); srvB.close(); } }); }); }));
  });
  function pipe(from, to, dir) {
    let used = 0, free = 0; const q = []; let busy = false;
    from.on('data', d => {
      bytes[dir] += d.length; used += d.length; if (used > shape.window) from.pause();
      q.push({ at: performance.now(), d }); if (!busy) pump();
    });
    async function pump() {
      busy = true;
      while (q.length) {
        const { at, d } = q.shift();
        const start = Math.max(at + shape.oneWay + Math.random() * shape.jitter, free);
        free = start + (shape.bps ? d.length * 1000 / shape.bps : 0);
        for (;;) { const until = Math.max(gate.until, free); const now = performance.now(); if (until <= now) break; await new Promise(r => setTimeout(r, Math.min(until - now, 20))); }
        to.write(d); used -= d.length; if (used <= shape.window) from.resume();
      }
      busy = false;
    }
  }
}
// length-prefixed messages: [u32 len][u8 kind][payload]
export function framer(sock, onMsg) {
  let buf = Buffer.alloc(0);
  sock.on('data', d => { buf = Buffer.concat([buf, d]); while (buf.length >= 5) { const n = buf.readUInt32BE(0); if (buf.length < 5 + n) break; onMsg(buf[4], buf.subarray(5, 5 + n)); buf = buf.subarray(5 + n); } });
  return (kind, payload) => { const h = Buffer.alloc(5); h.writeUInt32BE(payload.length, 0); h[4] = kind; sock.write(Buffer.concat([h, payload])); };
}
