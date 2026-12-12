// Stand-in hirdd: a WebSocket server on 127.0.0.1 only (no deps), with mutual HMAC auth and an Origin check.
import http from 'node:http';
import crypto from 'node:crypto';
export const sleep = ms => new Promise(r => setTimeout(r, ms));
const hmac = (s, m) => crypto.createHmac('sha256', s).update(m).digest('hex');
export function start({ port = 0, secret, allowedOrigin, pairing = false, host = '127.0.0.1', log = () => {} } = {}) {
  const conns = []; const waiters = []; const rejects = [];
  const srv = http.createServer((q, r) => { r.writeHead(426); r.end(); });
  srv.on('upgrade', (req, sock) => {
    const origin = req.headers.origin;
    if (allowedOrigin && origin !== allowedOrigin) { rejects.push({ why: 'origin', origin }); sock.end('HTTP/1.1 403 Forbidden\r\n\r\n'); return; }
    const acc = crypto.createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${acc}\r\n\r\n`);
    sock.setNoDelay(true);
    const c = { sock, origin, id: 0, pend: new Map(), ev: [], hello: null, t: Date.now(), rx: 0, rxBytes: 0, authed: false };
    const sendRaw = s => { const b = Buffer.from(s); let h; if (b.length < 126) { h = Buffer.from([0x81, b.length]); } else if (b.length < 65536) { h = Buffer.alloc(4); h[0] = 0x81; h[1] = 126; h.writeUInt16BE(b.length, 2); } else { h = Buffer.alloc(10); h[0] = 0x81; h[1] = 127; h.writeBigUInt64BE(BigInt(b.length), 2); } if (!sock.destroyed) sock.write(Buffer.concat([h, b])); };
    c.send = m => sendRaw(JSON.stringify(m));
    let buf = Buffer.alloc(0); let frag = [];
    sock.on('data', d => { buf = Buffer.concat([buf, d]);
      for (;;) { if (buf.length < 2) break; const op = buf[0] & 0x0f, fin = buf[0] & 0x80; let len = buf[1] & 0x7f, off = 2;
        if (len === 126) { if (buf.length < 4) break; len = buf.readUInt16BE(2); off = 4; } else if (len === 127) { if (buf.length < 10) break; len = Number(buf.readBigUInt64BE(2)); off = 10; }
        const masked = buf[1] & 0x80; const mk = masked ? buf.subarray(off, off + 4) : null; if (masked) off += 4;
        if (buf.length < off + len) break;
        const pl = Buffer.from(buf.subarray(off, off + len)); if (mk) for (let i = 0; i < pl.length; i++) pl[i] ^= mk[i & 3];
        buf = buf.subarray(off + len);
        if (op === 8) { sock.end(); return; } if (op === 9) { sock.write(Buffer.concat([Buffer.from([0x8a, pl.length]), pl])); continue; }
        if (op === 1 || op === 0) { frag.push(pl); if (!fin) continue; const txt = Buffer.concat(frag).toString(); frag = []; c.rx++; c.rxBytes += txt.length; onMsg(JSON.parse(txt)); } } });
    sock.on('close', () => { c.closed = Date.now(); log('closed', c.hello?.instance); });
    sock.on('error', () => {});
    const myNonce = crypto.randomUUID();
    function onMsg(m) {
      if (m.type === 'hello1') { if (pairing) c.send({ type: 'pair', secret }); c.send({ type: 'challenge', nonce: myNonce, proof: hmac(secret, 'hirdd:' + m.nonce) }); return; }
      if (m.type === 'hello2') { if (m.proof !== hmac(secret, 'ext:' + myNonce)) { rejects.push({ why: 'proof', instance: m.instance }); sock.end(); return; }
        c.authed = true; c.hello = { ...m, at: Date.now() }; conns.push(c); waiters.splice(0).forEach(w => w()); return; }
      if (m.type === 'reject') { rejects.push({ why: 'extension rejected hirdd: ' + m.why }); return; }
      if (!c.authed) return;
      if (m.type === 'reply' && c.pend.has(m.id)) { c.pend.get(m.id)(m); c.pend.delete(m.id); return; }
      c.ev.forEach(f => f(m));
    }
    c.cmd = (op, args = {}) => new Promise((res, rej) => { const id = ++c.id; c.pend.set(id, m => m.ok ? res(m.result) : rej(new Error(m.result))); c.send({ id, op, ...args }); });
    c.cdp = (tabId, method, params) => c.cmd('cdp', { tabId, method, params });
    c.on = f => c.ev.push(f);
  });
  return new Promise(res => srv.listen(port, host, () => res({ srv, port: srv.address().port, conns, rejects,
    next: (ms = 30000) => new Promise((ok, no) => { const n = conns.length; const w = () => { if (conns.length > n) ok(conns[conns.length - 1]); }; waiters.push(w); setTimeout(() => no(new Error('no authenticated hello in ' + ms + ' ms')), ms); }) })));
}
