// Records what own mode serves before a user changes anything, from upstream's
// own code at the checkout in TERN_UPSTREAM_DIR:
//
// - settings-defaults.json: the settings `server.getSettings` answers for an
//   empty settings.json, encoded as on the wire. Own mode lays settings.json
//   over them and strips them before it writes the file.
// - keybindings-defaults.json: the keybindings and issues upstream serves
//   when keybindings.json is missing.
// - image-extensions.json: the image file extensions Effect's MIME table
//   gives a type (`Mime.getExtension`), for the types whose extension
//   `inferImageExtension` keeps, and the type it gives `.bin`
//   (`Mime.getType`), which an attachment stored without a known image type
//   is served as.
// - rpc-scopes.json: the scope each RPC method requires (`RPC_REQUIRED_SCOPES`),
//   and the `requiredScope` a refusal names for each scope
//   (`authScopeRequiredResponse`), which own mode checks on its sockets.
//
//   TERN_UPSTREAM_DIR=<installed checkout> HOME=<scratch> node \
//     --import ./src/dev.mjs scripts/record-own-baseline.ts <scratch base dir>
//
// Run it again when the baseline moves, in the bump PR.

import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  AuthEnvironmentScope,
  ServerConfigIssue,
  ResolvedKeybindingsConfig,
  ServerSettings,
  authScopeRequiredResponse,
} from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Mime from "effect/http/Mime";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import { RPC_REQUIRED_SCOPES } from "#upstream/apps/server/src/auth/RpcAuthorization.ts";
import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import { SAFE_IMAGE_FILE_EXTENSIONS } from "#upstream/apps/server/src/imageMime.ts";
import * as Keybindings from "#upstream/apps/server/src/keybindings.ts";
import * as Settings from "#upstream/apps/server/src/serverSettings.ts";

const baseDir = process.argv[2];
if (!baseDir) throw new Error("pass a scratch base folder");
const out = NodePath.join(import.meta.dirname, "../../crates/server/src/own/baseline");
NodeFS.mkdirSync(out, { recursive: true });

const encode = <S extends Schema.Top>(schema: S, value: unknown) =>
  Schema.encodeUnknownSync(Schema.toCodecJson(schema))(value);
const write = (name: string, value: unknown) =>
  NodeFS.writeFileSync(NodePath.join(out, name), `${JSON.stringify(value, null, 2)}\n`);

const program = Effect.gen(function* () {
  const settingsService = yield* Settings.ServerSettingsService;
  const settings = yield* settingsService.getSettings;
  // A client that knows neither secret references nor HTTP usage sources, as tern.
  const shown = Settings.redactServerSettingsForClient(settings, { secretReferences: false });
  const stored = encode(ServerSettings, settings);
  if (JSON.stringify(encode(ServerSettings, shown)) !== JSON.stringify(stored)) {
    throw new Error("the defaults read differently once redacted; record both");
  }
  write("settings-defaults.json", stored);

  const keybindings = yield* Keybindings.Keybindings;
  const state = yield* keybindings.loadConfigState;
  write("keybindings-defaults.json", {
    keybindings: encode(ResolvedKeybindingsConfig, state.keybindings),
    issues: encode(Schema.Array(ServerConfigIssue), state.issues),
  });
});

// Every type Effect's table knows. The table is internal to the package, so it is read beside
// the module that indexes it.
const knownTypes = Object.keys(
  (await import(new URL("./internal/mimeTypes.js", import.meta.resolve("effect/http/Mime")).href))
    .default as Record<string, unknown>,
);
const imageExtensions: Record<string, string> = {};
for (const type of knownTypes.sort()) {
  const extension = Mime.getExtension(type);
  if (extension._tag === "Some" && SAFE_IMAGE_FILE_EXTENSIONS.has(`.${extension.value}`)) {
    imageExtensions[type] = `.${extension.value}`;
  }
}
const bin = Mime.getType("file.bin");
write("image-extensions.json", {
  extensionByType: imageExtensions,
  binType: bin._tag === "Some" ? bin.value : null,
});

const methods: Record<string, string> = {};
for (const method of Object.keys(RPC_REQUIRED_SCOPES).sort()) {
  methods[method] = RPC_REQUIRED_SCOPES[method as keyof typeof RPC_REQUIRED_SCOPES];
}
const refusals: Record<string, string> = {};
for (const scope of AuthEnvironmentScope.literals) {
  refusals[scope] = authScopeRequiredResponse(scope).requiredScope;
}
write("rpc-scopes.json", { methods, requiredScopeOf: refusals });

await Effect.runPromise(
  program.pipe(
    Effect.provide(
      Layer.mergeAll(Settings.layerTest(), Keybindings.layer).pipe(
        Layer.provideMerge(ServerConfig.layerTest(baseDir, baseDir)),
        Layer.provideMerge(NodeServices.layer),
      ),
    ),
    Effect.scoped,
  ),
);
process.stdout.write(`wrote ${out}\n`);
