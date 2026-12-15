#!/usr/bin/env node
// Builds HIRD's browser extension (P638) from extension/src into dist/extension/:
//
//   hird-browser-extension/                 the unpacked extension ("Load unpacked" picks this)
//   hird-browser-extension-<version>.zip    the same files, for the GitHub release
//
//   node scripts/build-extension.mjs [--out <dir>]
//
// Reproducible: the same sources and build id give the same bytes. Entries are sorted, stored
// without compression, and dated 1980-01-01, so no zlib version or clock changes the archive.
// The version follows the rest of the build (scripts/build-id.sh): daemon/package.json's version,
// with HIRD_BUILD_ID as the fourth part (Chrome allows four numbers, each below 65536) and in
// `version_name` as `<version>+<id>`; without an id it is a development build (`+dev`, fourth part 0).
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync} from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32 } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const outArg = args.indexOf("--out");
const out = outArg >= 0 ? args[outArg + 1] : join(root, "dist", "extension");

export function extensionVersion(pkgVersion, buildId) {
  const id = (buildId ?? "").trim();
  if (!/^\d+\.\d+\.\d+$/.test(pkgVersion)) throw new Error(`unexpected version ${pkgVersion}`);
  if (id && !/^[0-9]+$/.test(id)) throw new Error(`HIRD_BUILD_ID must be a number, not '${id}'`);
  if (id && Number(id) > 65535) throw new Error(`build id ${id} does not fit an extension version part`);
  return { version: `${pkgVersion}.${id || "0"}`, versionName: `${pkgVersion}+${id || "dev"}` };
}

function files(dir) {
  return readdirSync(dir).flatMap(name => {
    const p = join(dir, name);
    return statSync(p).isDirectory() ? files(p) : [p];
  });
}

/** A zip of `entries` ([name, bytes], sorted), stored, every date 1980-01-01 00:00. */
export function storedZip(entries) {
  const local = [], central = [];
  let offset = 0;
  for (const [name, data] of entries) {
    const n = Buffer.from(name, "utf8");
    const crc = crc32(data) >>> 0;
    const h = Buffer.alloc(30);
    h.writeUInt32LE(0x04034b50, 0); h.writeUInt16LE(20, 4); h.writeUInt16LE(0x0800, 6); h.writeUInt16LE(0, 8);
    h.writeUInt16LE(0, 10); h.writeUInt16LE(0x21, 12); h.writeUInt32LE(crc, 14);
    h.writeUInt32LE(data.length, 18); h.writeUInt32LE(data.length, 22); h.writeUInt16LE(n.length, 26); h.writeUInt16LE(0, 28);
    local.push(h, n, data);
    const c = Buffer.alloc(46);
    c.writeUInt32LE(0x02014b50, 0); c.writeUInt16LE(20, 4); c.writeUInt16LE(20, 6); c.writeUInt16LE(0x0800, 8); c.writeUInt16LE(0, 10);
    c.writeUInt16LE(0, 12); c.writeUInt16LE(0x21, 14); c.writeUInt32LE(crc, 16); c.writeUInt32LE(data.length, 20);
    c.writeUInt32LE(data.length, 24); c.writeUInt16LE(n.length, 28); c.writeUInt32LE(offset, 42);
    central.push(c, n);
    offset += 30 + n.length + data.length;
  }
  const cd = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(entries.length, 8); end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...local, cd, end]);
}

/** The extension's files as [name, bytes], sorted, with the manifest's version filled in. */
export function extensionFiles(buildId = process.env.HIRD_BUILD_ID) {
  const src = join(root, "extension", "src");
  const pkg = JSON.parse(readFileSync(join(root, "daemon", "package.json"), "utf8"));
  const { version, versionName } = extensionVersion(pkg.version, buildId);
  const entries = new Map();
  for (const p of files(src)) {
    const name = relative(src, p).split("\\").join("/");
    if (name === "test-pairing.json") throw new Error("extension/src must not contain test-pairing.json");
    entries.set(name, readFileSync(p));
  }
  const manifest = JSON.parse(entries.get("manifest.json").toString("utf8"));
  manifest.version = version;
  manifest.version_name = versionName;
  entries.set("manifest.json", Buffer.from(JSON.stringify(manifest, null, 2) + "\n"));
  // The window's icon, at the sizes the manifest names (Chrome scales the 256 one to 128).
  const icons = join(root, "crates", "hird-app", "assets", "icon");
  entries.set("icons/16.png", readFileSync(join(icons, "16.png")));
  entries.set("icons/48.png", readFileSync(join(icons, "48.png")));
  entries.set("icons/128.png", readFileSync(join(icons, "256.png")));
  return { version, versionName, entries: [...entries].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)) };
}

/** The extension id Chrome derives from the manifest's public key. */
export function extensionId(manifestKey) {
  const hex = createHash("sha256").update(Buffer.from(manifestKey, "base64")).digest("hex").slice(0, 32);
  return [...hex].map(c => String.fromCharCode(97 + parseInt(c, 16))).join("");
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const { version, versionName, entries } = extensionFiles();
  const unpacked = join(out, "hird-browser-extension");
  rmSync(unpacked, { recursive: true, force: true });
  for (const [name, data] of entries) {
    mkdirSync(dirname(join(unpacked, name)), { recursive: true });
    writeFileSync(join(unpacked, name), data);
  }
  const zip = storedZip(entries);
  const zipName = `hird-browser-extension-${versionName.replace("+", "-")}.zip`;
  writeFileSync(join(out, zipName), zip);
  const key = JSON.parse(entries.find(([n]) => n === "manifest.json")[1].toString()).key;
  console.log(JSON.stringify({ version, versionName, id: extensionId(key), unpacked, zip: join(out, zipName), size: zip.length,
    sha256: createHash("sha256").update(zip).digest("hex") }));
}
