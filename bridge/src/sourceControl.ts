// Upstream's source control providers (GitHub through `gh`, GitLab through
// `glab`, Forgejo through its signed-in login, and the rest), with the parts of
// upstream's server that read pull requests through them: `GitManager`'s
// status lookup and `resolvePullRequest`, `GitWorkflowService`, and
// `PullRequestService`'s checks. The layer graph follows `server.ts` in
// upstream's server. It runs in its own runtime, built on the first request,
// so a bridge that only runs turns never loads it.
//
// What it does not get from upstream's server: settings come from Rust (the
// feed), with secret references resolved by upstream's secret providers,
// project shells are asked of Rust, text generation runs on the main
// runtime's provider instances (`textGeneration.ts`), setup scripts run in the
// main runtime's terminals (`workspace.ts`), and the services `GitManager`
// holds for Git actions it is not asked to run here (the thread and project
// stores) are absent.

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  OrchestrationProjectShell,
  ProjectId,
  RepositoryIdentity,
  VcsStatusRemoteResult,
  WsRpcGroup,
} from "@t3tools/contracts";
import * as SecretResolverCore from "@t3tools/secret-provider-core/server/SecretResolver";
import * as FeatureFlags from "@t3tools/shared/FeatureFlags";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as SourceControlHost from "@t3tools/source-control-core/server/SourceControlHost";
import * as SourceControlRateLimit from "@t3tools/source-control-core/server/SourceControlRateLimit";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";
import { FetchHttpClient } from "effect/http";

import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as GitManager from "#upstream/apps/server/src/git/GitManager.ts";
import * as GitWorkflowService from "#upstream/apps/server/src/git/GitWorkflowService.ts";
import * as ProjectionStore from "#upstream/apps/server/src/orchestration-v2/ProjectionStore.ts";
import * as ProjectStore from "#upstream/apps/server/src/orchestration-v2/ProjectStore.ts";
import * as PullRequestFilesViewed from "#upstream/apps/server/src/persistence/PullRequestFilesViewed.ts";
import * as ProcessRunner from "#upstream/apps/server/src/processRunner.ts";
import * as ProjectService from "#upstream/apps/server/src/project/ProjectService.ts";
import * as ProjectSetupScriptRunner from "#upstream/apps/server/src/project/ProjectSetupScriptRunner.ts";
import * as RepositoryIdentityResolver from "#upstream/apps/server/src/project/RepositoryIdentityResolver.ts";
import * as ProviderInstallationGate from "#upstream/apps/server/src/provider/ProviderInstallationGate.ts";
import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as PullRequestProviderRegistry from "#upstream/apps/server/src/pullRequest/PullRequestProviderRegistry.ts";
import * as PullRequestReadCache from "#upstream/apps/server/src/pullRequest/PullRequestReadCache.ts";
import * as PullRequestService from "#upstream/apps/server/src/pullRequest/PullRequestService.ts";
import * as SecretResolver from "#upstream/apps/server/src/secrets/SecretResolver.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as BuiltInDrivers from "#upstream/apps/server/src/sourceControl/builtInDrivers.ts";
import { BUILT_IN_SOURCE_CONTROL_DRIVER_LIST } from "#upstream/apps/server/src/sourceControl/sourceControlDefinitions.ts";
import { resolveSourceControlHostSecrets } from "#upstream/apps/server/src/sourceControl/sourceControlHostSecrets.ts";
import * as TerminalManager from "#upstream/apps/server/src/terminal/Manager.ts";
import * as SourceControlProviderRegistry from "#upstream/apps/server/src/sourceControl/SourceControlProviderRegistry.ts";
import * as TextGeneration from "#upstream/apps/server/src/textGeneration/TextGeneration.ts";
import * as GitVcsDriver from "#upstream/apps/server/src/vcs/GitVcsDriver.ts";
import * as VcsDriverRegistry from "#upstream/apps/server/src/vcs/VcsDriverRegistry.ts";
import * as VcsProcess from "#upstream/apps/server/src/vcs/VcsProcess.ts";
import * as VcsProjectConfig from "#upstream/apps/server/src/vcs/VcsProjectConfig.ts";

import { checkpointsLayer } from "./checkpoints.ts";
import { type AskServer, type HostInput, type SettingsFeed, settingsLayer } from "./host.ts";
import { ErrorCode, RpcError } from "./protocol.ts";

/** `ServerSourceControlHost.layer`, with secret references resolved by upstream's secret providers. */
const sourceControlHostLayer = Layer.effect(
  SourceControlHost.SourceControlHost,
  Effect.gen(function* () {
    const serverSettings = yield* ServerSettings.ServerSettingsService;
    const process = yield* VcsProcess.VcsProcess;
    const git = yield* GitVcsDriver.GitVcsDriver;
    const vcsRegistry = yield* VcsDriverRegistry.VcsDriverRegistry;
    const secrets = yield* SecretResolverCore.SecretResolver;
    return SourceControlHost.SourceControlHost.of({
      settings: {
        get: serverSettings.getSettings,
        getWithSecrets: (kind) =>
          serverSettings.getSettings.pipe(
            Effect.flatMap((settings) =>
              resolveSourceControlHostSecrets(secrets, settings.sourceControlHosts, kind).pipe(
                Effect.map((sourceControlHosts) =>
                  sourceControlHosts === settings.sourceControlHosts
                    ? settings
                    : { ...settings, sourceControlHosts },
                ),
              ),
            ),
          ),
        update: serverSettings.updateSettings,
      },
      process: { run: process.run },
      git: {
        execute: git.execute,
        resolveCommit: git.resolveCommit,
        remotes: (cwd) =>
          vcsRegistry.resolve({ cwd }).pipe(Effect.map((handle) => handle.driver.listRemotes(cwd))),
        readConfigValue: git.readConfigValue,
        resolvePrimaryRemoteName: git.resolvePrimaryRemoteName,
        ensureRemote: git.ensureRemote,
        listLocalBranchNames: git.listLocalBranchNames,
        fetchRemoteBranch: git.fetchRemoteBranch,
        fetchRemoteTrackingBranch: git.fetchRemoteTrackingBranch,
        setBranchUpstream: git.setBranchUpstream,
        createBranch: git.createBranch,
        writeConfigValue: git.writeConfigValue,
        switchRef: git.switchRef,
      },
    });
  }),
).pipe(
  Layer.provide(SecretResolver.layer),
);

/** `builtInDrivers.ts`'s `SourceControlDrivers`, on the host above. */
const driversLayer = Layer.effect(
  BuiltInDrivers.SourceControlDrivers,
  Effect.gen(function* () {
    const flags = yield* FeatureFlags.FeatureFlags;
    const drivers = BUILT_IN_SOURCE_CONTROL_DRIVER_LIST.filter(
      (driver) => driver.kind !== "tanstack-source" || flags.tanstackSource,
    );
    return yield* Effect.forEach(drivers, (driver) =>
      driver.make.pipe(Effect.map((instance) => ({ driver, instance }))),
    );
  }),
).pipe(
  Layer.provideMerge(sourceControlHostLayer),
  Layer.provideMerge(SourceControlRateLimit.layer),
);

/** `layerRepositoryIdentityResolver` in upstream's `server.ts`. */
const refineIdentity = Effect.fn("tern.refineRepositoryIdentity")(function* (
  identity: RepositoryIdentity,
) {
  const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
  for (const { kind } of BUILT_IN_SOURCE_CONTROL_DRIVER_LIST) {
    const provider = yield* registry.get(kind);
    if (provider.refineRepositoryIdentity === undefined) continue;
    const refined = yield* provider.refineRepositoryIdentity({
      identity,
      resolveContext: (input) =>
        registry.resolveHandle(input).pipe(Effect.map((handle) => handle.context)),
    });
    if (refined !== identity) return refined;
  }
  return identity;
});

const identityResolverLayer = Layer.effect(
  RepositoryIdentityResolver.RepositoryIdentityResolver,
  Effect.gen(function* () {
    const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
    return yield* RepositoryIdentityResolver.make({
      refine: (identity: RepositoryIdentity) =>
        refineIdentity(identity).pipe(
          Effect.provideService(SourceControlProviderRegistry.SourceControlProviderRegistry, registry),
        ),
    });
  }),
).pipe(Layer.provide(ProcessRunner.layer));

const decodeShells = Schema.decodeUnknownEffect(
  Schema.toCodecJson(Schema.Array(OrchestrationProjectShell)),
);

/** `ProjectService`'s shell reads, asked of Rust, which keeps the projects. */
const projectsLayer = (ask: AskServer) => {
  const shells = (projectIds: ReadonlyArray<ProjectId> | undefined) =>
    Effect.tryPromise({
      try: () => ask("projects.shells", projectIds === undefined ? {} : { projectIds }),
      catch: (cause) => cause,
    }).pipe(
      Effect.flatMap(decodeShells),
      Effect.mapError(
        (cause) => new ProjectService.ProjectOperationError({ operation: "list-projects", cause }),
      ),
    );
  return Layer.succeed(ProjectService.ProjectService, {
    getShell: (projectId: ProjectId) =>
      shells([projectId]).pipe(Effect.map((found) => Option.fromNullishOr(found[0]))),
    listShells: (options?: { readonly projectIds?: ReadonlyArray<ProjectId> }) =>
      shells(options?.projectIds),
  } as unknown as ProjectService.ProjectService["Service"]);
};

/** A read cache that keeps nothing, as upstream's does with its cache turned off. */
const readCacheLayer = Layer.succeed(PullRequestReadCache.PullRequestReadCache, {
  get: (_key, lookup) => lookup,
  invalidate: () => Effect.void,
});

/** A service `GitManager` or `PullRequestService` holds but never uses for these reads. */
const absent = (tag: any): Layer.Layer<any> =>
  Layer.succeed(
    tag,
    new Proxy({}, {
      get: (_target, property) => {
        if (property === "then") return undefined;
        throw new Error(`tern's bridge has no ${tag.key}.${String(property)}`);
      },
    }),
  );

/** Reads a service from the bridge's main runtime, where the provider instances live. */
export type HostService = <S>(tag: any) => Promise<S>;

/** A service of the main runtime, shared rather than built again. */
const fromHost = (host: HostService, tag: any): Layer.Layer<any> =>
  Layer.effect(tag, Effect.promise(() => host(tag)));

export const makeSourceControlLayer = (
  input: HostInput,
  feed: SettingsFeed,
  ask: AskServer,
  host: HostService,
) => {
  const hostEnvironment = input.environment ?? process.env;
  const vcs = Layer.mergeAll(GitVcsDriver.layer, VcsDriverRegistry.layer).pipe(
    Layer.provideMerge(VcsProjectConfig.layer),
    Layer.provideMerge(VcsProcess.layer),
  );
  const registry = SourceControlProviderRegistry.layer.pipe(
    Layer.provideMerge(driversLayer),
    Layer.provideMerge(vcs),
  );
  const pullRequestProviders = Layer.effect(
    PullRequestProviderRegistry.PullRequestProviderRegistry,
    PullRequestProviderRegistry.make,
  );
  const pullRequests = PullRequestService.layer.pipe(
    Layer.provideMerge(pullRequestProviders),
    Layer.provideMerge(identityResolverLayer),
    Layer.provideMerge(
      Layer.mergeAll(
        projectsLayer(ask),
        readCacheLayer,
        absent(PullRequestFilesViewed.PullRequestFilesViewedRepository),
      ),
    ),
  );
  // Setup scripts run in the main runtime's terminals. A thread's origin, which skips them for
  // a fenced link, is read as none: own mode has no linked environments.
  const setupScripts = ProjectSetupScriptRunner.layer.pipe(
    Layer.provide(
      Layer.mergeAll(
        projectsLayer(ask),
        fromHost(host, TerminalManager.TerminalManager),
        Layer.succeed(ProjectionStore.ProjectionStoreV2, {
          getThreadShell: () => Effect.succeed(null),
        } as unknown as ProjectionStore.ProjectionStoreV2["Service"]),
      ),
    ),
  );
  const gitManager = GitManager.layer.pipe(
    Layer.provideMerge(pullRequests),
    Layer.provideMerge(
      Layer.mergeAll(
        fromHost(host, ProviderRegistry.ProviderRegistry),
        setupScripts,
        absent(ProjectionStore.ProjectionStoreV2),
        absent(ProjectStore.ProjectStoreV2),
      ),
    ),
  );
  // `TextGeneration` runs on the main runtime's provider instances and installation gate.
  const textGeneration = TextGeneration.layer.pipe(
    Layer.provide(
      Layer.mergeAll(
        fromHost(host, ProviderInstanceRegistry.ProviderInstanceRegistry),
        fromHost(host, ProviderInstallationGate.ProviderInstallationGate),
        SecretResolver.layer,
      ),
    ),
  );
  return GitWorkflowService.layer.pipe(
    Layer.provideMerge(checkpointsLayer),
    Layer.provideMerge(gitManager),
    Layer.provideMerge(textGeneration),
    Layer.provideMerge(registry),
    Layer.provideMerge(settingsLayer(feed)),
    Layer.provideMerge(
      Layer.mergeAll(
        FeatureFlags.layer,
        Layer.succeed(HostProcess.Environment, hostEnvironment),
      ),
    ),
    Layer.provideMerge(Layer.succeed(HostProcess.Environment, hostEnvironment)),
    Layer.provideMerge(ServerConfig.layerTest(input.paths.cwd, input.paths.baseDir)),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer, FetchHttpClient.layer)),
  );
};

const rpc = (tag: string) => {
  const found = WsRpcGroup.requests.get(tag);
  if (found === undefined) throw new Error(`no RPC ${tag}`);
  return found as unknown as {
    readonly payloadSchema: Schema.Top;
    readonly successSchema: Schema.Top;
    readonly errorSchema: Schema.Top;
  };
};

/** An RPC answered as upstream's handler answers it: its exit, encoded with the RPC's schemas. */
export const answerRpc = <A, E, R>(
  tag: string,
  payload: unknown,
  handle: (input: any) => Effect.Effect<A, E, R>,
) => {
  const { payloadSchema, successSchema, errorSchema } = rpc(tag);
  return Schema.decodeUnknownEffect(Schema.toCodecJson(payloadSchema))(payload).pipe(
    Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `${tag}: ${String(error)}`)),
    Effect.flatMap((input) => Effect.exit(handle(input))),
    Effect.flatMap((exit) =>
      Exit.isSuccess(exit)
        ? Schema.encodeUnknownEffect(Schema.toCodecJson(successSchema))(exit.value).pipe(
            Effect.map((value) => ({ exit: "success", value })),
          )
        : Exit.findErrorOption(exit).pipe(
            Option.match({
              onNone: () => Effect.failCause(exit.cause),
              onSome: (error) =>
                Schema.encodeUnknownEffect(Schema.toCodecJson(errorSchema))(error).pipe(
                  Effect.map((encoded) => ({ exit: "failure", error: encoded })),
                ),
            }),
          ),
    ),
  );
};

const decodeIdentity = Schema.decodeUnknownEffect(Schema.toCodecJson(RepositoryIdentity));
const encodeIdentity = Schema.encodeUnknownEffect(Schema.toCodecJson(RepositoryIdentity));
const encodeRemote = Schema.encodeUnknownEffect(
  Schema.toCodecJson(Schema.NullOr(VcsStatusRemoteResult)),
);

const invalid = (method: string) => (error: unknown) =>
  new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`);

/** The source control requests Rust sends, by method. */
export const sourceControlMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  // `vcs.refreshStatus`'s remote part, from the details Rust read without fetching again.
  "sourceControl.remoteStatus": (fields) =>
    Effect.gen(function* () {
      const workflow = yield* GitWorkflowService.GitWorkflowService;
      const remote = yield* Effect.exit(
        workflow.remoteStatus(
          { cwd: String(fields.cwd) },
          {
            refreshUpstream: false,
            statusDetails: fields.details as GitVcsDriver.GitRemoteStatusDetails,
          },
        ),
      );
      if (Exit.isSuccess(remote)) return { exit: "success", value: yield* encodeRemote(remote.value) };
      const error = Exit.findErrorOption(remote);
      if (Option.isNone(error)) return yield* Effect.failCause(remote.cause);
      const { errorSchema } = rpc("vcs.refreshStatus");
      return {
        exit: "failure",
        error: yield* Schema.encodeUnknownEffect(Schema.toCodecJson(errorSchema))(error.value),
      };
    }),
  // The provider of a remote no definition claims, as `GitManager.resolveHostingProvider` reads it.
  "sourceControl.resolveContext": (fields) =>
    Effect.gen(function* () {
      const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
      const handle = yield* registry
        .resolveHandle({ cwd: String(fields.cwd), context: fields.context as never })
        .pipe(Effect.orElseSucceed(() => null));
      return handle?.context ?? null;
    }),
  "repositoryIdentity.refine": (fields) =>
    decodeIdentity(fields.identity).pipe(
      Effect.mapError(invalid("repositoryIdentity.refine")),
      Effect.flatMap((identity) =>
        refineIdentity(identity).pipe(Effect.orElseSucceed(() => identity)),
      ),
      Effect.flatMap(encodeIdentity),
    ),
  "pullRequests.checks": (fields) =>
    Effect.gen(function* () {
      const pullRequests = yield* PullRequestService.PullRequestService;
      return yield* answerRpc("pullRequests.checks", fields.payload, (input) =>
        pullRequests.withRoutingCredential(input, pullRequests.checks(input)),
      );
    }),
  "git.resolvePullRequest": (fields) =>
    Effect.gen(function* () {
      const workflow = yield* GitWorkflowService.GitWorkflowService;
      return yield* answerRpc("git.resolvePullRequest", fields.payload, (input) =>
        workflow.resolvePullRequest(input),
      );
    }),
};

/** The runtime for source control requests, built on the first one. */
export const makeSourceControlRuntime = (
  input: HostInput,
  feed: SettingsFeed,
  ask: AskServer,
  host: HostService,
) => {
  let runtime: ManagedRuntime.ManagedRuntime<any, any> | undefined;
  return {
    get: () => {
      runtime ??= ManagedRuntime.make(
        makeSourceControlLayer(input, feed, ask, host) as Layer.Layer<any, any, never>,
      );
      return runtime;
    },
    dispose: () => runtime?.dispose() ?? Promise.resolve(),
  };
};
