// Records how a scratch upstream server answers the shell's reads.
//
// It makes projects and threads through the server's own commands, then writes rows the
// commands cannot make without a provider (runs, failures, provider threads, forks, older
// stored shapes) straight into the server's database, each payload encoded by upstream's own
// codecs, and asks the running server for `orchestration.getArchivedShellSnapshot` once every
// repository identity is resolved. The projection tables go to
// `shell-rows.json`, the frames to `crates/protocol/tests/fixtures/shadow-archived-shell.jsonl`,
// and the frames of `orchestration.subscribeShell` up to its completion marker, from the start
// and resumed, to `shadow-shell-stream.jsonl` beside it, with the scratch folder written as
// `/scratch`. The shell tests load the same rows and check
// that Rust answers each frame byte for byte.
//
// No provider runs and no message is sent. Never point it at a live base folder. Start a
// scratch server first, from an upstream checkout at `UPSTREAM_REF` with Node 26 and `HOME` set
// to a scratch folder (Git then reads no config of yours, and every remote below names a
// public forge, so the server never runs `ssh -G`):
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout, with a session token from
// `node apps/server/src/bin.ts auth session issue --base-dir <scratch>/base --token-only`:
//
//   TERN_TOKEN=<token> HOME=<scratch>/home node <this file> \
//     <checkout> <scratch>/base <port> <scratch>/workspaces <rows out> <frames out> \
//     <stream frames out>

import { execFileSync } from "node:child_process";
import { mkdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";

const [checkout, baseDir, portText, workspaces, rowsOut, framesOut, streamOut] =
  process.argv.slice(2);
const token = process.env.TERN_TOKEN;
if (
  !checkout ||
  !baseDir ||
  !portText ||
  !workspaces ||
  !rowsOut ||
  !framesOut ||
  !streamOut ||
  !token
) {
  console.error(
    "usage: TERN_TOKEN=<token> record-shell.ts <checkout> <base dir> <port> <workspaces> <rows out> <frames out> <stream frames out>",
  );
  process.exit(2);
}

const effect = realpathSync(join(checkout, "packages/contracts/node_modules/effect"));
const Schema = await import(pathToFileURL(join(effect, "dist/Schema.js")).href);
const contracts = await import(
  pathToFileURL(join(checkout, "packages/contracts/src/orchestrationV2.ts")).href
);
const codec = (schema: unknown) => {
  const decode = Schema.decodeUnknownSync(schema);
  const encode = Schema.encodeSync(Schema.fromJsonString(schema));
  return (value: unknown) => encode(decode(value)) as string;
};
const turnItem = codec(contracts.OrchestrationV2TurnItemJson);
const providerThread = codec(contracts.OrchestrationV2ProviderThreadJson);
// Edited thread rows keep the shape written, older ones included; this only checks that
// upstream reads them.
const checkThread = Schema.decodeUnknownSync(contracts.OrchestrationV2AppThreadJson);

// ---- The socket ----

const socket = new WebSocket(`ws://127.0.0.1:${portText}/ws?orchestrationProtocol=2`, {
  headers: { authorization: `Bearer ${token}` },
} as any);
await new Promise((resolve, reject) => {
  socket.onopen = resolve;
  socket.onerror = () => reject(new Error("the socket did not open"));
});
const waiting = new Map<string, (frame: string) => void>();
const streaming = new Map<string, (frame: string, values: Array<{ kind: string }>) => void>();
socket.onmessage = (event) => {
  const frame = String(event.data);
  for (const message of [JSON.parse(frame)].flat()) {
    if (message._tag === "Exit") waiting.get(message.requestId)?.(frame);
    if (message._tag === "Chunk") streaming.get(message.requestId)?.(frame, message.values);
  }
};
let next = 0;
async function call(tag: string, payload: unknown): Promise<{ request: string; exit: string }> {
  const id = String(++next);
  const request = JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] });
  const answered = new Promise<string>((resolve) => waiting.set(id, resolve));
  socket.send(request);
  const exit = await answered;
  const parsed = JSON.parse(exit);
  if (parsed.exit?._tag !== "Success") throw new Error(`${tag} failed: ${exit.slice(0, 600)}`);
  return { request, exit };
}
let commands = 0;
const commandId = () => `rec-${++commands}`;
const dispatch = (command: Record<string, unknown>) =>
  call("orchestration.dispatchCommand", { commandId: commandId(), ...command });
const mutate = (mutation: Record<string, unknown>) =>
  call("projects.mutate", { commandId: commandId(), ...mutation });

// ---- Workspaces ----

rmSync(workspaces, { recursive: true, force: true });
mkdirSync(workspaces, { recursive: true });
const gitEnv = {
  ...process.env,
  GIT_CONFIG_GLOBAL: join(workspaces, ".gitconfig-empty"),
  GIT_CONFIG_NOSYSTEM: "1",
};
writeFileSync(join(workspaces, ".gitconfig-empty"), "");
function repo(name: string, remotes: Record<string, string>) {
  const root = join(workspaces, name);
  mkdirSync(root, { recursive: true });
  execFileSync("git", ["init", "-q", root], { env: gitEnv });
  for (const [remote, url] of Object.entries(remotes)) {
    execFileSync("git", ["-C", root, "remote", "add", remote, url], { env: gitEnv });
  }
  return realpathSync(root);
}
function folder(name: string) {
  const root = join(workspaces, name);
  mkdirSync(root, { recursive: true });
  return realpathSync(root);
}

// ---- Projects ----

const model = { instanceId: "codex", model: "gpt-5.5" };
const roots = {
  widgets: repo("widgets", { origin: "https://github.com/acme/widgets.git" }),
  tools: repo("tools", {
    upstream: "git@github.com:acme/tools.git",
    origin: "git@github.com:me/tools.git",
  }),
  notes: folder("notes"),
  styled: repo("styled", { origin: "https://gitlab.com/group/sub/styled.git" }),
  shelved: folder("shelved"),
};
await mutate({ type: "project.create", projectId: "p-widgets", title: "Widgets", workspaceRoot: roots.widgets });
await mutate({ type: "project.create", projectId: "p-tools", title: "Tools", workspaceRoot: roots.tools });
await mutate({ type: "project.create", projectId: "p-notes", title: "Notes", workspaceRoot: roots.notes });
await mutate({
  type: "project.create",
  projectId: "p-styled",
  title: "Styled",
  workspaceRoot: roots.styled,
  defaultModelSelection: { instanceId: "claudeAgent", model: "claude-opus-5-5", options: [{ id: "effort", value: "high" }] },
  scripts: [
    { id: "test", name: "Test", command: "cargo test", icon: "test", runOnWorktreeCreate: false },
    { id: "dev", name: "Dev", command: "npm run dev", icon: "play", runOnWorktreeCreate: true, previewUrl: "http://localhost:3000" },
  ],
  trackedFolders: [{ path: roots.notes, name: "notes" }],
});
await mutate({
  type: "project.update",
  projectId: "p-styled",
  title: "Styled app",
  projectIcon: { kind: "lucide", name: "box", color: "teal" },
  autoPull: true,
  defaultThreadEnvMode: "worktree",
  pinned: true,
});
await mutate({ type: "project.create", projectId: "p-shelved", title: "Shelved", workspaceRoot: roots.shelved });
await mutate({ type: "project.update", projectId: "p-shelved", projectIcon: { kind: "emoji", emoji: "📦" }, archived: true });
await mutate({ type: "project.create", projectId: "p-gone", title: "Gone", workspaceRoot: folder("gone") });
await mutate({ type: "project.delete", projectId: "p-gone" });

// ---- Threads made with commands ----

async function thread(id: string, projectId: string, fields: Record<string, unknown> = {}) {
  await dispatch({
    type: "thread.create",
    threadId: id,
    projectId,
    title: id,
    createdBy: "user",
    creationSource: "web",
    modelSelection: model,
    runtimeMode: "full-access",
    interactionMode: "default",
    branch: null,
    worktreePath: null,
    ...fields,
  });
}
const archive = (threadId: string) => dispatch({ type: "thread.archive", threadId });

await thread("t-plain", "p-widgets");
await thread("t-options", "p-styled", {
  title: "  Options and a worktree  ",
  modelSelection: { instanceId: "claudeAgent", model: "claude-opus-5-5", options: [{ id: "effort", value: "max" }, { id: "fast", value: true }] },
  runtimeMode: "approval-required",
  interactionMode: "plan",
  branch: "feature/shell",
  worktreePath: join(roots.styled, ".worktrees/shell"),
  createdBy: "agent",
  creationSource: "mcp",
});
await thread("t-pinned", "p-widgets");
await dispatch({ type: "thread.pin", threadId: "t-pinned" });
await thread("t-snoozed", "p-tools");
await dispatch({ type: "thread.snooze", threadId: "t-snoozed", snoozedUntil: "2027-01-05T09:00:00.000Z" });
await thread("t-settled", "p-tools");
await dispatch({ type: "thread.settle", threadId: "t-settled" });
await thread("t-unsettled", "p-tools");
await dispatch({ type: "thread.settle", threadId: "t-unsettled" });
await dispatch({ type: "thread.unsettle", threadId: "t-unsettled", reason: "user" });
await thread("t-tagged", "p-notes");
await dispatch({ type: "thread.tag.set", threadId: "t-tagged", tag: "release", tagged: true });
await dispatch({ type: "thread.tag.set", threadId: "t-tagged", tag: "그래픽", tagged: true });
await dispatch({ type: "thread.tool-overrides.set", threadId: "t-tagged", toolOverrides: { mcpServers: { github: false }, skills: { review: true } } });
await thread("t-visited", "p-notes");
await dispatch({ type: "thread.visit", threadId: "t-visited", visitedAt: "2026-12-02T08:00:00.000Z", opened: true, searchQuery: "Shell" });
await dispatch({ type: "thread.auto-settle.set", threadId: "t-visited", enabled: false });
await thread("t-renamed", "p-notes");
await dispatch({ type: "thread.metadata.update", threadId: "t-renamed", title: "A better title" });
await thread("t-pr", "p-widgets");
await dispatch({
  type: "thread.pull-request.link",
  threadId: "t-pr",
  host: "github.com",
  repository: "acme/widgets",
  number: 42,
  url: "https://github.com/acme/widgets/pull/42",
  source: "manual",
});
await thread("t-shelved", "p-shelved");
await thread("t-active", "p-widgets");
await thread("t-deleted", "p-widgets");
await dispatch({ type: "thread.delete", threadId: "t-deleted" });
for (const id of [
  "t-plain", "t-options", "t-pinned", "t-snoozed", "t-settled", "t-unsettled", "t-tagged",
  "t-visited", "t-renamed", "t-pr", "t-shelved",
]) {
  await archive(id);
}
// Rows written below go in under threads the commands made.
for (const id of [
  "t-run-done", "t-run-failed", "t-usage", "t-fork-source", "t-fork", "t-watch", "t-legacy",
  "t-guests",
]) {
  await thread(id, id === "t-fork-source" ? "p-tools" : "p-widgets");
}

// ---- Rows written straight into the projection ----

const db = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"));
db.exec("PRAGMA busy_timeout = 5000");
const at = (minute: number) => new Date(Date.UTC(2026, 11, 1, 9, minute, 0, 123)).toISOString();

function editThread(id: string, edit: (payload: Record<string, any>) => void, columns: Record<string, unknown> = {}) {
  const row = db.prepare("SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?").get(id) as { payload_json: string };
  const payload = JSON.parse(row.payload_json);
  edit(payload);
  checkThread(payload);
  const sets = ["payload_json = ?", ...Object.keys(columns).map((column) => `${column} = ?`)];
  db.prepare(`UPDATE orchestration_v2_projection_threads SET ${sets.join(", ")} WHERE thread_id = ?`).run(
    JSON.stringify(payload),
    ...(Object.values(columns) as any[]),
    id,
  );
}

function run(id: string, threadId: string, ordinal: number, status: string, fields: { requestedAt: string; completedAt?: string | null; startedAt?: string | null; rootNodeId?: string; userMessageId?: string }) {
  const payload = {
    id,
    threadId,
    ordinal,
    status,
    requestedAt: fields.requestedAt,
    startedAt: fields.startedAt ?? fields.requestedAt,
    completedAt: fields.completedAt ?? null,
    rootNodeId: fields.rootNodeId ?? `node-${id}`,
    userMessageId: fields.userMessageId ?? `message-${id}`,
  };
  db.prepare(`INSERT INTO orchestration_v2_projection_runs
    (run_id, thread_id, ordinal, provider, provider_thread_id, status, requested_at, completed_at, payload_json, provider_instance_id)
    VALUES (?, ?, ?, 'codex', NULL, ?, ?, ?, ?, 'codex')`).run(
    id, threadId, ordinal, status, fields.requestedAt, fields.completedAt ?? null, JSON.stringify(payload),
  );
}

let itemOrdinal = 0;
function item(id: string, threadId: string, runId: string | null, fields: Record<string, unknown>) {
  const payload = turnItem({
    id,
    threadId,
    runId,
    nodeId: runId === null ? null : `node-${runId}`,
    providerThreadId: null,
    providerTurnId: null,
    nativeItemRef: null,
    parentItemId: null,
    ordinal: ++itemOrdinal,
    status: "completed",
    title: null,
    startedAt: at(10),
    completedAt: at(11),
    updatedAt: at(11),
    type: "reasoning",
    text: "Thinking.",
    streaming: false,
    ...fields,
  });
  const stored = JSON.parse(payload);
  db.prepare(`INSERT INTO orchestration_v2_projection_turn_items
    (turn_item_id, thread_id, run_id, node_id, provider_thread_id, provider_turn_id, parent_item_id, ordinal, type, status, updated_at, payload_json)
    VALUES (?, ?, ?, ?, NULL, NULL, NULL, ?, ?, ?, ?, ?)`).run(
    stored.id, stored.threadId, stored.runId, stored.nodeId, stored.ordinal, stored.type, stored.status, stored.updatedAt, payload,
  );
}

function message(id: string, threadId: string, runId: string | null, role: string, updatedAt: string, createdBy: string) {
  db.prepare(`INSERT INTO orchestration_v2_projection_messages
    (message_id, thread_id, run_id, node_id, role, streaming, created_at, updated_at, payload_json)
    VALUES (?, ?, ?, NULL, ?, 0, ?, ?, ?)`).run(
    id, threadId, runId, role, updatedAt, updatedAt,
    JSON.stringify({ id, threadId, runId, role, text: "Hello", attachments: [], createdBy, creationSource: "web", createdAt: updatedAt, updatedAt }),
  );
}

function providerThreadRow(id: string, threadId: string, instance: string, createdAt: string, extra: Record<string, unknown> = {}) {
  const payload = providerThread({
    id,
    driver: instance === "claudeAgent" ? "claudeAgent" : "codex",
    providerInstanceId: instance,
    providerSessionId: null,
    appThreadId: threadId,
    ownerNodeId: null,
    nativeThreadRef: null,
    nativeConversationHeadRef: null,
    status: "idle",
    firstRunOrdinal: 1,
    lastRunOrdinal: 1,
    handoffIds: [],
    forkedFrom: null,
    createdAt,
    updatedAt: createdAt,
    ...extra,
  });
  db.prepare(`INSERT INTO orchestration_v2_projection_provider_threads
    (provider_thread_id, thread_id, owner_node_id, provider, provider_session_id, status, first_run_ordinal, last_run_ordinal, updated_at, payload_json, driver, provider_instance_id)
    VALUES (?, ?, NULL, ?, NULL, 'idle', 1, 1, ?, ?, ?, ?)`).run(id, threadId, instance, createdAt, payload, instance, instance);
}

function session(id: string, threadId: string, lastError: string) {
  db.prepare(`INSERT INTO orchestration_v2_projection_provider_sessions
    (provider_session_id, thread_id, provider, status, model, updated_at, payload_json, driver, provider_instance_id)
    VALUES (?, ?, 'codex', 'error', 'gpt-5.5', ?, ?, 'codex', 'codex')`).run(id, threadId, at(30), JSON.stringify({ id, lastError }));
  db.prepare("INSERT INTO orchestration_v2_projection_provider_session_bindings (provider_session_id, thread_id) VALUES (?, ?)").run(id, threadId);
}

db.exec("BEGIN IMMEDIATE");
// A finished run with its items, a user message, two provider threads and a goal.
run("r-done", "t-run-done", 1, "completed", { requestedAt: at(10), completedAt: at(12) });
for (const id of ["i-done-1", "i-done-2", "i-done-3"]) item(id, "t-run-done", "r-done", {});
item("i-runless", "t-run-done", null, {});
message("m-done", "t-run-done", "r-done", "user", at(10), "user");
providerThreadRow("pt-done-codex", "t-run-done", "codex", at(10), {
  goal: { objective: " Ship the shell ", status: "complete", tokensUsed: 1200, tokenBudget: null },
});
providerThreadRow("pt-done-claude", "t-run-done", "claudeAgent", at(11));
providerThreadRow("pt-done-codex-2", "t-run-done", "codex", at(12));
editThread("t-run-done", (thread) => {
  thread.activeProviderThreadId = "pt-done-codex";
}, { active_provider_thread_id: "pt-done-codex" });
// A failed run: its error item and the session's own error.
run("r-failed", "t-run-failed", 1, "failed", { requestedAt: at(20), completedAt: at(21) });
item("i-failed", "t-run-failed", "r-failed", {
  type: "error",
  status: "failed",
  failure: { class: "provider_error", message: "The model is overloaded.", code: "overloaded", retryable: true },
});
session("s-failed", "t-run-failed", "The model is overloaded.");
// A usage limit that blocks the queue: the failed run presents over a later queued one.
run("r-limited", "t-usage", 1, "failed", { requestedAt: at(30), completedAt: at(31) });
item("i-limited", "t-usage", "r-limited", {
  type: "error",
  status: "failed",
  failure: { class: "usage_limit", message: "Usage limit reached.", code: "rate_limited", retryable: false, resetAt: "2026-12-01T14:00:00.000Z" },
});
run("r-queued", "t-usage", 2, "queued", { requestedAt: at(32), startedAt: null });
// A fork of a run: the source's items through that run show in the fork.
run("r-src-1", "t-fork-source", 1, "completed", { requestedAt: at(40), completedAt: at(41) });
run("r-src-2", "t-fork-source", 2, "completed", { requestedAt: at(42), completedAt: at(43) });
for (const id of ["i-src-1a", "i-src-1b"]) item(id, "t-fork-source", "r-src-1", {});
item("i-src-2a", "t-fork-source", "r-src-2", {});
item("i-fork-1", "t-fork", null, {});
editThread("t-fork", (thread) => {
  thread.forkedFrom = { type: "run", threadId: "t-fork-source", runId: "r-src-1" };
  thread.lineage = { parentThreadId: "t-fork-source", relationshipToParent: "fork", rootThreadId: "t-fork-source" };
});
// A pull request watch, which holds the thread as background work.
editThread("t-watch", (thread) => {
  thread.pullRequests = [{
    host: "GitHub.com",
    repository: "Acme/Widgets",
    number: 7,
    url: "https://github.com/acme/widgets/pull/7",
    source: "created",
    linkedAt: at(50),
    snapshot: { state: "open", title: "Shell", headBranch: "shell", baseBranch: "main", isDraft: false, updatedAt: null, syncedAt: at(51) },
    stack: null,
    watch: { startedAt: at(50), headSha: "abc123", failedChecks: [], passed: false, remarksThrough: at(50), remarkIds: [], conflicting: false, wakes: 0, checksPending: true },
  }];
});
// Older stored shapes: a provider name for the instance, an options object, keys from before
// settling and visits existed.
editThread("t-legacy", (thread) => {
  thread.modelSelection = { provider: "codex", model: " gpt-5.5 ", options: { effort: " high ", fast: false, ignored: 3 } };
  delete thread.settledAt;
  delete thread.settledOverride;
  delete thread.lastVisitedAt;
});
// A guest share with two pending messages.
editThread("t-guests", (thread) => {
  thread.guestShare = {
    id: "share-1",
    host: "example.t3.codes",
    createdAt: at(55),
    expiresAt: "2026-12-08T09:55:00.123Z",
    guestName: "Guest",
    messages: [
      { id: "g-1", text: "Hi", status: "pending", submittedAt: at(56) },
      { id: "g-2", text: "Again", status: "pending", submittedAt: at(57) },
      { id: "g-3", text: "Done", status: "sent", submittedAt: at(58) },
    ],
  };
});
// Archived here rather than with `thread.archive`: the command reads the whole projection,
// whose run and session rows above carry only what the shell reads.
for (const id of ["t-run-done", "t-run-failed", "t-usage", "t-fork", "t-watch", "t-legacy", "t-guests"]) {
  editThread(id, (thread) => {
    thread.archivedAt = at(59);
  }, { archived_at: at(59) });
}
db.exec("COMMIT");
db.close();

// ---- The frames ----

const frames: Array<{ dir: string; frame: string }> = [];
async function record(tag: string, payload: unknown) {
  const { request, exit } = await call(tag, payload);
  frames.push({ dir: "client", frame: request }, { dir: "server", frame: exit });
  return JSON.parse(exit).exit.value;
}
// Project commands already ask for each project's identity, and the lookups run in the
// background; give them time to finish, so every identity is resolved.
await new Promise((resolve) => setTimeout(resolve, 3000));
const warm = await record("orchestration.getArchivedShellSnapshot", {});

// The shell stream up to its marker, acknowledging each chunk as clients do, then interrupted.
const streamFrames: Array<{ dir: string; frame: string }> = [];
async function stream(payload: unknown) {
  const id = String(++next);
  const request = JSON.stringify({
    _tag: "Request",
    id,
    tag: "orchestration.subscribeShell",
    payload,
    headers: [],
  });
  streamFrames.push({ dir: "client", frame: request });
  const synchronized = new Promise<void>((resolve) =>
    streaming.set(id, (frame, values) => {
      streamFrames.push({ dir: "server", frame });
      socket.send(JSON.stringify({ _tag: "Ack", requestId: id }));
      if (values.some((value) => value.kind === "synchronized")) resolve();
    }),
  );
  socket.send(request);
  await synchronized;
  streaming.delete(id);
  socket.send(JSON.stringify({ _tag: "Interrupt", requestId: id }));
}
await stream({ requestCompletionMarker: true });
// From before the last few events: the resolved identities, the replayed updates, the marker.
await stream({ requestCompletionMarker: true, afterSequence: warm.snapshotSequence - 6 });
socket.close();
const resolved = warm.projects.filter((project: any) => project.repositoryIdentity !== null).length;

// ---- The rows ----

const TABLES = [
  "projection_projects",
  "orchestration_events",
  "orchestration_v2_projection_threads",
  "orchestration_v2_projection_runs",
  "orchestration_v2_projection_run_attempts",
  "orchestration_v2_projection_turn_items",
  "orchestration_v2_projection_turn_item_counts",
  "orchestration_v2_projection_thread_item_counts",
  "orchestration_v2_projection_messages",
  "orchestration_v2_projection_plans",
  "orchestration_v2_projection_provider_threads",
  "orchestration_v2_projection_provider_sessions",
  "orchestration_v2_projection_provider_session_bindings",
  "orchestration_v2_projection_runtime_requests",
  "orchestration_v2_projection_subagents",
];
const reader = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"), { readOnly: true });
const tables: Record<string, Array<Record<string, unknown>>> = {};
for (const table of TABLES) {
  tables[table] = reader.prepare(`SELECT * FROM ${table}`).all() as Array<Record<string, unknown>>;
}
reader.close();

const scratch = realpathSync(workspaces);
const local = (text: string) => text.split(scratch).join("/scratch");
writeFileSync(rowsOut, `${local(JSON.stringify({ tables }, null, 1))}\n`);
writeFileSync(framesOut, frames.map((frame) => local(JSON.stringify(frame))).join("\n") + "\n");
writeFileSync(
  streamOut,
  streamFrames.map((frame) => local(JSON.stringify(frame))).join("\n") + "\n",
);
console.log(
  `recorded ${Object.values(tables).reduce((sum, rows) => sum + rows.length, 0)} rows, ` +
    `${warm.threads.length} archived threads, ${resolved} of ${warm.projects.length} identities`,
);
