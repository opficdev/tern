// Runs the bridge from source against an upstream checkout that has its
// packages installed: `TERN_UPSTREAM_DIR=<checkout> node --import
// ./src/dev.mjs src/main.ts`. Bare imports resolve as they would inside
// upstream's server, and `#upstream/<path>` names a file in the checkout.
import { registerHooks } from "node:module";
import { pathToFileURL } from "node:url";

import { SETTINGS_EXPORT, SETTINGS_MODULE } from "./settingsExport.mjs";

const upstream = process.env.TERN_UPSTREAM_DIR?.replace(/\/+$/, "");
if (!upstream) {
  process.stderr.write("TERN_UPSTREAM_DIR must name an upstream checkout with its packages installed\n");
  process.exit(2);
}
const upstreamUrl = pathToFileURL(`${upstream}/`).href;
// Bare specifiers resolve from upstream's server package, which depends on
// every provider package the bridge loads.
const anchor = pathToFileURL(`${upstream}/apps/server/src/bin.ts`).href;

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.startsWith("#upstream/")) {
      return next(new URL(specifier.slice("#upstream/".length), upstreamUrl).href, context);
    }
    const bare =
      !specifier.startsWith(".") &&
      !specifier.startsWith("/") &&
      !specifier.startsWith("#") &&
      !/^[a-z]+:/.test(specifier);
    if (bare && context.parentURL && !context.parentURL.startsWith(upstreamUrl)) {
      return next(specifier, { ...context, parentURL: anchor });
    }
    return next(specifier, context);
  },
  load(url, context, next) {
    const loaded = next(url, context);
    if (url !== new URL(SETTINGS_MODULE, upstreamUrl).href) return loaded;
    return { ...loaded, source: `${loaded.source}\n${SETTINGS_EXPORT}` };
  },
});
