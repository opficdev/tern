// Upstream's Git checkpoints: `CheckpointServiceV2` (baselines before a turn, the capture after
// it, restores and stale refs) and `CheckpointDiffQuery` (`orchestration.getTurnDiff` and
// `getFullThreadDiff`), over
// `CheckpointStore` and the Git driver the source control layer already has. They keep no
// database: Rust reads the records they need, sends them, and writes what they return.
//
// A thread's tracked folders and submodules come from upstream's `WorkspaceFolders`, which reads
// the disk itself. The two stores it reads, the project and the task folder the thread works in,
// are the records Rust sends with each request (`workspace`).

import {
  OrchestrationGetFullThreadDiffError,
  OrchestrationGetTurnDiffError,
  OrchestrationV2Checkpoint,
  OrchestrationV2CheckpointScope,
  ProjectTrackedFolder,
  TaskFolder,
  WsRpcGroup,
} from "@t3tools/contracts";
import { ProviderAdapterV2RuntimeWorkspace } from "@t3tools/provider-core/server/ProviderAdapter";
import * as Cause from "effect/Cause";
import * as Context from "effect/Context";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";

import * as CheckpointDiffQuery from "#upstream/apps/server/src/checkpointing/CheckpointDiffQuery.ts";
import * as CheckpointStore from "#upstream/apps/server/src/checkpointing/CheckpointStore.ts";
import * as CheckpointService from "#upstream/apps/server/src/orchestration-v2/CheckpointService.ts";
import * as ProjectStore from "#upstream/apps/server/src/orchestration-v2/ProjectStore.ts";
import * as ThreadManagement from "#upstream/apps/server/src/orchestration-v2/ThreadManagementService.ts";
import * as TaskFolderStore from "#upstream/apps/server/src/workspace/TaskFolderStore.ts";
import * as WorkspaceFolders from "#upstream/apps/server/src/workspace/WorkspaceFolders.ts";
import { GIT_INDEX_LOCKED_DETAIL } from "#upstream/apps/server/src/vcs/VcsProcess.ts";

import { ErrorCode, RpcError } from "./protocol.ts";
import { answerRpc } from "./sourceControl.ts";

/** What Rust read for a request's thread: its project and the task folder it works in. */
const ThreadStores = Schema.Struct({
  project: Schema.NullOr(
    Schema.Struct({
      id: Schema.String,
      workspaceRoot: Schema.String,
      trackedFolders: Schema.Array(ProjectTrackedFolder),
    }),
  ),
  taskFolder: Schema.NullOr(TaskFolder),
});
type ThreadStores = typeof ThreadStores.Type;

/** The stores of the request in progress; inherited by the fibers it forks. */
const currentStores = Context.Reference<ThreadStores>("tern/bridge/checkpoints/currentStores", {
  defaultValue: () => ({ project: null, taskFolder: null }),
});

/** `ProjectStoreV2` answering with the request's project; `WorkspaceFolders` reads only `get`. */
const projectStoreLayer = Layer.succeed(ProjectStore.ProjectStoreV2, {
  get: (projectId: string) =>
    Effect.map(currentStores, ({ project }) =>
      project !== null && project.id === projectId ? Option.some(project) : Option.none(),
    ),
} as unknown as ProjectStore.ProjectStoreV2["Service"]);

/**
 * `TaskFolderStore` answering with the request's task folder; `WorkspaceFolders` asks only for
 * the one containing the thread's worktree, which Rust found the way `findContaining` does.
 */
const taskFolderStoreLayer = Layer.succeed(TaskFolderStore.TaskFolderStore, {
  findContaining: () => Effect.map(currentStores, ({ taskFolder }) => taskFolder),
} as unknown as TaskFolderStore.TaskFolderStore["Service"]);

/** The checkpoint services, on the layer that provides the Git driver. */
export const checkpointsLayer = CheckpointService.layer.pipe(
  Layer.provideMerge(CheckpointStore.layer),
  Layer.provideMerge(
    Layer.mergeAll(
      IdAllocator.layer,
      WorkspaceFolders.layer.pipe(Layer.provide(Layer.mergeAll(projectStoreLayer, taskFolderStoreLayer))),
    ),
  ),
);

const json = <S extends Schema.Top>(schema: S) => Schema.toCodecJson(schema);

/** The thread a request's tracked folders are read for, with the stores they are read from. */
const ThreadInput = Schema.Struct({ projectId: Schema.String, worktreePath: Schema.NullOr(Schema.String) });
const threadFields = {
  thread: Schema.NullOr(ThreadInput),
  stores: ThreadStores,
};

const CaptureInput = Schema.Struct({
  scope: OrchestrationV2CheckpointScope,
  runId: Schema.String,
  nodeId: Schema.String,
  ordinal: Schema.Number,
  requestedAt: Schema.DateTimeUtc,
  capturedAt: Schema.DateTimeUtc,
  /** Ordinals a runless baseline must not overwrite. */
  preserved: Schema.Array(Schema.Number),
  /** The repository scopes the thread recorded, and those with the run's baseline recorded. */
  repositoryScopes: Schema.Array(OrchestrationV2CheckpointScope),
  repositoryScopesWithBaseline: Schema.Array(Schema.String),
  ...threadFields,
});

const BaselineInput = Schema.Struct({
  scope: OrchestrationV2CheckpointScope,
  ordinalWithinScope: Schema.Number,
  sourceOrdinalWithinScope: Schema.optionalKey(Schema.Number),
  ...threadFields,
});

const RepositoryScopesInput = Schema.Struct({
  rootScope: OrchestrationV2CheckpointScope,
  ...threadFields,
});

const DiscardInput = Schema.Struct({
  rootScope: OrchestrationV2CheckpointScope,
  ordinals: Schema.Array(Schema.Number),
  ...threadFields,
});

const RestoreInput = Schema.Struct({
  targets: Schema.Array(
    Schema.Struct({ scope: OrchestrationV2CheckpointScope, checkpoint: OrchestrationV2Checkpoint }),
  ),
  scopes: Schema.Array(OrchestrationV2CheckpointScope),
});

const StaleInput = Schema.Struct({
  scope: OrchestrationV2CheckpointScope,
  checkpoints: Schema.Array(OrchestrationV2Checkpoint),
});

const encodeCheckpoint = Schema.encodeUnknownEffect(json(Schema.NullOr(OrchestrationV2Checkpoint)));
const encodeScope = Schema.encodeUnknownEffect(json(Schema.NullOr(OrchestrationV2CheckpointScope)));
const encodeScopes = Schema.encodeUnknownEffect(
  json(Schema.NullOr(Schema.Array(OrchestrationV2CheckpointScope))),
);
const encodeWorkspace = Schema.encodeUnknownEffect(json(Schema.NullOr(ProviderAdapterV2RuntimeWorkspace)));

/** Runs `effect` with the request's stores, where `WorkspaceFolders` reads them. */
const withStores = <A, E, R>(stores: ThreadStores, effect: Effect.Effect<A, E, R>) =>
  Effect.provideService(effect, currentStores, stores);

/** The thread as `WorkspaceFolders` takes it. */
const threadOf = (thread: typeof ThreadInput.Type) => ({
  projectId: thread.projectId as never,
  worktreePath: thread.worktreePath,
});

const decode = <S extends Schema.Top>(method: string, schema: S, value: unknown) =>
  Schema.decodeUnknownEffect(json(schema))(value).pipe(
    Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`)),
  ) as Effect.Effect<S["Type"], RpcError>;

/** `ThreadManagementService` reading the checkpoint context Rust sent, and nothing else. */
const threadsLayer = (context: unknown) =>
  Layer.succeed(ThreadManagement.ThreadManagementService, {
    getCheckpointContext: () =>
      context === null || context === undefined
        ? Effect.fail(new Error("thread not found"))
        : Effect.succeed(context),
  } as unknown as ThreadManagement.ThreadManagementService["Service"]);

/** `CheckpointCaptureService.execute` up to its commit, inside the request's stores. */
const captureWithRepositories = Effect.fnUntraced(function* (input: typeof CaptureInput.Type) {
  const checkpoints = yield* CheckpointService.CheckpointServiceV2;
  const scope = input.scope;
  const baselineOrdinal = Math.max(0, input.ordinal - 1);
  const preserved = (ordinal: number) => input.preserved.includes(ordinal);
  const materialize = (ordinalWithinScope: number) =>
    checkpoints.materializeBaselineCheckpoint({
      scope,
      ordinalWithinScope,
      nodeId: input.nodeId as never,
      capturedAt: input.requestedAt,
    });
  // The tracked Git folders the thread reaches now. One added since the turn began has no
  // baseline, so its first checkpoint lists no files; one removed is simply not captured.
  const repositoryScopes =
    input.thread === null
      ? []
      : yield* checkpoints.repositoryScopes({ rootScope: scope, ...threadOf(input.thread) });
  const nested =
    repositoryScopes.length === 0
      ? undefined
      : yield* checkpoints.nestedScopePaths([scope, ...repositoryScopes]);
  const excluded = (target: OrchestrationV2CheckpointScope) => {
    const excludePaths = nested?.get(target.id);
    return excludePaths === undefined ? {} : { excludePaths };
  };
  // Each scope is checked on its own, so a retried capture fills only what is missing.
  const captureRoot = Effect.gen(function* () {
    // Materializing a baseline waits on the folder's lock before the capture does.
    const capturesBeforeLock = yield* checkpoints.capturesSoFar(scope.cwd);
    const threadStart =
      baselineOrdinal === 0 || preserved(0) ? null : yield* materialize(0);
    const baseline = preserved(baselineOrdinal) ? null : yield* materialize(baselineOrdinal);
    const checkpoint = yield* checkpoints.capture({
      scope,
      runId: input.runId as never,
      nodeId: input.nodeId as never,
      ordinalWithinScope: input.ordinal,
      appRunOrdinal: input.ordinal,
      capturedAt: input.capturedAt,
      capturesBeforeLock,
      ...excluded(scope),
    });
    return { threadStart, baseline, checkpoint };
  });
  const recordedScopes = new Map(input.repositoryScopes.map((recorded) => [recorded.id, recorded]));
  const captureRepository = Effect.fnUntraced(function* (prepared: OrchestrationV2CheckpointScope) {
    const recorded = recordedScopes.get(prepared.id);
    // A recorded scope keeps the run that first used it; only a renamed folder rewrites it.
    const changed =
      recorded === undefined || recorded.cwd !== prepared.cwd || recorded.label !== prepared.label;
    const target =
      recorded === undefined
        ? prepared
        : changed
          ? { ...prepared, runId: recorded.runId, nodeId: recorded.nodeId, createdAt: recorded.createdAt }
          : recorded;
    const captured = yield* checkpoints.captureRepository({
      scope: target,
      runId: input.runId as never,
      nodeId: input.nodeId as never,
      ordinalWithinScope: input.ordinal,
      capturedAt: input.capturedAt,
      baselineCapturedAt: input.requestedAt,
      baselineRecorded: input.repositoryScopesWithBaseline.includes(target.id),
      ...excluded(target),
    });
    // Only a repository with something to show is recorded.
    return Option.match(captured, {
      onNone: () => [],
      onSome: (capture) => [{ scope: changed ? target : null, ...capture }],
    });
  });
  const [root, repositories] = yield* Effect.all(
    [captureRoot, Effect.forEach(repositoryScopes, captureRepository, { concurrency: 6 })],
    { concurrency: 2 },
  );
  return {
    repositories: yield* Effect.forEach(repositories.flat(), (capture) =>
      Effect.gen(function* () {
        return {
          scope: yield* encodeScope(capture.scope),
          baseline: yield* encodeCheckpoint(capture.baseline),
          checkpoint: yield* encodeCheckpoint(capture.checkpoint),
        };
      }),
    ),
    threadStart: yield* encodeCheckpoint(root.threadStart),
    baseline: yield* encodeCheckpoint(root.baseline),
    checkpoint: yield* encodeCheckpoint(root.checkpoint),
  };
});

/** The checkpoint requests Rust sends, by method. */
export const checkpointMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  // `RunExecutionService.captureBaseline`, before the provider turn starts.
  "checkpoints.captureBaseline": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.captureBaseline", BaselineInput, fields);
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      yield* withStores(
        input.stores,
        checkpoints.captureBaseline({
          scope: input.scope,
          ordinalWithinScope: input.ordinalWithinScope,
          sourceOrdinalWithinScope: input.sourceOrdinalWithinScope,
          ...(input.thread === null ? {} : { thread: threadOf(input.thread) }),
        }),
      );
      return null;
    }),
  // `CheckpointCaptureService.execute` up to its commit: the thread's start and the baseline
  // unless kept ones are there, then the run's own checkpoint, and beside them each tracked Git
  // folder's capture that has something to show (`scope` when its record is new or renamed).
  "checkpoints.capture": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.capture", CaptureInput, fields);
      return yield* withStores(input.stores, captureWithRepositories(input));
    }),
  // `RuntimePolicyV2.resolve`'s workspace: the tracked folders the thread reaches, or null when
  // there are none or they cannot be read.
  "checkpoints.threadWorkspace": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode(
        "checkpoints.threadWorkspace",
        Schema.Struct({ thread: ThreadInput, stores: ThreadStores }),
        fields,
      );
      const folders = yield* WorkspaceFolders.WorkspaceFolders;
      const workspace = yield* withStores(
        input.stores,
        folders.forThread(threadOf(input.thread)).pipe(
          Effect.catch((cause) =>
            Effect.logWarning("Could not resolve the thread's tracked folders.", cause).pipe(
              Effect.as(undefined),
            ),
          ),
        ),
      );
      return yield* encodeWorkspace(
        workspace === undefined || workspace.folders.length === 0 ? null : workspace,
      );
    }),
  // `repositoryScopesIfReadable`, for a rewind that restores a task folder's repositories.
  "checkpoints.repositoryScopes": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.repositoryScopes", RepositoryScopesInput, fields);
      if (input.thread === null) return [];
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      const scopes = yield* withStores(
        input.stores,
        checkpoints.repositoryScopesIfReadable({
          rootScope: input.rootScope,
          ...threadOf(input.thread),
        }),
      );
      return yield* encodeScopes(scopes);
    }),
  "checkpoints.discardRepositorySnapshots": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.discardRepositorySnapshots", DiscardInput, fields);
      if (input.thread === null) return null;
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      yield* withStores(
        input.stores,
        checkpoints.discardRepositorySnapshots({
          rootScope: input.rootScope,
          thread: threadOf(input.thread),
          ordinals: input.ordinals,
        }),
      );
      return null;
    }),
  // A failed restore answers with the message `rollbackFailureClientMessage` would show: Git's
  // index lock explained, any other cause left to Rust's generic message.
  "checkpoints.restore": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.restore", RestoreInput, fields);
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      const exit = yield* Effect.exit(checkpoints.restore(input));
      if (exit._tag === "Success") return { restored: true, message: null };
      if (Cause.hasInterruptsOnly(exit.cause)) return yield* Effect.failCause(exit.cause);
      const error = Cause.squash(exit.cause) as { readonly cause?: { readonly detail?: unknown } };
      return {
        restored: false,
        message: error?.cause?.detail === GIT_INDEX_LOCKED_DETAIL ? GIT_INDEX_LOCKED_DETAIL : null,
        cause: Cause.pretty(exit.cause),
      };
    }),
  "checkpoints.deleteStaleRefs": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.deleteStaleRefs", StaleInput, fields);
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      yield* checkpoints.deleteStaleRefs(input);
      return null;
    }),
  // `orchestration.getTurnDiff` or `orchestration.getFullThreadDiff` (`method`), answered as
  // upstream's handler answers it, on the thread's checkpoint context (`getCheckpointContext`)
  // Rust read, or `null` for a missing thread.
  "checkpoints.turnDiff": (fields) =>
    Effect.gen(function* () {
      const context = fields.context;
      const full = fields.method === "orchestration.getFullThreadDiff";
      const method = full ? "orchestration.getFullThreadDiff" : "orchestration.getTurnDiff";
      // A payload the schema refuses ends with the defect upstream's RPC server sends for it.
      const { payloadSchema } = WsRpcGroup.requests.get(method) as unknown as {
        readonly payloadSchema: Schema.Top;
      };
      const decoded = yield* Effect.exit(
        Schema.decodeUnknownEffect(Schema.toCodecJson(payloadSchema))(fields.payload),
      );
      if (decoded._tag === "Failure") {
        const error = Cause.squash(decoded.cause) as { readonly message?: unknown };
        return { exit: "defect", defect: String(error?.message ?? error) };
      }
      return yield* answerRpc(method, fields.payload, (input) =>
        Effect.gen(function* () {
          const query = yield* CheckpointDiffQuery.CheckpointDiffQuery;
          return full
            ? yield* query.getFullThreadDiff(input)
            : yield* query.getTurnDiff(input);
        }).pipe(
          Effect.provide(
            CheckpointDiffQuery.layer.pipe(Layer.provide(threadsLayer(context))),
          ),
          Effect.mapError((cause) =>
            full
              ? new OrchestrationGetFullThreadDiffError({
                  message: "Failed to load full thread diff",
                  cause,
                })
              : new OrchestrationGetTurnDiffError({ message: "Failed to load turn diff", cause }),
          ),
        ),
      );
    }),
};
