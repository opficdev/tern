// What the thread tools (`bridge/src/mcp.ts`) read and write, asked of Rust: the parts of
// upstream's `ThreadManagementService`, `ThreadLaunchService` and the projection store they
// call, so upstream's handlers and `OrchestratorMcpService` run unchanged on what Rust answers.
//
// - Reads: a thread's shell (`threads.shell`), its records with upstream's filters
//   (`threads.records`), its run count and timeline pages, and the active listings
//   (`threads.listActive`, `threads.activeShellIndex`, `threads.activeShells`).
// - Writes: an agent's launch and its worktree check (`threads.launch`,
//   `threads.checkWorktreeBase`), sends, waits and settles (`threads.send`, `threads.wait`,
//   `threads.settle`), and the other commands (`threads.dispatch`).
//
// A write carries the modes the calling agent may act within (`DispatchModeLimit`, as `limit`);
// when Rust refuses a thread above them it says so, and the refusal is recorded where upstream's
// orchestrator records it, so the tool answers with upstream's escalation error.
// docs/server-orchestration.md ("Agent tools in own mode") says what is left out.

import {
  isDelegatedAppThread,
  isListedThreadLineage,
  OrchestrationV2AppThreadJson,
  OrchestrationV2CheckpointJson,
  OrchestrationV2CheckpointScopeJson,
  OrchestrationV2ContextHandoffJson,
  OrchestrationV2ContextTransferJson,
  OrchestrationV2ConversationMessageJson,
  OrchestrationV2ExecutionNodeJson,
  OrchestrationV2PlanArtifact,
  OrchestrationV2ProviderSessionJson,
  OrchestrationV2ProviderThreadJson,
  OrchestrationV2ProviderTurnJson,
  OrchestrationV2RunAttemptJson,
  OrchestrationV2RunJson,
  OrchestrationV2RuntimeRequestJson,
  OrchestrationV2SubagentJson,
  OrchestrationV2ThreadProjection,
  OrchestrationV2ThreadShell,
  OrchestrationV2TurnItemJson,
  type ThreadId,
} from "@t3tools/contracts";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as Ref from "effect/Ref";
import * as Schema from "effect/Schema";

import { DispatchModeLimit } from "#upstream/apps/server/src/orchestration-v2/DispatchModeLimit.ts";
import * as Orchestrator from "#upstream/apps/server/src/orchestration-v2/Orchestrator.ts";
import * as ThreadLaunch from "#upstream/apps/server/src/orchestration-v2/ThreadLaunchService.ts";
import * as ThreadManagementService from "#upstream/apps/server/src/orchestration-v2/ThreadManagementService.ts";

import type { AskServer } from "./host.ts";
import { RpcError } from "./protocol.ts";

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** The modules whose tagged errors Rust answers with, by tag. */
const ERROR_MODULES: ReadonlyArray<Record<string, unknown>> = [
  ThreadManagementService,
  Orchestrator,
  ThreadLaunch,
];

/** An error Rust sent as upstream's tagged error, as the class upstream fails with. */
const reviveTagged = (data: Record<string, unknown>): unknown => {
  const tag = data._tag;
  if (typeof tag !== "string") return undefined;
  for (const module of ERROR_MODULES) {
    const errorClass = module[tag] as (new (fields: unknown) => unknown) | undefined;
    if (typeof errorClass !== "function") continue;
    const { _tag, message: _message, ...fields } = data;
    try {
      return new errorClass(fields);
    } catch {
      try {
        return Schema.decodeUnknownSync(errorClass as never)(data);
      } catch {
        return undefined;
      }
    }
  }
  return undefined;
};

/**
 * What a write Rust refused failed with upstream: the tagged error itself, or, for a command
 * answered as the socket answers it (`OrchestrationV2DispatchCommandError`), the orchestrator's
 * error in its `cause`.
 */
export const revive = (cause: unknown): unknown => {
  const data = cause instanceof RpcError ? cause.data : undefined;
  if (!isRecord(data)) return cause;
  if (data._tag === "OrchestrationV2DispatchCommandError" && isRecord(data.cause)) {
    const inner = data.cause;
    const fields = {
      _tag: inner.name,
      commandId: data.commandId,
      commandType: data.commandType,
      ...(isRecord(inner.cause) ? inner.cause : { cause: inner.cause }),
    };
    return (
      reviveTagged(fields) ??
      new Orchestrator.OrchestratorDispatchError({
        commandId: data.commandId as never,
        commandType: String(data.commandType),
        cause: inner.cause ?? inner.message,
      })
    );
  }
  return reviveTagged(data) ?? cause;
};

const asked = (ask: AskServer, method: string, params: unknown) =>
  Effect.tryPromise({ try: () => ask(method, params), catch: (cause) => cause });

/**
 * The caller's modes for a write (`DispatchModeLimit`), as Rust takes them, and the refusal
 * upstream's orchestrator records when the thread is above them (`refuseAboveDispatchModeLimit`).
 */
const limited = (
  write: (limit: { runtimeMode: string; interactionMode: string } | undefined) => Effect.Effect<unknown, unknown>,
) =>
  Effect.gen(function* () {
    const limit = yield* DispatchModeLimit;
    const modes =
      limit === undefined
        ? undefined
        : { runtimeMode: limit.runtimeMode, interactionMode: limit.interactionMode };
    return yield* write(modes).pipe(
      Effect.mapError(revive),
      Effect.tapError((error) =>
        limit?.refused !== undefined &&
        isRecord(error) &&
        error._tag === "OrchestratorThreadAboveModeLimitError"
          ? Ref.set(limit.refused, {
              threadId: error.threadId as ThreadId,
              mode: error.mode as "runtime" | "interaction",
              runtimeMode: error.runtimeMode as never,
              interactionMode: error.interactionMode as never,
            })
          : Effect.void,
      ),
    );
  });

const recordSchemas: Record<string, Schema.Top> = {
  runs: OrchestrationV2RunJson,
  attempts: OrchestrationV2RunAttemptJson,
  nodes: OrchestrationV2ExecutionNodeJson,
  subagents: OrchestrationV2SubagentJson,
  providerSessions: OrchestrationV2ProviderSessionJson,
  providerThreads: OrchestrationV2ProviderThreadJson,
  providerTurns: OrchestrationV2ProviderTurnJson,
  runtimeRequests: OrchestrationV2RuntimeRequestJson,
  messages: OrchestrationV2ConversationMessageJson,
  plans: OrchestrationV2PlanArtifact,
  turnItems: OrchestrationV2TurnItemJson,
  checkpointScopes: OrchestrationV2CheckpointScopeJson,
  checkpoints: OrchestrationV2CheckpointJson,
  contextHandoffs: OrchestrationV2ContextHandoffJson,
  contextTransfers: OrchestrationV2ContextTransferJson,
};

const decodeThread = Schema.decodeUnknownEffect(OrchestrationV2AppThreadJson);
const decodeTurnItem = Schema.decodeUnknownEffect(OrchestrationV2TurnItemJson);
const decodeRun = Schema.decodeUnknownEffect(OrchestrationV2RunJson);
const decodeShells = Schema.decodeUnknownEffect(
  Schema.toCodecJson(Schema.Array(OrchestrationV2ThreadShell)),
);
const decodeWireProjection = Schema.decodeUnknownEffect(
  Schema.toCodecJson(OrchestrationV2ThreadProjection),
);

/** The records Rust read, decoded as upstream's store decodes the payloads it stored. */
const decodeRecords = (records: unknown, fields: ReadonlyArray<string>) =>
  Effect.gen(function* () {
    const read = records as Record<string, unknown>;
    const decoded: Record<string, unknown> = { thread: yield* decodeThread(read.thread) };
    for (const field of fields) {
      const schema = recordSchemas[field];
      if (schema === undefined) return yield* Effect.fail(`no record field ${field}`);
      decoded[field] = yield* Schema.decodeUnknownEffect(Schema.Array(schema))(read[field] ?? []);
    }
    return decoded;
  });

const dateOrNull = (value: unknown) =>
  typeof value === "string" ? DateTime.makeUnsafe(value) : null;

/** `Infinity`, which JSON cannot carry, as `null`. */
const encodePosition = (position: number | undefined) =>
  position === Number.POSITIVE_INFINITY ? null : position;

/** The run a send or a wait answers with, decoded as stored. */
const decodedRun = (run: unknown): Effect.Effect<unknown> =>
  run === null || run === undefined
    ? Effect.succeed(run ?? null)
    : decodeRun(run).pipe(Effect.orElseSucceed(() => run));

/**
 * The parts of `ThreadManagementService` the thread tools call, on Rust's answers, with
 * `getThreadShell` for the shell reads.
 */
export const threadManagement = (
  ask: AskServer,
  getThreadShell: (threadId: ThreadId) => Effect.Effect<unknown, unknown>,
) => {
  const getThreadRecords = (
    threadId: ThreadId,
    fields: ReadonlyArray<string>,
    filter?: Record<string, unknown>,
  ) =>
    asked(ask, "threads.records", { threadId, fields, filter: filter ?? {} }).pipe(
      Effect.flatMap((records) => decodeRecords(records, fields)),
      Effect.mapError(
        (cause) => new Orchestrator.OrchestratorProjectionError({ threadId, cause }),
      ),
    );

  // `getProjectThreadRecords`: the records of a thread of the project that is not deleted.
  const getProjectThreadRecords = (
    input: { readonly projectId: string; readonly threadId: ThreadId },
    fields: ReadonlyArray<string>,
    filter?: Record<string, unknown>,
  ) =>
    getThreadRecords(input.threadId, fields, filter).pipe(
      Effect.mapError(
        (cause) =>
          new ThreadManagementService.ThreadManagementProjectionLoadError({
            projectId: input.projectId as never,
            threadId: input.threadId,
            cause,
          }),
      ),
      Effect.filterOrFail(
        (projection: any) =>
          projection.thread.projectId === input.projectId && projection.thread.deletedAt === null,
        () =>
          new ThreadManagementService.ThreadManagementThreadNotFoundError({
            projectId: input.projectId as never,
            threadId: input.threadId,
          }),
      ),
    );

  const getRunCount = (threadId: ThreadId) =>
    asked(ask, "threads.runCount", { threadId }).pipe(
      Effect.map((count) => Number(count)),
      Effect.mapError((cause) => new Orchestrator.OrchestratorProjectionError({ threadId, cause })),
    );

  const getTimelinePage = (threadId: ThreadId, options: Record<string, unknown>) =>
    asked(ask, "threads.timelinePage", {
      threadId,
      options: {
        ...options,
        ...("beforePosition" in options
          ? { beforePosition: encodePosition(options.beforePosition as number | undefined) }
          : {}),
      },
    }).pipe(
      Effect.flatMap((page: any) =>
        Effect.forEach(page.items as ReadonlyArray<any>, (row) =>
          decodeTurnItem(row.item).pipe(Effect.map((item) => ({ ...row, item }))),
        ).pipe(Effect.map((items) => ({ ...page, items }))),
      ),
      Effect.mapError((cause) => new Orchestrator.OrchestratorProjectionError({ threadId, cause })),
    );

  // `listProjectThreads`: the active threads, of one project or every one, newest first. Side
  // chats are never listed; subagents and delegated threads only when asked.
  const listProjectThreads = (input: {
    readonly projectId?: string | undefined;
    readonly includeSubagents: boolean;
  }) =>
    asked(ask, "threads.listActive", input.projectId === undefined ? {} : { projectId: input.projectId }).pipe(
      Effect.map((entries) =>
        (entries as ReadonlyArray<any>)
          .map((entry) => ({
            ...entry,
            settledAt: dateOrNull(entry.settledAt),
            snoozedUntil: dateOrNull(entry.snoozedUntil),
            updatedAt: DateTime.makeUnsafe(entry.updatedAt),
          }))
          .filter((thread) =>
            input.includeSubagents
              ? thread.lineage.sideChat !== true
              : isListedThreadLineage(thread.lineage) && !isDelegatedAppThread(thread),
          )
          .toSorted(
            (left, right) =>
              DateTime.toEpochMillis(right.updatedAt) - DateTime.toEpochMillis(left.updatedAt) ||
              right.id.localeCompare(left.id),
          ),
      ),
      Effect.mapError(
        (cause) =>
          new ThreadManagementService.ThreadManagementProjectThreadsListError({
            projectId: input.projectId as never,
            cause,
          }),
      ),
    );

  const listActiveShellIndex = () =>
    asked(ask, "threads.activeShellIndex", {}).pipe(
      Effect.map((entries) =>
        (entries as ReadonlyArray<any>).map((entry) => ({
          ...entry,
          settledAt: dateOrNull(entry.settledAt),
          pinnedAt: dateOrNull(entry.pinnedAt),
          snoozedUntil: dateOrNull(entry.snoozedUntil),
        })),
      ),
      Effect.mapError((cause) => new Orchestrator.OrchestratorProjectionError({ threadId: "" as never, cause })),
    );

  // Only the active shells of the threads a listing's page names, which is what the tools read.
  const getShellSnapshot = (options?: {
    readonly location?: string;
    readonly threadIds?: ReadonlyArray<ThreadId>;
  }) =>
    (options?.location !== "active" || options.threadIds === undefined
      ? Effect.fail("tern-server reads only the active shells of named threads for the agent tools.")
      : asked(ask, "threads.activeShells", { threadIds: options.threadIds }).pipe(
          Effect.flatMap((snapshot: any) =>
            decodeShells(snapshot.threads).pipe(
              Effect.map((threads) => ({
                schemaVersion: 2,
                snapshotSequence: snapshot.snapshotSequence,
                threads,
                archivedThreads: [],
              })),
            ),
          ),
        )
    ).pipe(
      Effect.mapError((cause) => new Orchestrator.OrchestratorProjectionError({ threadId: "" as never, cause })),
    );

  const sendToThread = (input: Record<string, unknown>) =>
    limited((limit) => asked(ask, "threads.send", { ...input, ...(limit === undefined ? {} : { limit }) })).pipe(
      Effect.flatMap((sent: any) =>
        decodedRun(sent.run).pipe(Effect.map((run) => ({ ...sent, run }))),
      ),
    );

  const waitForThread = (input: Record<string, unknown>) =>
    asked(ask, "threads.wait", input).pipe(
      Effect.mapError(revive),
      Effect.flatMap((waited: any) =>
        Effect.all([decodedRun(waited.run), decodedRun(waited.resultRun)]).pipe(
          Effect.map(([run, resultRun]) => ({
            ...waited,
            run,
            ...(resultRun === null ? {} : { resultRun }),
          })),
        ),
      ),
    );

  const settleThread = (input: Record<string, unknown>) =>
    limited((limit) => asked(ask, "threads.settle", { ...input, ...(limit === undefined ? {} : { limit }) }));

  const dispatch = (command: Record<string, unknown>) =>
    limited((limit) => asked(ask, "threads.dispatch", { command, ...(limit === undefined ? {} : { limit }) }));

  return {
    getThreadShell,
    getThreadRecords,
    getProjectThreadRecords,
    getRunCount,
    getTimelinePage,
    listProjectThreads,
    listActiveShellIndex,
    getShellSnapshot,
    sendToThread,
    waitForThread,
    settleThread,
    dispatch,
  };
};

/**
 * The parts of `ThreadLaunchService` an agent's launch calls: the worktree check upstream's
 * handler runs first, then the launch, whose projection Rust answers as the wire carries it.
 */
export const threadLaunch = (ask: AskServer) => ({
  checkWorktreeBase: (input: { readonly projectId: string; readonly workspaceStrategy: unknown }) =>
    asked(ask, "threads.checkWorktreeBase", { input }).pipe(Effect.asVoid, Effect.mapError(revive)),
  launch: (input: Record<string, unknown>) =>
    asked(ask, "threads.launch", { input }).pipe(
      Effect.mapError(revive),
      Effect.flatMap((launched: any) =>
        decodeWireProjection(launched.projection).pipe(
          Effect.map((projection) => ({ ...launched, projection })),
        ),
      ),
    ),
});
