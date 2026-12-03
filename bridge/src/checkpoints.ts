// Upstream's Git checkpoints: `CheckpointServiceV2` (baselines before a turn, the capture after
// it, restores and stale refs) and `CheckpointDiffQuery` (`orchestration.getTurnDiff` and
// `getFullThreadDiff`), over
// `CheckpointStore` and the Git driver the source control layer already has. They keep no
// database: Rust reads the records they need, sends them, and writes what they return.
//
// Own mode runs turns only in a thread folder that tracks no other folders, so the thread's
// workspace folders and submodules are empty here and every checkpoint is the root scope's.

import {
  OrchestrationGetFullThreadDiffError,
  OrchestrationGetTurnDiffError,
  OrchestrationV2Checkpoint,
  OrchestrationV2CheckpointScope,
  WsRpcGroup,
} from "@t3tools/contracts";
import * as Cause from "effect/Cause";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import * as CheckpointDiffQuery from "#upstream/apps/server/src/checkpointing/CheckpointDiffQuery.ts";
import * as CheckpointStore from "#upstream/apps/server/src/checkpointing/CheckpointStore.ts";
import * as CheckpointService from "#upstream/apps/server/src/orchestration-v2/CheckpointService.ts";
import * as ThreadManagement from "#upstream/apps/server/src/orchestration-v2/ThreadManagementService.ts";
import * as WorkspaceFolders from "#upstream/apps/server/src/workspace/WorkspaceFolders.ts";
import { GIT_INDEX_LOCKED_DETAIL } from "#upstream/apps/server/src/vcs/VcsProcess.ts";

import { ErrorCode, RpcError } from "./protocol.ts";
import { answerRpc } from "./sourceControl.ts";

/** No tracked folders and no submodules: own mode refuses turns in a folder with either. */
const workspaceFoldersLayer = Layer.succeed(WorkspaceFolders.WorkspaceFolders, {
  forThread: () => Effect.succeed({ folders: [], extraRoots: [] }),
  submodules: () => Effect.succeed([]),
  list: () => Effect.succeed({ folders: [] }),
  scan: () => Effect.succeed([]),
} as unknown as WorkspaceFolders.WorkspaceFolders["Service"]);

/** The checkpoint services, on the layer that provides the Git driver. */
export const checkpointsLayer = CheckpointService.layer.pipe(
  Layer.provideMerge(CheckpointStore.layer),
  Layer.provideMerge(Layer.mergeAll(IdAllocator.layer, workspaceFoldersLayer)),
);

const json = <S extends Schema.Top>(schema: S) => Schema.toCodecJson(schema);

const CaptureInput = Schema.Struct({
  scope: OrchestrationV2CheckpointScope,
  runId: Schema.String,
  nodeId: Schema.String,
  ordinal: Schema.Number,
  requestedAt: Schema.DateTimeUtc,
  capturedAt: Schema.DateTimeUtc,
  /** Ordinals a runless baseline must not overwrite. */
  preserved: Schema.Array(Schema.Number),
});

const BaselineInput = Schema.Struct({
  scope: OrchestrationV2CheckpointScope,
  ordinalWithinScope: Schema.Number,
  sourceOrdinalWithinScope: Schema.optionalKey(Schema.Number),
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
      yield* checkpoints.captureBaseline({
        scope: input.scope,
        ordinalWithinScope: input.ordinalWithinScope,
        sourceOrdinalWithinScope: input.sourceOrdinalWithinScope,
      });
      return null;
    }),
  // The root scope's part of `CheckpointCaptureService.execute`: the thread's start and the
  // baseline unless kept ones are there, then the run's own checkpoint.
  "checkpoints.capture": (fields) =>
    Effect.gen(function* () {
      const input = yield* decode("checkpoints.capture", CaptureInput, fields);
      const checkpoints = yield* CheckpointService.CheckpointServiceV2;
      const baselineOrdinal = Math.max(0, input.ordinal - 1);
      const preserved = (ordinal: number) => input.preserved.includes(ordinal);
      const materialize = (ordinalWithinScope: number) =>
        checkpoints.materializeBaselineCheckpoint({
          scope: input.scope,
          ordinalWithinScope,
          nodeId: input.nodeId as never,
          capturedAt: input.requestedAt,
        });
      const capturesBeforeLock = yield* checkpoints.capturesSoFar(input.scope.cwd);
      const threadStart =
        baselineOrdinal === 0 || preserved(0) ? null : yield* materialize(0);
      const baseline = preserved(baselineOrdinal) ? null : yield* materialize(baselineOrdinal);
      const checkpoint = yield* checkpoints.capture({
        scope: input.scope,
        runId: input.runId as never,
        nodeId: input.nodeId as never,
        ordinalWithinScope: input.ordinal,
        appRunOrdinal: input.ordinal,
        capturedAt: input.capturedAt,
        capturesBeforeLock,
      });
      return {
        threadStart: yield* encodeCheckpoint(threadStart),
        baseline: yield* encodeCheckpoint(baseline),
        checkpoint: yield* encodeCheckpoint(checkpoint),
      };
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
