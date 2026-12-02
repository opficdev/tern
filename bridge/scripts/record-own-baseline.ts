// Records what own mode serves before a user changes anything, from upstream's
// own code at the checkout in TERN_UPSTREAM_DIR:
//
// - settings-defaults.json: the settings `server.getSettings` answers for an
//   empty settings.json, encoded as on the wire. Own mode lays settings.json
//   over them and strips them before it writes the file.
// - keybindings-defaults.json: the keybindings and issues upstream serves
//   when keybindings.json is missing.
//
//   TERN_UPSTREAM_DIR=<installed checkout> HOME=<scratch> node \
//     --import ./src/dev.mjs scripts/record-own-baseline.ts <scratch base dir>
//
// Run it again when the baseline moves, in the bump PR.

import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import * as NodeServices from "@effect/platform-node/NodeServices";
import { ServerConfigIssue, ResolvedKeybindingsConfig, ServerSettings } from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import * as ServerConfig from "#upstream/apps/server/src/config.ts";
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
