// Runs upstream's legacy V1 shell import alone (`LegacyV1ThreadImporter.reconcileShells`) on the
// database of a stopped scratch server, which leaves every imported thread's transcript pending.
//
// A server that starts imports the pending transcripts in the background right away, so this is
// how `own_legacy_import.rs` gets a file in the state a user's database is in between the two:
// V1 threads with their shells and latest messages imported, and the rest of their messages
// waiting for the thread to be opened. Never point it at a live base folder. From an upstream
// checkout at `UPSTREAM_REF` with Node 26:
//
//   node <this file> <checkout> <scratch>/base/userdata/statev2.sqlite

import { realpathSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [checkout, database] = process.argv.slice(2);
if (!checkout || !database) {
  console.error("usage: reconcile-legacy-shells.ts <checkout> <statev2.sqlite>");
  process.exit(2);
}

const effect = realpathSync(join(checkout, "apps/server/node_modules/effect"));
const platformNode = realpathSync(join(checkout, "apps/server/node_modules/@effect/platform-node"));
const Effect = await import(pathToFileURL(join(effect, "dist/Effect.js")).href);
const Layer = await import(pathToFileURL(join(effect, "dist/Layer.js")).href);
const NodeCrypto = await import(pathToFileURL(join(platformNode, "dist/NodeCrypto.js")).href);
const source = (path: string) => import(pathToFileURL(join(checkout, path)).href);
const NodeSqliteClient = await source("packages/shared/src/nodeSqliteClient.ts");
const EventSink = await source("apps/server/src/orchestration-v2/EventSink.ts");
const EventStore = await source("apps/server/src/orchestration-v2/EventStore.ts");
const ProjectionStore = await source("apps/server/src/orchestration-v2/ProjectionStore.ts");
const LegacyV1ThreadImporter = await source(
  "apps/server/src/orchestration-v2/legacy/LegacyV1ThreadImporter.ts",
);

// The composition upstream's own importer test uses.
const layerDatabase = NodeSqliteClient.layer({ filename: database });
const layerStores = Layer.mergeAll(
  layerDatabase,
  EventStore.layer.pipe(Layer.provideMerge(layerDatabase)),
  ProjectionStore.layer.pipe(
    Layer.provide(NodeCrypto.layerDigest),
    Layer.provideMerge(layerDatabase),
  ),
);
const layerImporter = LegacyV1ThreadImporter.layer.pipe(
  Layer.provide(Layer.mergeAll(layerStores, EventSink.layer.pipe(Layer.provide(layerStores)))),
);

const summary = await Effect.runPromise(
  Effect.gen(function* () {
    const importer = yield* LegacyV1ThreadImporter.LegacyV1ThreadImporter;
    return yield* importer.reconcileShells;
  }).pipe(Effect.provide(layerImporter)),
);
console.log(JSON.stringify(summary));
