// Checks a packed bridge: every module its chunks name beside themselves ("./<name>.mjs", as an
// import, a dynamic import or a worker's `new URL(…, import.meta.url)`) is in the folder. A
// worker upstream runs from a file next to its chunk, which the packer only writes when it is
// an entry, is missing otherwise, and the bridge then hangs waiting for it: Claude's history
// worker was (`pack.config.ts`).
//
// usage: node bridge/scripts/check-pack.mjs <packed bridge>
import * as fs from "node:fs";
import * as path from "node:path";

const out = process.argv[2];
if (!out) {
  console.error("usage: node bridge/scripts/check-pack.mjs <packed bridge>");
  process.exit(2);
}
// Chunks are `.mjs`; the `.js` names inlined packages carry in their text are not files.
const sibling = /["'`]\.\/([A-Za-z0-9_.-]+\.mjs)["'`]/g;
const missing = new Map();
let chunks = 0;
for (const file of fs.readdirSync(out)) {
  if (!file.endsWith(".mjs")) continue;
  chunks += 1;
  for (const [, name] of fs.readFileSync(path.join(out, file), "utf8").matchAll(sibling)) {
    if (!fs.existsSync(path.join(out, name))) missing.set(name, file);
  }
}
if (!fs.existsSync(path.join(out, "bin.mjs"))) missing.set("bin.mjs", "the bridge's entry");
if (missing.size > 0) {
  for (const [name, file] of missing) console.error(`${file} names ./${name}, which is not packed`);
  process.exit(1);
}
console.log(`the packed bridge's ${chunks} chunks name no missing module`);
