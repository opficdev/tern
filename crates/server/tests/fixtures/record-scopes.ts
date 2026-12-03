// Records `scopes.json`: how a scratch upstream server refused RPCs on a socket
// whose session lacks the scope a method, or its payload, requires. The scope
// tests send the same requests to own mode on sessions with the same scopes.
//
// Start a scratch server first, from an upstream checkout at `UPSTREAM_REF`
// with Node 26:
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout:
//
//   HOME=<scratch>/home node <this file> <checkout> <scratch>/base <port> <out>
//
// It prints no credential.

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";

const [checkout, baseDir, portText, out] = process.argv.slice(2);
if (!checkout || !baseDir || !portText || !out) {
  console.error("usage: record-scopes.ts <upstream checkout> <base dir> <port> <out>");
  process.exit(2);
}
const origin = `http://127.0.0.1:${portText}`;

function session(scopes: string[]): string {
  const output = execFileSync(
    process.execPath,
    [
      "apps/server/src/bin.ts", "auth", "session", "issue", "--base-dir", baseDir, "--json",
      ...scopes.flatMap((scope) => ["--scope", scope]),
    ],
    { cwd: checkout, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] },
  );
  return JSON.parse(output.slice(output.indexOf("{"))).token;
}

async function open(token: string): Promise<WebSocket> {
  const response = await fetch(`${origin}/api/auth/websocket-ticket/rpc`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}` },
  });
  const { ticket } = (await response.json()) as { ticket: string };
  const socket = new WebSocket(
    `ws://127.0.0.1:${portText}/ws?orchestrationProtocol=2&wsTicket=${ticket}`,
  );
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });
  return socket;
}

type Case = { name: string; scopes: string[]; tag: string; payload: unknown; exit: unknown };
const cases: Case[] = [];
let nextId = 1;

async function call(socket: WebSocket, scopes: string[], name: string, tag: string, payload: unknown) {
  const id = String(nextId++);
  const exit = await new Promise<unknown>((resolve) => {
    socket.onmessage = (event) => {
      for (const message of JSON.parse(String(event.data)) instanceof Array
        ? JSON.parse(String(event.data))
        : [JSON.parse(String(event.data))]) {
        if (message._tag === "Chunk" && message.requestId === id) {
          socket.send(JSON.stringify({ _tag: "Ack", requestId: id }));
          socket.send(JSON.stringify({ _tag: "Interrupt", requestId: id }));
        }
        if (message._tag === "Exit" && message.requestId === id) resolve(message.exit);
      }
    };
    socket.send(JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] }));
  });
  cases.push({ name, scopes, tag, payload, exit });
  console.log(`${name}: ${JSON.stringify(exit).slice(0, 120)}`);
}

const message = (text: string) => ({
  type: "message.dispatch",
  commandId: `scope-${nextId}`,
  threadId: "scope-thread",
  messageId: `scope-message-${nextId}`,
  text,
  attachments: [],
  createdBy: "user",
  creationSource: "web",
  dispatchMode: { type: "start_immediately" },
  deliveryIntent: "auto",
});

const terminalOnly = ["terminal:read"];
let scopes = terminalOnly;
let socket = await open(session(scopes));
await call(socket, scopes, "probe without orchestration:read", "server.probe", {});
await call(socket, scopes, "the config stream", "subscribeServerConfig", {});
await call(socket, scopes, "the shell stream", "orchestration.subscribeShell", {});
// Upstream decodes a payload before it checks the scope, so a payload that does not decode
// fails as such even without the scope. Own mode checks the scope first; both refuse.
socket.close();

scopes = ["orchestration:read", "orchestration:operate"];
socket = await open(session(scopes));
await call(socket, scopes, "a setting", "server.updateSettings", {
  patch: { promptSuggestionsEnabled: false },
});
await call(socket, scopes, "a provider instance", "server.updateSettings", {
  patch: {},
  providerInstanceMutation: { operation: "remove", instanceId: "nope" },
});
await call(socket, scopes, "a project with scripts", "projects.mutate", {
  type: "project.create",
  commandId: "scope-project",
  projectId: "scope-project",
  title: "Scoped",
  workspaceRoot: "/tmp/scope-project",
  scripts: [],
});
await call(socket, scopes, "a workspace file URL", "assets.createUrl", {
  resource: { _tag: "workspace-file", threadId: "scope-thread", path: "a.txt" },
});
await call(socket, scopes, "a sign-out prompt", "orchestration.dispatchCommand", message("/logout"));
socket.close();

writeFileSync(out, `${JSON.stringify({ cases }, null, 2)}\n`);
console.log(`recorded ${cases.length} calls`);
process.exit(0);
