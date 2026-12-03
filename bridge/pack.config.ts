// Packs the bridge into one module with upstream's own packer settings
// (`apps/server/vite.config.ts`): the packages `scripts/lib/cli-external-packages.ts`
// lists stay outside the bundle, and the rest of upstream's code is inlined.
// `scripts/bundle-bridge.sh` copies this file into a stage folder and runs
// upstream's `vp pack` there, so the upstream checkout is only read.
//
// TERN_UPSTREAM_DIR names the installed checkout, TERN_BRIDGE_SOURCE this
// repository's `bridge/src`, and TERN_BRIDGE_OUT the output folder.
import * as NodePath from "node:path";
import { pathToFileURL } from "node:url";

const upstream = process.env.TERN_UPSTREAM_DIR!.replace(/\/+$/, "");
const source = process.env.TERN_BRIDGE_SOURCE!.replace(/\/+$/, "");
const outDir = process.env.TERN_BRIDGE_OUT!;

const { defineConfig } = await import(
  pathToFileURL(NodePath.join(upstream, "node_modules/vite-plus/dist/index.js")).href
);
const { isExternalCliDependency, shouldBundleCliDependency } = await import(
  pathToFileURL(NodePath.join(upstream, "scripts/lib/cli-external-packages.ts")).href
);

const { SETTINGS_EXPORT, SETTINGS_MODULE } = await import(
  pathToFileURL(NodePath.join(source, "settingsExport.mjs")).href
);

// Bare imports resolve as they would inside upstream's server package, as
// `src/dev.mjs` does when the bridge runs from source.
const anchor = NodePath.join(upstream, "apps/server/src/bin.ts");
const isBare = (id: string) =>
  !id.startsWith(".") && !id.startsWith("/") && !id.startsWith("#") && !/^[a-z]+:/.test(id);

export default defineConfig({
  pack: {
    entry: { bin: NodePath.join(source, "bin.ts") },
    outDir,
    format: "esm",
    platform: "node",
    sourcemap: false,
    clean: true,
    plugins: [
      {
        name: "tern:upstream-resolve",
        async resolveId(id: string, importer: string | undefined, options: object) {
          if (id.startsWith("#upstream/")) {
            return NodePath.join(upstream, id.slice("#upstream/".length));
          }
          if (isBare(id) && importer?.startsWith(source)) {
            return this.resolve(id, anchor, { ...options, skipSelf: true });
          }
          return null;
        },
      },
      {
        // The settings check (`src/settingsCheck.ts`) decodes a file exactly as
        // upstream's server reads it, with a function upstream does not export.
        name: "tern:settings-decode",
        transform(code: string, id: string) {
          if (id !== NodePath.join(upstream, SETTINGS_MODULE)) return null;
          return { code: `${code}\n${SETTINGS_EXPORT}`, map: null };
        },
      },
      {
        // Upstream's text names its app, in messages a user sees ("… in T3 Code
        // settings") and in prompts a model reads ("this T3 Code thread"). The
        // packed bridge says tern instead. "T3 Code for GitHub" is the name of
        // upstream's GitHub app, which stays as it is. The bridge run from
        // source keeps upstream's text, so the harnesses still compare it.
        name: "tern:app-name",
        transform(code: string, id: string) {
          // The bridge's own MCP server takes upstream's name too ("T3 Code").
          const ours = id.startsWith(`${upstream}/`) || id.startsWith(`${source}/`);
          if (!ours || id.includes("/node_modules/")) return null;
          if (!code.includes("T3 Code")) return null;
          return { code: code.replace(/T3 Code(?! for GitHub)/g, "tern"), map: null };
        },
      },
    ],
    alias: { "jsonc-parser": "jsonc-parser/lib/esm/main.js" },
    deps: {
      alwaysBundle: shouldBundleCliDependency,
      neverBundle: (id: string) => isExternalCliDependency(id),
      onlyBundle: false,
    },
    define: {
      // The baseline the bridge reports in `initialize`, which tern-server checks.
      "process.env.TERN_BRIDGE_BASELINE": JSON.stringify(process.env.TERN_BRIDGE_BASELINE!),
      __T3CODE_BUILD_CHANNEL__: JSON.stringify("latest"),
      __T3CODE_TELEMETRY_CHANNEL__: JSON.stringify("dev"),
      __T3CODE_BUILD_RELAY_URL__: JSON.stringify(""),
      __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__: JSON.stringify(""),
      __T3CODE_BUILD_CLERK_CLI_OAUTH_CLIENT_ID__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_URL__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_DATASET__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_TOKEN__: JSON.stringify(""),
    },
  },
});
