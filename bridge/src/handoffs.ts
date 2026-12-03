// Upstream's context handoffs: `ContextHandoffService.prepareProviderHandoff`, which summarizes
// the history Rust sends into a handoff, and `deliverContextHandoffs`, which fits handoffs into
// a turn's budget and renders them as the text the turn's prompt carries ahead of the user's.
// They keep no database: Rust reads the records, sends them, and writes the handoff records
// these return.

import {
  ChatAttachment,
  ContextTransferId,
  ModelSelection,
  OrchestrationV2ContextHandoff,
  OrchestrationV2ProviderThread,
  OrchestrationV2Run,
  OrchestrationV2TurnItem,
  ProviderInstanceId,
  ProviderThreadId,
  RunId,
  ThreadId,
} from "@t3tools/contracts";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import type {
  ProviderAdapterV2HistoricalContext,
  ProviderAdapterV2SessionRuntime,
} from "@t3tools/provider-core/server/ProviderAdapter";
import {
  handoffBudget,
  handoffTokenCapConfig,
} from "@t3tools/provider-core/server/handoffBudget";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import * as ContextHandoffService from "#upstream/apps/server/src/orchestration-v2/ContextHandoffService.ts";
import { deliverContextHandoffs } from "#upstream/apps/server/src/orchestration-v2/ContextHandoffDelivery.ts";

import { ErrorCode, RpcError } from "./protocol.ts";

const json = <S extends Schema.Top>(schema: S) => Schema.toCodecJson(schema);

const decode = <S extends Schema.Top>(method: string, schema: S, value: unknown) =>
  Schema.decodeUnknownEffect(json(schema))(value).pipe(
    Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`)),
  ) as Effect.Effect<S["Type"], RpcError>;

const encodeHandoff = Schema.encodeUnknownEffect(json(OrchestrationV2ContextHandoff));
const encodeHandoffs = Schema.encodeUnknownEffect(json(Schema.Array(OrchestrationV2ContextHandoff)));

const PrepareInput = Schema.Struct({
  threadId: ThreadId,
  targetRunId: RunId,
  /** None for a handoff no transfer records, as a retry of missed runs. */
  transferType: Schema.optional(Schema.String),
  /** A transfer that already exists, such as a fork's. */
  transferId: Schema.optional(Schema.String),
  /** The thread the history comes from, when it is another one, as a fork's source. */
  sourceThreadId: Schema.optional(ThreadId),
  fromProviderThreadIds: Schema.Array(ProviderThreadId),
  toProviderThreadId: ProviderThreadId,
  fromProviderInstanceId: ProviderInstanceId,
  toProviderInstanceId: ProviderInstanceId,
  coveredRunOrdinals: Schema.Struct({ from: Schema.Number, to: Schema.Number }),
  strategy: Schema.Literals(["delta_since_target_last_seen", "full_thread_summary"]),
  runs: Schema.Array(OrchestrationV2Run),
  items: Schema.Array(OrchestrationV2TurnItem),
  createdAt: Schema.DateTimeUtc,
});

const LegacyImportInput = Schema.Struct({
  threadId: ThreadId,
  targetRunId: RunId,
  toProviderThreadId: ProviderThreadId,
  toProviderInstanceId: ProviderInstanceId,
  items: Schema.Array(OrchestrationV2TurnItem),
  createdAt: Schema.DateTimeUtc,
});

const DeliverInput = Schema.Struct({
  handoffs: Schema.Array(OrchestrationV2ContextHandoff),
  providerThread: OrchestrationV2ProviderThread,
  modelSelection: ModelSelection,
  cwd: Schema.String,
  userText: Schema.String,
  attachments: Schema.Array(ChatAttachment),
  nativeContextEstimate: Schema.Number,
  alreadyDeliveredItemIds: Schema.Array(Schema.String),
  deferInline: Schema.Boolean,
});

/**
 * `prepareProviderHandoff` with the transfer it belongs to, allocated as upstream allocates it:
 * `{ transferId, handoff }`.
 */
export const prepare = (fields: unknown) =>
  Effect.gen(function* () {
    const input = yield* decode("handoffs.prepare", PrepareInput, fields);
    const ids = yield* IdAllocator.IdAllocatorV2;
    const service = yield* ContextHandoffService.ContextHandoffServiceV2;
    const transferId =
      input.transferId !== undefined
        ? ContextTransferId.make(input.transferId)
        : input.transferType === undefined
        ? null
        : yield* ids.allocate.contextTransfer({
            sourceThreadId: input.threadId,
            targetThreadId: input.threadId,
            type: input.transferType,
          });
    const handoff = yield* service.prepareProviderHandoff({
      threadId: input.threadId,
      ...(input.sourceThreadId === undefined ? {} : { sourceThreadId: input.sourceThreadId }),
      targetRunId: input.targetRunId,
      transferId,
      fromProviderThreadIds: input.fromProviderThreadIds,
      toProviderThreadId: input.toProviderThreadId,
      fromProviderInstanceId: input.fromProviderInstanceId,
      toProviderInstanceId: input.toProviderInstanceId,
      coveredRunOrdinals: input.coveredRunOrdinals,
      strategy: input.strategy,
      runs: input.runs,
      items: input.items,
      createdAt: input.createdAt,
    });
    return { transferId, handoff: yield* encodeHandoff(handoff) };
  }).pipe(Effect.provide(ContextHandoffService.layer.pipe(Layer.provideMerge(IdAllocator.layer))));

/** `prepareLegacyImport`: an imported thread's transcript, handed to its first turn. */
export const prepareLegacyImport = (fields: unknown) =>
  Effect.gen(function* () {
    const input = yield* decode("handoffs.prepareLegacyImport", LegacyImportInput, fields);
    const service = yield* ContextHandoffService.ContextHandoffServiceV2;
    return yield* encodeHandoff(yield* service.prepareLegacyImport(input));
  }).pipe(Effect.provide(ContextHandoffService.layer.pipe(Layer.provideMerge(IdAllocator.layer))));

/**
 * `deliverContextHandoffs` on the session's runtime, with the turn's budget (`handoffBudget`):
 * the text the prompt carries, and the handoff records to write now (`persisted`), once the
 * provider accepted the turn (`delivered`), and if it refused the prompt (`unsent`).
 */
export const deliver = (runtime: ProviderAdapterV2SessionRuntime, fields: unknown) =>
  Effect.gen(function* () {
    const input = yield* decode("handoffs.deliver", DeliverInput, fields);
    const tokenCap = yield* handoffTokenCapConfig;
    const budget = handoffBudget({
      tokenCap,
      modelContextWindow: runtime.getModelContextWindow?.(input.modelSelection, input.cwd),
      userText: input.userText,
      attachments: input.attachments,
      providerThread: input.providerThread,
      nativeContextEstimate: input.nativeContextEstimate,
    });
    let sink: Array<OrchestrationV2ContextHandoff> = [];
    const persisted = sink;
    const delivery = yield* deliverContextHandoffs({
      handoffs: input.handoffs,
      providerThread: input.providerThread,
      budget,
      deferInline: input.deferInline,
      alreadyDeliveredItemIds: new Set(input.alreadyDeliveredItemIds),
      ...(runtime.injectHistory === undefined
        ? {}
        : {
            inject: (history: ProviderAdapterV2HistoricalContext) =>
              runtime.injectHistory!({ ...history, providerThread: input.providerThread }),
          }),
      persist: (handoff) => Effect.sync(() => void sink.push(handoff)),
    });
    const delivered: Array<OrchestrationV2ContextHandoff> = [];
    sink = delivered;
    yield* delivery.delivered;
    const unsent: Array<OrchestrationV2ContextHandoff> = [];
    sink = unsent;
    yield* delivery.unsent;
    return {
      context: delivery.context,
      persisted: yield* encodeHandoffs(persisted),
      delivered: yield* encodeHandoffs(delivered),
      unsent: yield* encodeHandoffs(unsent),
    };
  });
