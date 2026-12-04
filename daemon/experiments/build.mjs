// On-demand scaling probe: bundles the experiment scripts into dist/exp/.
import { build } from "esbuild";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
for (const name of process.argv.slice(2)) {
  await build({
    entryPoints: [join(root, `experiments/${name}.ts`)],
    external: ["@lydell/node-pty*"],
    outfile: join(root, `dist/exp/${name}.mjs`),
    bundle: true,
    platform: "node",
    target: "node22",
    format: "esm",
    logLevel: "warning",
    banner: {
      js: ['import { createRequire as __yaacCreateRequire } from "node:module";', "const require = __yaacCreateRequire(import.meta.url);"].join("\n"),
    },
    define: { __YAAC_BUILD__: JSON.stringify("0.1.0+exp") },
  });
}
