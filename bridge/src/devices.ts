// Upstream's device support (`device/DeviceService.ts` on `LocalDeviceHost`
// and the SSH, Expo and Simlock hosts settings name), the RPC handlers
// `ws.ts` runs for it, the thread cleanup that releases a thread's devices
// (`ResourceCleanupService.cleanupDevices`), and the device hub proxy
// (`device/DeviceHubProxy.ts`). The layer graph follows `layerDevice` in
// upstream's `server.ts`.
//
// Devices keep no database, only their tools and agent configs under the
// base folder, so they run here as they are. What they read of a thread (its
// folder, for `device.open`) is asked of Rust, and the settings they write
// (`device.configure`) go to Rust, which keeps the settings file.
//
// Rust owns `/api/device-hub/*`: it checks the path, the credential and its
// scope, and passes the request on to the hub proxy on a loopback port with a
// secret and the session in headers. The proxy past authentication is
// upstream's handler.

import {
  type AuthEnvironmentScope,
  type AuthSessionId,
  ThreadId,
} from "@t3tools/contracts";
import * as NetService from "@t3tools/shared/Net";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Ref from "effect/Ref";
import * as Stream from "effect/Stream";
import { HttpRouter, HttpServerRequest, HttpServerResponse } from "effect/http";

import * as EnvironmentAuth from "#upstream/apps/server/src/auth/EnvironmentAuth.ts";
import * as SessionStore from "#upstream/apps/server/src/auth/SessionStore.ts";
import * as DeviceHubProxy from "#upstream/apps/server/src/device/DeviceHubProxy.ts";
import * as DeviceService from "#upstream/apps/server/src/device/DeviceService.ts";
import * as ProcessRunner from "#upstream/apps/server/src/processRunner.ts";
import * as SettingsService from "#upstream/apps/server/src/serverSettings.ts";

import { type AskServer, ServerAsk, type SettingsFeed, settingsLayer } from "./host.ts";
import { makeLoopbackServer } from "./loopback.ts";

/**
 * The settings service devices see: Rust's settings, with `updateSettings` asking Rust to write
 * them (`settings.update`), so `device.configure` turns devices on and off as upstream's does.
 */
const deviceSettingsLayer = (feed: SettingsFeed, ask: AskServer) =>
  Layer.effect(
    SettingsService.ServerSettingsService,
    Effect.gen(function* () {
      const reading = yield* SettingsService.ServerSettingsService;
      return {
        ...reading,
        updateSettings: (patch: Record<string, unknown>) =>
          Effect.tryPromise({
            try: () => ask("settings.update", { patch }),
            catch: (cause) => cause,
          }).pipe(
            Effect.flatMap((answer) => feed.set((answer as { readonly settings: unknown }).settings)),
            Effect.flatMap(() => Ref.get(feed.current)),
          ),
      } as unknown as SettingsService.ServerSettingsService["Service"];
    }),
  ).pipe(Layer.provide(settingsLayer(feed)));

/** `DeviceService` on the host's services, as `server.ts` builds it. */
export const makeDevicesLayer = (feed: SettingsFeed, ask: AskServer) =>
  DeviceService.layer.pipe(
    Layer.provide(deviceSettingsLayer(feed, ask)),
    Layer.provide(ProcessRunner.layer),
    Layer.provide(NetService.layer),
  );

const devices = <A, E, R>(use: (service: DeviceService.DeviceService["Service"]) => Effect.Effect<A, E, R>) =>
  Effect.gen(function* () {
    return yield* use(yield* DeviceService.DeviceService);
  });

/**
 * `threadWorkspaceRoot`: the thread's worktree, or its project's folder; undefined when the
 * thread or its project is gone or cannot be read.
 */
const threadWorkspaceRoot = (threadId: string) =>
  Effect.gen(function* () {
    const { ask } = yield* ServerAsk;
    return yield* Effect.tryPromise(async () => {
    const shell = (await ask("threads.shell", { threadId })) as {
      readonly worktreePath?: string | null;
      readonly projectId?: string;
    } | null;
    if (shell === null) return undefined;
    if (shell.worktreePath) return shell.worktreePath;
    const projects = (await ask("projects.shells", { projectIds: [shell.projectId] })) as ReadonlyArray<{
      readonly workspaceRoot?: string;
    }>;
    return projects[0]?.workspaceRoot;
    });
  }).pipe(Effect.orElseSucceed(() => undefined));

/** The unary device RPCs, as `ws.ts` answers them. Rust checks the scope `device.list` needs. */
export const deviceCalls: Record<string, (input: any) => Effect.Effect<unknown, unknown, any>> = {
  "device.configure": (input) => devices((service) => service.configure(input)),
  "device.list": (input) =>
    devices((service) =>
      input.inspectOnly && !input.updateTool
        ? service.inspect
        : input.updateTool
          ? service.updateTool(input.updateTool)
          : input.retryHostId
            ? service.retryHost(input.retryHostId)
            : service.list,
    ),
  "device.open": (input) =>
    threadWorkspaceRoot(input.threadId).pipe(
      Effect.flatMap((workspaceRoot) => devices((service) => service.open(input, { workspaceRoot }))),
    ),
  "device.close": (input) => devices((service) => service.close(input)),
  "device.shutdown": (input) => devices((service) => service.shutdown(input)),
  "device.detail": (input) => devices((service) => service.detail(input)),
  "device.action": (input) => devices((service) => service.action(input)),
};

/** The device streams, as `ws.ts` answers them. */
export const deviceStreams: Record<string, (input: any) => Stream.Stream<unknown, unknown, any>> = {
  subscribeDeviceState: () =>
    Stream.unwrap(devices((service) => Effect.succeed(DeviceService.stateStream(service)))),
};

/**
 * `devices.closeThread`: `ResourceCleanupService.cleanupDevices`, which the `terminal.cleanup`
 * effect of an archive or delete runs: each of the thread's device sessions closes, one at a
 * time, and the first failure is the answer once all were tried.
 */
export const closeThread = (fields: Record<string, unknown>) =>
  devices((service) =>
    Effect.gen(function* () {
      const threadId = ThreadId.make(String(fields.threadId ?? ""));
      const sessions = yield* service.sessionsForThread(threadId);
      const [, failures] = yield* Effect.partition(
        sessions,
        (session) => service.close({ threadId, hostId: session.hostId, deviceId: session.deviceId }),
        { concurrency: 1 },
      );
      if (failures[0] !== undefined) return yield* Effect.fail(failures[0]);
      return null;
    }),
  );

/** What Rust sends with each hub request (`crates/server/src/own/devices.rs`). */
const SECRET_HEADER = "x-tern-device-hub-secret";
const SESSION_HEADER = "x-tern-device-hub-session";
const SCOPES_HEADER = "x-tern-device-hub-scopes";

/**
 * Takes Rust's headers off each request, so the hub never sees them, and answers the handler's
 * authentication with the session Rust verified. Rust ends the request when the session is
 * revoked or expires, so the handler's own wait for that never ends.
 */
const hubMiddleware = (secret: string) =>
  HttpRouter.middleware<{ provides: EnvironmentAuth.EnvironmentAuth }>()((httpEffect) =>
    Effect.gen(function* () {
      const request = yield* HttpServerRequest.HttpServerRequest;
      if (request.headers[SECRET_HEADER] !== secret) return HttpServerResponse.empty({ status: 403 });
      const session: EnvironmentAuth.AuthenticatedSession = {
        sessionId: (request.headers[SESSION_HEADER] ?? "") as AuthSessionId,
        subject: "tern",
        method: "bearer-session-token" as never,
        scopes: (request.headers[SCOPES_HEADER] ?? "")
          .split(" ")
          .filter((scope) => scope !== "") as Array<AuthEnvironmentScope>,
      };
      const headers = { ...request.headers };
      delete headers[SECRET_HEADER];
      delete headers[SESSION_HEADER];
      delete headers[SCOPES_HEADER];
      return yield* httpEffect.pipe(
        Effect.provideService(HttpServerRequest.HttpServerRequest, request.modify({ headers })),
        Effect.provideService(EnvironmentAuth.EnvironmentAuth, {
          authenticateWebSocketUpgrade: () => Effect.succeed(session),
        } as unknown as EnvironmentAuth.EnvironmentAuth["Service"]),
      );
    }) as never,
  ).layer;

const sessionsLayer = Layer.succeed(SessionStore.SessionStore, {
  awaitInvalidation: () => Effect.never,
} as unknown as SessionStore.SessionStore["Service"]);

/** A service of another runtime, shared rather than built again. */
const fromRuntime = (runtime: () => ManagedRuntime.ManagedRuntime<any, any>, tag: any): Layer.Layer<any> =>
  Layer.effect(tag, Effect.promise(() => runtime().runPromise(tag as never)));

/**
 * The hub proxy, started on a loopback port the first time Rust asks for it
 * (`deviceHub.address`), and stopped with the bridge.
 */
export const makeDeviceHub = (main: () => ManagedRuntime.ManagedRuntime<any, any>) =>
  makeLoopbackServer("device hub", (secret) =>
    HttpRouter.serve(DeviceHubProxy.layer, { disableLogger: true }).pipe(
      Layer.provide(hubMiddleware(secret)),
      Layer.provide(sessionsLayer),
      Layer.provide(fromRuntime(main, DeviceService.DeviceService)),
      Layer.provide(Layer.effectContext(Effect.promise(() => main().runPromise(Effect.context<any>())))),
    ),
  );
