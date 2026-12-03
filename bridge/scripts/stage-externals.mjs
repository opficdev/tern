// Copies the packages the packed bridge loads from disk into `<out>/node_modules`,
// as upstream's CLI archive stages its runtime externals: the packages
// `scripts/lib/cli-external-packages.ts` keeps outside the bundle that the
// bundle names, and every package they depend on, resolved from upstream's
// server package in the installed checkout and copied without its links.
//
// node stage-externals.mjs <installed upstream checkout> <out folder>
import * as Fs from "node:fs";
import { createRequire } from "node:module";
import * as Path from "node:path";
import { pathToFileURL } from "node:url";

const [upstream, out] = process.argv.slice(2);
if (!upstream || !out) {
  process.stderr.write("usage: node stage-externals.mjs <upstream checkout> <out folder>\n");
  process.exit(2);
}
const { isExternalCliDependency } = await import(
  pathToFileURL(Path.join(upstream, "scripts/lib/cli-external-packages.ts")).href
);

const bundle = Fs.readdirSync(out)
  .filter((name) => name.endsWith(".mjs"))
  .map((name) => Fs.readFileSync(Path.join(out, name), "utf8"))
  .join("\n");

/** The folder of package `name` as `from` (a package folder) resolves it, links followed. */
const packageDir = (name, from) => {
  let dir = from;
  for (;;) {
    const candidate = Path.join(dir, "node_modules", name, "package.json");
    if (Fs.existsSync(candidate)) return Fs.realpathSync(Path.dirname(candidate));
    const parent = Path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
};

const server = Path.join(upstream, "apps/server");
const serverManifest = JSON.parse(Fs.readFileSync(Path.join(server, "package.json"), "utf8"));
const named = (name) => bundle.includes(`"${name}"`) || bundle.includes(`"${name}/`);

// Every external package the server's dependencies reach that the bundle names.
const roots = new Set();
const seen = new Set();
const walk = (name, from) => {
  const dir = packageDir(name, from);
  if (!dir || seen.has(dir)) return;
  seen.add(dir);
  if (isExternalCliDependency(name) && named(name)) roots.add(name);
  const manifest = JSON.parse(Fs.readFileSync(Path.join(dir, "package.json"), "utf8"));
  for (const dependency of Object.keys({ ...manifest.dependencies, ...manifest.optionalDependencies })) {
    walk(dependency, dir);
  }
};
for (const name of Object.keys(serverManifest.dependencies)) walk(name, server);

// Copies a root and what it depends on, flat; a second version of a package
// goes beside the package that needs it, as npm nests it.
const modules = Path.join(out, "node_modules");
const placed = new Map();
const place = (name, from, into) => {
  const dir = packageDir(name, from);
  if (!dir) return; // An optional dependency for another platform.
  const flat = Path.join(modules, name);
  const existing = placed.get(flat);
  if (existing === dir) return;
  const target = existing === undefined ? flat : Path.join(into, "node_modules", name);
  if (placed.get(target) === dir) return;
  placed.set(target, dir);
  Fs.cpSync(dir, target, { recursive: true, dereference: true, filter: (path) => !path.includes(`${Path.sep}node_modules${Path.sep}.bin`) });
  const manifest = JSON.parse(Fs.readFileSync(Path.join(dir, "package.json"), "utf8"));
  for (const dependency of Object.keys({ ...manifest.dependencies, ...manifest.optionalDependencies })) {
    place(dependency, dir, target);
  }
};
Fs.rmSync(modules, { recursive: true, force: true });
for (const root of [...roots].sort()) place(root, server, modules);
process.stdout.write(`staged ${[...roots].sort().join(", ")} (${placed.size} packages)\n`);
