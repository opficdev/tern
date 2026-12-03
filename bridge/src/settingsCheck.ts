// `bin.mjs __check-settings <file>`: whether upstream's server would read a
// settings file as it is, or reject it and read the defaults. tern-server asks
// before it copies a T3 Code settings file into own mode's folder, which reads
// what parses and lays it over the defaults. Exit 0: upstream reads the file;
// exit 2: upstream reads the defaults, with the reason on stderr.
import * as NodeFs from "node:fs";

import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";

import * as ManagedPolicy from "#upstream/apps/server/src/policy/ManagedPolicy.ts";
// @ts-expect-error -- appended to upstream's module by dev.mjs and pack.config.ts.
import { ternDecodeSettingsFile } from "#upstream/apps/server/src/serverSettings.ts";

export const checkSettings = async (path: string) => {
  const raw = NodeFs.readFileSync(path, "utf8");
  // Own mode applies no managed policy, so the check reads the file unmanaged.
  const managed = await Effect.runPromise(
    Effect.gen(function* () {
      return (yield* ManagedPolicy.ManagedPolicy).settings;
    }).pipe(Effect.provide(ManagedPolicy.layerTest())),
  );
  const { failure } = ternDecodeSettingsFile(raw, managed);
  if (failure !== undefined) {
    process.stderr.write(`${Cause.pretty(failure)}\n`);
    process.exitCode = 2;
  }
};
