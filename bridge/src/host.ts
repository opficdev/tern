// The services upstream's provider drivers run on, built from what Rust sends
// in `initialize` instead of from upstream's settings file, secrets and
// database. The layer graph follows `provider/ProviderInstanceRegistryHydration.ts`
// and `server.ts` in upstream's server.

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import { type ServerSettings as ServerSettingsType, ServerSettings } from "@t3tools/contracts";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as ProviderEventLoggers from "@t3tools/provider-core/server/ProviderEventLoggers";
import * as ProviderHost from "@t3tools/provider-core/server/ProviderHost";
import * as ProviderLatestVersions from "@t3tools/provider-core/server/ProviderLatestVersions";
import { ProviderCredentialError } from "@t3tools/provider-core/server/errors";
import * as AcpRegistrySupport from "@t3tools/provider-acp-registry/server/AcpRegistrySupport";
import * as CursorAgentSdkProcessRunner from "@t3tools/provider-cursor/server/CursorAgentSdkProcessRunner";
import * as CursorSdk from "@t3tools/provider-cursor/server/CursorSdk";
import * as OpenCodeRuntime from "@t3tools/provider-opencode/server/OpenCodeRuntime";
import * as OpenCodeServerLedger from "@t3tools/provider-opencode/server/OpenCodeServerLedger";
import * as SecretResolverCore from "@t3tools/secret-provider-core/server/SecretResolver";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as PubSub from "effect/PubSub";
import * as Ref from "effect/Ref";
import * as Schema from "effect/Schema";
import * as Stream from "effect/Stream";
import { FetchHttpClient } from "effect/http";

import * as ClaudeAdapterV2 from "#upstream/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts";
import * as CodexAdapterV2 from "#upstream/apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts";
import { resolveAttachmentPath } from "#upstream/apps/server/src/attachmentStore.ts";
import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as PortScanner from "#upstream/apps/server/src/preview/PortScanner.ts";
import * as AgentScope from "#upstream/apps/server/src/process/agentScope.ts";
import * as DocumentText from "#upstream/apps/server/src/provider/DocumentText.ts";
import * as ProviderInstallationGate from "#upstream/apps/server/src/provider/ProviderInstallationGate.ts";
import * as ModelManifest from "#upstream/apps/server/src/provider/ModelManifest.ts";
import { BUILT_IN_DRIVERS } from "#upstream/apps/server/src/provider/builtInDrivers.ts";
import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import * as ProviderInstanceRegistryMutator from "#upstream/apps/server/src/provider/ProviderInstanceRegistryMutator.ts";
import { deriveProviderInstanceConfigMap } from "#upstream/apps/server/src/provider/ProviderInstanceRegistryHydration.ts";
import * as ResetCreditCoordinator from "#upstream/apps/server/src/provider/resetCreditCoordinator.ts";

/** What `initialize` carries besides the protocol version and baseline. */
export interface HostInput {
  readonly paths: {
    readonly cwd: string;
    readonly baseDir: string;
  };
  /** The effective settings, encoded as `server.getSettings` answers them. */
  readonly settings: unknown;
  /**
   * Subagent threads made before short ids, which keep their stored id when
   * resumed (`layerIdAllocator` in upstream's
   * `provider/ProviderOrchestrationAdapterInfrastructure.ts`).
   */
  readonly legacySubagentThreadIds?: ReadonlyArray<string>;
  /** The environment providers start in; the bridge's own when absent. */
  readonly environment?: Record<string, string>;
}

/** Asks Rust; see `Bridge to server requests` in the protocol. */
export type AskServer = (method: string, params: unknown) => Promise<unknown>;

const decodeSettings = Schema.decodeUnknownEffect(Schema.toCodecJson(ServerSettings));

/** The settings Rust sent last, and their changes. */
export interface SettingsFeed {
  readonly set: (encoded: unknown) => Effect.Effect<void, Schema.SchemaError>;
  readonly current: Ref.Ref<ServerSettingsType>;
  readonly changes: PubSub.PubSub<ServerSettingsType>;
}

export const makeSettingsFeed = (encoded: unknown) =>
  Effect.gen(function* () {
    const current = yield* Ref.make(yield* decodeSettings(encoded));
    const changes = yield* PubSub.unbounded<ServerSettingsType>();
    const feed: SettingsFeed = {
      current,
      changes,
      set: (next) =>
        decodeSettings(next).pipe(
          Effect.tap((settings) => Ref.set(current, settings)),
          Effect.tap((settings) => PubSub.publish(changes, settings)),
          Effect.asVoid,
        ),
    };
    return feed;
  });

const base64 = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64");

/** `ProviderHost` from Rust's data. Credentials are kept by Rust. */
const providerHostLayer = (input: HostInput, feed: SettingsFeed, ask: AskServer) =>
  Layer.effect(
    ProviderHost.ProviderHost,
    Effect.gen(function* () {
      const config = yield* ServerConfig.ServerConfig;
      const credentialCall = (
        operation: "get" | "set" | "remove",
        params: Record<string, unknown>,
      ) =>
        Effect.tryPromise({
          try: () => ask(`credentials.${operation}`, params),
          catch: (cause) => new ProviderCredentialError({ operation, cause }),
        });
      return ProviderHost.ProviderHost.of({
        compatibility: Effect.fn("ProviderHost.compatibility")(function* (driver, version) {
          return ModelManifest.providerCompatibility(
            ModelManifest.BUNDLED_MODEL_MANIFEST,
            driver,
            version,
          );
        }),
        paths: {
          cwd: input.paths.cwd,
          baseDir: config.baseDir,
          stateDir: config.stateDir,
          providerStatusCacheDir: config.providerStatusCacheDir,
          attachmentsDir: config.attachmentsDir,
        },
        settings: {
          get: Ref.get(feed.current),
          withSnapshot: (use) => Ref.get(feed.current).pipe(Effect.flatMap(use)),
          changes: Stream.fromPubSub(feed.changes),
          subscribe: PubSub.subscribe(feed.changes).pipe(Effect.map(Stream.fromSubscription)),
        },
        // Client activity leases move with PR 15; until then background work runs.
        shouldRunBackgroundWork: () => Effect.succeed(true),
        resolveAttachmentPath: (attachment) =>
          resolveAttachmentPath({ attachmentsDir: config.attachmentsDir, attachment }),
        // The text Rust had extracted beside an attachment (`document.ensureText`).
        resolveExtractedTextPath: (path) =>
          DocumentText.resolveExtractedTextPath(path).pipe(Effect.provide(NodeServices.layer)),
        credentials: (namespace, bindingId) =>
          Effect.succeed({
            binding: { owner: "t3" as const, key: `${namespace}:${bindingId}` },
            get: credentialCall("get", { namespace, bindingId }).pipe(
              Effect.map((answer) => {
                const value = (answer as { readonly value?: string | null } | null)?.value;
                return typeof value === "string"
                  ? Option.some(new Uint8Array(Buffer.from(value, "base64")))
                  : Option.none();
              }),
            ),
            set: (credentials: Uint8Array) =>
              credentialCall("set", { namespace, bindingId, value: base64(credentials) }).pipe(
                Effect.asVoid,
              ),
            remove: credentialCall("remove", { namespace, bindingId }).pipe(Effect.asVoid),
          }),
      });
    }),
  );

/**
 * The drivers the bridge hosts: upstream's built-in ones except those that
 * need upstream's own secret store or settings service. Codex's managed
 * token broker reads the secret store, and Antigravity's installation writes
 * settings; both wait for the secret store and settings writes in Rust (PR
 * 15), and Codex moves to Rust on its own in step 7. Their instances show as
 * unavailable meanwhile.
 */
export const HOSTED_DRIVERS = BUILT_IN_DRIVERS.filter(
  (driver) => driver.driverKind !== "codex" && driver.driverKind !== "antigravity",
);

/** Cursor's SDK runs in a worker process started from upstream's server entry. */
const cursorWorkerLayer = (upstreamDir: string | undefined) =>
  CursorAgentSdkProcessRunner.layer(
    Effect.sync(() => ({
      command: process.execPath,
      args: [`${upstreamDir ?? "."}/apps/server/src/bin.ts`, "__cursor-sdk-worker"],
    })),
  );

/**
 * Everything the drivers need, with the instance registry on top. The
 * registry builds the instances settings name and rebuilds them as settings
 * change, as upstream's does.
 */
export const makeHostLayer = (input: HostInput, feed: SettingsFeed, ask: AskServer, initial: ServerSettingsType) => {
  const hostEnvironment = input.environment ?? process.env;
  const infrastructure = Layer.mergeAll(
    ClaudeAdapterV2.layerQueryRunner,
    CodexAdapterV2.layerAppServerClientFactory,
    cursorWorkerLayer(process.env.TERN_UPSTREAM_DIR),
    CursorSdk.layer,
    IdAllocator.layerWithLegacySubagentThreads(new Set(input.legacySubagentThreadIds ?? [])),
  );
  const registry = ProviderInstanceRegistry.layer({
    drivers: HOSTED_DRIVERS,
    configMap: deriveProviderInstanceConfigMap(initial),
  }).pipe(
    Layer.provide(infrastructure),
    Layer.provide(AcpRegistrySupport.layerFromHost),
    // Secret providers and secret references move with the secret store
    // (PR 15). Until then Rust sends settings without references.
    Layer.provide(
      SecretResolverCore.layer({ drivers: [], secretProviders: Effect.succeed({}) }),
    ),
  );
  const services = Layer.mergeAll(
    Layer.succeed(ProviderEventLoggers.ProviderEventLoggers, ProviderEventLoggers.NoOpProviderEventLoggers),
    // The bundled model manifest; refreshing it from the network moves with PR 15.
    ModelManifest.layerTest,
    ResetCreditCoordinator.layer,
    ProviderLatestVersions.layer,
    McpProviderSessions.layer,
    ProviderContinuationRequests.layer,
    Layer.succeed(HostProcess.Environment, hostEnvironment),
    // Port discovery for previews moves to Rust with the terminals (PR 11);
    // the bridge tracks no agents for it.
    PortScanner.layerTest,
    ProviderInstallationGate.layer,
    // Text extraction from office documents, which Rust asks for when one is uploaded or sent.
    DocumentText.layer,
  );
  const openCode = OpenCodeRuntime.layer.pipe(
    Layer.provide(
      Layer.unwrap(
        Effect.gen(function* () {
          const config = yield* ServerConfig.ServerConfig;
          return OpenCodeServerLedger.layer({ stateDir: config.stateDir });
        }),
      ),
    ),
  );
  return registry.pipe(
    Layer.provideMerge(providerHostLayer(input, feed, ask)),
    Layer.provideMerge(Layer.mergeAll(services, openCode, AgentScope.layer)),
    // Upstream's test layer derives every path from the base folder and makes
    // its folders, as the server does at startup, with logging off.
    Layer.provideMerge(ServerConfig.layerTest(input.paths.cwd, input.paths.baseDir)),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer, FetchHttpClient.layer)),
  );
};

/** Reconciles the registry with every settings change, as upstream's watcher does. */
export const watchSettings = (feed: SettingsFeed) =>
  Effect.scoped(Effect.gen(function* () {
    const mutator = yield* ProviderInstanceRegistryMutator.ProviderInstanceRegistryMutator;
    const changes = yield* PubSub.subscribe(feed.changes);
    yield* Stream.fromSubscription(changes).pipe(
      Stream.runForEach((settings) => mutator.reconcile(deriveProviderInstanceConfigMap(settings))),
    );
  }));

export { ProviderInstanceRegistry };
