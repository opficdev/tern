// Upstream's terminal manager (`terminal/Manager.ts` on `NodePtyAdapter`), with
// the port discovery that watches what terminal processes listen on
// (`preview/PortScanner.ts`) and the process table it reads through upstream's
// resource monitor, and the RPC handlers `ws.ts` runs for terminals. The layer
// graph follows `layerTerminal` in upstream's `server.ts`.
//
// Terminals keep no database, only their history files under the base folder's
// `logs/terminals`, so they run here as they are. What `ws.ts` reads of a
// thread before it opens one (`prepareTerminalLaunch`: the thread's worktree,
// so a terminal there holds the worktree's lease) is asked of Rust
// (`threads.worktree`).

import { ThreadId } from "@t3tools/contracts";
import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Path from "effect/Path";
import * as Queue from "effect/Queue";
import * as Stream from "effect/Stream";

import * as PortScanner from "#upstream/apps/server/src/preview/PortScanner.ts";
import * as ProcessRunner from "#upstream/apps/server/src/processRunner.ts";
import { deriveProviderInstanceConfigMap } from "#upstream/apps/server/src/provider/ProviderInstanceRegistryHydration.ts";
import * as NativeTelemetryClient from "#upstream/apps/server/src/resourceTelemetry/NativeTelemetryClient.ts";
import * as ResourceMonitorBinary from "#upstream/apps/server/src/resourceTelemetry/ResourceMonitorBinary.ts";
import * as TerminalManager from "#upstream/apps/server/src/terminal/Manager.ts";
import * as NodePtyAdapter from "#upstream/apps/server/src/terminal/NodePtyAdapter.ts";
import { isWithinRoot } from "#upstream/apps/server/src/workspace/KnownWorkspaces.ts";

import type { AskServer } from "./host.ts";

/** A thread's worktree, as `ThreadManagementService.getThreadShell` gives it to `ws.ts`. */
export class ThreadWorktrees extends Context.Service<
  ThreadWorktrees,
  { readonly worktreePath: (threadId: string) => Effect.Effect<string | null> }
>()("tern/bridge/ThreadWorktrees") {}

const threadWorktreesLayer = (ask: AskServer) =>
  Layer.succeed(ThreadWorktrees, {
    worktreePath: (threadId) =>
      Effect.tryPromise(() => ask("threads.worktree", { threadId })).pipe(
        Effect.map((answer) => {
          const path = (answer as { readonly worktreePath?: unknown } | null)?.worktreePath;
          return typeof path === "string" ? path : null;
        }),
        // A thread that cannot be read opens as one without a worktree, as upstream's does.
        Effect.orElseSucceed(() => null),
      ),
  });

/** Port discovery, which the terminal manager and the drivers' agents register processes with. */
export const portScannerLayer = PortScanner.layer.pipe(Layer.provide(ProcessRunner.layer));

/** The terminal manager on the host's services. */
export const makeTerminalsLayer = (ask: AskServer) =>
  Layer.mergeAll(
    TerminalManager.layer(deriveProviderInstanceConfigMap).pipe(
      Layer.provide(NodePtyAdapter.layer),
      Layer.provide(NativeTelemetryClient.layer.pipe(Layer.provide(ResourceMonitorBinary.layer))),
    ),
    threadWorktreesLayer(ask),
  );

/**
 * `makePrepareTerminalLaunch`: a terminal inside its thread's worktree names the worktree, so
 * the worktree's lease covers it. Recreating a missing worktree when its terminal opens is not
 * ported; such a terminal fails to open, as upstream's does when recreating fails.
 */
const prepareLaunch = <Input extends { readonly threadId: string; readonly cwd?: string | undefined }>(
  input: Input,
) =>
  Effect.gen(function* () {
    const path = yield* Path.Path;
    const worktrees = yield* ThreadWorktrees;
    const worktreePath = yield* worktrees.worktreePath(input.threadId);
    if (worktreePath === null || !isWithinRoot(path, path.resolve(input.cwd ?? worktreePath), worktreePath)) {
      return input;
    }
    return { ...input, worktreePath };
  });

const manager = <A, E, R>(use: (terminals: TerminalManager.TerminalManager["Service"]) => Effect.Effect<A, E, R>) =>
  Effect.gen(function* () {
    return yield* use(yield* TerminalManager.TerminalManager);
  });

/**
 * RPC client ids are unique within one tern-server, and a bridge serves one tern-server; the
 * prefix keeps them apart from a restarted bridge's, as `ws.ts`'s per-server prefix does.
 */
const viewerPrefix = crypto.randomUUID();
const viewerId = (rpcClientId: number) => `${viewerPrefix}:${rpcClientId}`;

interface Caller {
  readonly rpcClientId: number;
}

/** The unary terminal RPCs, as `ws.ts` answers them. */
export const terminalCalls: Record<string, (input: any, caller: Caller) => Effect.Effect<unknown, unknown, any>> = {
  "terminal.write": (input, caller) => manager((terminals) => terminals.write(input, viewerId(caller.rpcClientId))),
  "terminal.resize": (input, caller) => manager((terminals) => terminals.resize(input, viewerId(caller.rpcClientId))),
  "terminal.clear": (input) => manager((terminals) => terminals.clear(input)),
  "terminal.close": (input) => manager((terminals) => terminals.close(input)),
};

/** The terminal streams, as `ws.ts` answers them. */
export const terminalStreams: Record<string, (input: any, caller: Caller) => Stream.Stream<unknown, unknown, any>> = {
  "terminal.attach": (input, caller) =>
    Stream.unwrap(
      Effect.gen(function* () {
        const launch = yield* prepareLaunch(input);
        const terminals = yield* TerminalManager.TerminalManager;
        return terminals.attachOutputStream(launch as never, viewerId(caller.rpcClientId));
      }),
    ),
  subscribeTerminalMetadata: () =>
    Stream.callback<unknown, never, TerminalManager.TerminalManager>((queue) =>
      Effect.acquireRelease(
        manager((terminals) => terminals.subscribeMetadata((event) => Queue.offer(queue, event))),
        (unsubscribe) => Effect.sync(unsubscribe),
      ),
    ),
};

const threadIdOf = (fields: Record<string, unknown>) => ThreadId.make(String(fields.threadId ?? ""));

/**
 * `terminals.closeThread`: `ResourceCleanupService.cleanupTerminals`, which the `terminal.cleanup`
 * effect of an archive or delete runs: every terminal of the thread stops and its history goes.
 */
export const closeThread = (fields: Record<string, unknown>) =>
  manager((terminals) => terminals.close({ threadId: threadIdOf(fields), deleteHistory: true })).pipe(
    Effect.as(null),
  );

/** `terminals.closeOnSettle`: what a settled thread's terminals do (`ThreadSettlementService`). */
export const closeOnSettle = (fields: Record<string, unknown>) =>
  manager((terminals) => terminals.closeOnSettle({ threadId: threadIdOf(fields) })).pipe(Effect.as(null));

/** `terminals.hasActiveSubprocess`: whether a terminal of the thread still runs a program. */
export const hasActiveSubprocess = (fields: Record<string, unknown>) =>
  manager((terminals) => terminals.hasActiveSubprocess({ threadId: threadIdOf(fields) }));
