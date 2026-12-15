#!/usr/bin/env node
// Native messaging host stand-in for `hirdd`'s bridge: relays the browser's length-prefixed messages to hirdd's
// user-only Unix socket as newline-delimited JSON, and back. No listener of its own.
import net from 'node:net';
const SOCK = process.env.HIRDD_SOCK || '/tmp/bext/hirdd.sock';
const s = net.connect(SOCK);
s.write(JSON.stringify({ type: 'host-start', argv: process.argv.slice(2), ppid: process.ppid, pid: process.pid }) + '\n');
let buf = Buffer.alloc(0);
process.stdin.on('data', d => { buf = Buffer.concat([buf, d]); while (buf.length >= 4) { const n = buf.readUInt32LE(0); if (buf.length < 4 + n) break; s.write(buf.subarray(4, 4 + n).toString() + '\n'); buf = buf.subarray(4 + n); } });
process.stdin.on('end', () => { s.end(); process.exit(0); });
let sb = '';
s.on('data', d => { sb += d; let i; while ((i = sb.indexOf('\n')) >= 0) { const line = sb.slice(0, i); sb = sb.slice(i + 1); const b = Buffer.from(line); const h = Buffer.alloc(4); h.writeUInt32LE(b.length); process.stdout.write(Buffer.concat([h, b])); } });
s.on('error', () => process.exit(1)); s.on('close', () => process.exit(0));
