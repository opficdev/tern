// Upstream's text generation, in the source control runtime beside `GitManager`, which holds
// it for the Git actions: `threadTitle.generate`, the generation half of
// `ThreadTitleRegenerationService.execute`, and `textGeneration.generate`, the operations the
// Git actions call. Rust reads the thread, its project and its messages, checks the request
// is still the thread's, and commits the outcome; this file is upstream's code between those.

import {
  type ChatAttachment,
  ModelSelection,
  OrchestrationV2ConversationMessage,
  type ProjectId,
  TextGenerationError,
} from "@t3tools/contracts";
import { isAttachmentOnlyBootstrapPrompt } from "@t3tools/shared/composerContextReferences";
import { resolveProjectSettings } from "@t3tools/shared/projectSettings";
import { formatThreadTitleContext } from "@t3tools/provider-core/server/threadTitleContext";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as FileSystem from "effect/FileSystem";
import * as Option from "effect/Option";
import * as Schedule from "effect/Schedule";
import * as Schema from "effect/Schema";

import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as TextGeneration from "#upstream/apps/server/src/textGeneration/TextGeneration.ts";

import { ErrorCode, RpcError } from "./protocol.ts";

/** What Rust read for a `thread-title.generate` effect. */
const TitleInput = Schema.Struct({
  kind: Schema.Union([
    Schema.Struct({ type: Schema.Literal("initial"), messageId: Schema.String }),
    Schema.Struct({ type: Schema.Literal("regenerate") }),
  ]),
  projectId: Schema.String,
  projectTitle: Schema.String,
  workspaceRoot: Schema.String,
  worktreePath: Schema.NullOr(Schema.String),
  threadTitle: Schema.String,
  messages: Schema.Array(OrchestrationV2ConversationMessage),
  /** A fork's inherited messages, oldest first, and the title of the thread it came from. */
  forkSource: Schema.optional(
    Schema.Struct({
      title: Schema.String,
      messages: Schema.Array(OrchestrationV2ConversationMessage),
    }),
  ),
});

const decodeTitleInput = Schema.decodeUnknownEffect(Schema.toCodecJson(TitleInput));

type Outcome =
  | { readonly status: "renamed"; readonly title: string }
  | { readonly status: "unchanged" }
  | { readonly status: "failed"; readonly message: string };

// From `ThreadTitleRegenerationService.ts`.
const MAX_FAILURE_MESSAGE_LENGTH = 300;
const isTextGenerationError = Schema.is(TextGenerationError);
// An auth, permission or quota refusal fails the same way on every attempt.
const PROVIDER_REFUSAL = /\b(?:40[13]|forbidden|unauthori[sz]ed|quota|usage limit)\b/iu;

const isRetryableFailure = (error: unknown) =>
  !(isTextGenerationError(error) && PROVIDER_REFUSAL.test(error.detail));

function failureMessage(cause: Cause.Cause<unknown>): string {
  const error = Cause.squash(cause);
  const lines = isTextGenerationError(error)
    ? error.detail
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line.length > 0)
    : [];
  const detail = lines.at(-1);
  if (detail === undefined) return "Title generation failed.";
  if (detail.length <= MAX_FAILURE_MESSAGE_LENGTH) return detail;
  const keep = MAX_FAILURE_MESSAGE_LENGTH - 1;
  const last = detail.charCodeAt(keep - 1);
  const end = keep - (last >= 0xd800 && last <= 0xdbff ? 1 : 0);
  return `${detail.slice(0, end)}…`;
}

/** `execute` from the project lookup to the outcome, with its retries. */
const generateTitle = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const input = yield* decodeTitleInput(fields).pipe(
      Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `threadTitle.generate: ${String(error)}`)),
    );
    const serverSettings = yield* ServerSettings.ServerSettingsService;
    const textGeneration = yield* TextGeneration.TextGeneration;
    const fileSystem = yield* FileSystem.FileSystem;
    const projectId = input.projectId as ProjectId;
    const outcome: Outcome = yield* Effect.gen(function* () {
      let context: {
        readonly message: string;
        readonly attachments: ReadonlyArray<ChatAttachment>;
      };
      if (input.kind.type === "initial") {
        const messageId = input.kind.messageId;
        const message = input.messages.find(
          (candidate) => candidate.id === messageId && !candidate.streaming,
        );
        context =
          message === undefined
            ? { message: "", attachments: [] }
            : {
                message: isAttachmentOnlyBootstrapPrompt(message.text) ? "" : message.text,
                attachments: message.attachments,
              };
      } else {
        context = formatThreadTitleContext(input.messages.filter((message) => !message.streaming));
      }
      // `forkSource`: a fork's subject lives in the history it inherited.
      const forkContext =
        input.forkSource === undefined
          ? undefined
          : formatThreadTitleContext(input.forkSource.messages);
      const inherited =
        input.forkSource === undefined ||
        forkContext === undefined ||
        forkContext.message.length === 0
          ? undefined
          : { title: input.forkSource.title, history: forkContext.message };
      if (
        context.message.length === 0 &&
        context.attachments.length === 0 &&
        inherited === undefined
      ) {
        return {
          status: "failed" as const,
          message: "This thread has no messages to title yet.",
        };
      }
      const settings = resolveProjectSettings(yield* serverSettings.getSettings, projectId).settings;
      // Storage cleanup removes worktrees but keeps the path; CLIs cannot spawn in a missing cwd.
      const worktreePath = input.worktreePath;
      const worktreeExists =
        worktreePath !== null &&
        (yield* fileSystem.exists(worktreePath).pipe(Effect.orElseSucceed(() => false)));
      const result = yield* textGeneration.generateThreadTitle({
        cwd: worktreeExists ? worktreePath : input.workspaceRoot,
        message: context.message,
        projectTitle: input.projectTitle,
        attachments: context.attachments,
        ...(input.kind.type === "regenerate" ? { previousTitle: input.threadTitle } : {}),
        ...(inherited === undefined ? {} : { forkSource: inherited }),
        instructions: settings.threadTitleInstructions,
        modelSelection: settings.textGenerationModelSelection,
        projectId,
      });
      const generatedTitle = result.title.trim();
      return generatedTitle === "New thread" ||
        (input.kind.type === "regenerate" && generatedTitle === input.threadTitle.trim())
        ? { status: "unchanged" as const }
        : { status: "renamed" as const, title: result.title };
    }).pipe(
      Effect.retry({
        times: input.kind.type === "initial" ? 2 : 0,
        schedule: Schedule.exponential("2 seconds"),
        while: isRetryableFailure,
      }),
      Effect.catchCause((cause) =>
        Cause.hasInterruptsOnly(cause)
          ? Effect.interrupt
          : Effect.logWarning(`Thread title generation failed: ${Cause.pretty(cause)}`).pipe(
              Effect.as({ status: "failed" as const, message: failureMessage(cause) }),
            ),
      ),
    );
    return outcome;
  });

/** The operations the Git actions call, by name. */
const OPERATIONS = ["generateCommitMessage", "generatePrContent", "generateBranchName"] as const;

const decodeModelSelection = Schema.decodeUnknownEffect(Schema.toCodecJson(ModelSelection));
const encodeError = Schema.encodeUnknownEffect(Schema.toCodecJson(TextGenerationError));

/**
 * `textGeneration.generate {operation, input}`: one of upstream's `TextGeneration` operations,
 * answered with `{exit: "success", value}` or `{exit: "failure", error}`, the error a
 * `TextGenerationError` as its schema encodes it.
 */
const generateText = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const operation = fields.operation as (typeof OPERATIONS)[number];
    const input = fields.input as Record<string, unknown> | undefined;
    if (!OPERATIONS.includes(operation) || input === undefined || input === null) {
      return yield* Effect.fail(
        new RpcError(ErrorCode.invalidParams, `textGeneration.generate: no operation ${String(operation)}`),
      );
    }
    const modelSelection = yield* decodeModelSelection(input.modelSelection).pipe(
      Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `textGeneration.generate: ${String(error)}`)),
    );
    const textGeneration = yield* TextGeneration.TextGeneration;
    const call = textGeneration[operation] as (input: unknown) => Effect.Effect<unknown, unknown>;
    const exit = yield* Effect.exit(call({ ...input, modelSelection }));
    if (Exit.isSuccess(exit)) return { exit: "success", value: exit.value };
    const error = Exit.findErrorOption(exit);
    if (Option.isSome(error) && isTextGenerationError(error.value)) {
      return { exit: "failure", error: yield* encodeError(error.value) };
    }
    return yield* Effect.failCause(exit.cause);
  });

export const textGenerationMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  "threadTitle.generate": generateTitle,
  "textGeneration.generate": generateText,
};
