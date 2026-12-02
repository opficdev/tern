// Records how a scratch upstream server answers `orchestration.searchThreads`.
//
// It makes projects and threads through the server's own commands, records the user's picks
// with `thread.visit` as the palette does, then writes the messages, runs and turn items search
// reads straight into the server's database, each payload encoded by upstream's own codecs and
// each message's `search_text` written as upstream's projection writes it, and asks the running
// server a list of searches. The projection tables go to `search-rows.json` and the frames to
// `crates/protocol/tests/fixtures/shadow-search.jsonl`, each request with the time it was sent
// (`at`), since ranking weighs recency. Then it drops the search index, as on an SQLite without
// FTS5 trigrams, and records the same searches again, which upstream then answers by scanning
// the newest messages, to `shadow-search-scan.jsonl` beside it. The search tests load the same
// rows and check that Rust answers each frame byte for byte.
//
// No provider runs and no message is sent. Never point it at a live base folder. Start a
// scratch server first, from an upstream checkout at `UPSTREAM_REF` with Node 26 and `HOME` set
// to a scratch folder:
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout, with a session token from
// `node apps/server/src/bin.ts auth session issue --base-dir <scratch>/base --token-only`:
//
//   TERN_TOKEN=<token> HOME=<scratch>/home node <this file> \
//     <checkout> <scratch>/base <port> <scratch>/workspaces <rows out> <frames out> \
//     <scan frames out>
//
// The base folder has no search index afterwards, so record into a new one each time.

import { mkdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";

const [checkout, baseDir, portText, workspaces, rowsOut, framesOut, scanOut] =
  process.argv.slice(2);
const token = process.env.TERN_TOKEN;
if (!checkout || !baseDir || !portText || !workspaces || !rowsOut || !framesOut || !scanOut || !token) {
  console.error(
    "usage: TERN_TOKEN=<token> record-search.ts <checkout> <base dir> <port> <workspaces> <rows out> <frames out> <scan frames out>",
  );
  process.exit(2);
}

const effect = realpathSync(join(checkout, "packages/contracts/node_modules/effect"));
const Schema = await import(pathToFileURL(join(effect, "dist/Schema.js")).href);
const contracts = await import(
  pathToFileURL(join(checkout, "packages/contracts/src/orchestrationV2.ts")).href
);
const { readableSearchText } = await import(
  pathToFileURL(join(checkout, "apps/server/src/orchestration-v2/messageSearchIndex.ts")).href
);
const codec = (schema: unknown) => {
  const decode = Schema.decodeUnknownSync(schema);
  const encode = Schema.encodeSync(Schema.fromJsonString(schema));
  return (value: unknown) => encode(decode(value)) as string;
};
const messageJson = codec(contracts.OrchestrationV2ConversationMessageJson);
const runJson = codec(contracts.OrchestrationV2RunJson);
const turnItemJson = codec(contracts.OrchestrationV2TurnItemJson);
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
socket.onmessage = (event) => {
  const frame = String(event.data);
  for (const message of [JSON.parse(frame)].flat()) {
    if (message._tag === "Exit") waiting.get(message.requestId)?.(frame);
  }
};
let next = 0;
async function send(tag: string, payload: unknown) {
  const id = String(++next);
  const request = JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] });
  const answered = new Promise<string>((resolve) => waiting.set(id, resolve));
  const at = Date.now();
  socket.send(request);
  return { request, at, exit: await answered };
}
async function call(tag: string, payload: unknown) {
  const { exit } = await send(tag, payload);
  if (JSON.parse(exit).exit?._tag !== "Success") throw new Error(`${tag} failed: ${exit.slice(0, 600)}`);
}
let commands = 0;
const commandId = () => `rec-${++commands}`;
const dispatch = (command: Record<string, unknown>) =>
  call("orchestration.dispatchCommand", { commandId: commandId(), ...command });
const mutate = (mutation: Record<string, unknown>) =>
  call("projects.mutate", { commandId: commandId(), ...mutation });

// ---- Projects and threads ----

rmSync(workspaces, { recursive: true, force: true });
mkdirSync(workspaces, { recursive: true });
function folder(name: string) {
  const root = join(workspaces, name);
  mkdirSync(root, { recursive: true });
  return realpathSync(root);
}
await mutate({ type: "project.create", projectId: "p-app", title: "App", workspaceRoot: folder("app") });
await mutate({ type: "project.create", projectId: "p-docs", title: "Docs", workspaceRoot: folder("docs") });
await mutate({ type: "project.create", projectId: "p-ko", title: "한국어 프로젝트", workspaceRoot: folder("ko") });
await mutate({ type: "project.create", projectId: "p-gone", title: "Gone", workspaceRoot: folder("gone") });

const model = { instanceId: "codex", model: "gpt-5.5" };
async function thread(id: string, projectId: string, title = id) {
  await dispatch({
    type: "thread.create",
    threadId: id,
    projectId,
    title,
    createdBy: "user",
    creationSource: "web",
    modelSelection: model,
    runtimeMode: "full-access",
    interactionMode: "default",
    branch: null,
    worktreePath: null,
  });
}
const THREADS: Array<[string, string]> = [
  ["t-sidebar", "p-app"],
  ["t-parser", "p-app"],
  ["t-cafe", "p-docs"],
  ["t-ko", "p-ko"],
  ["t-ja", "p-ko"],
  ["t-mixed", "p-app"],
  ["t-picked", "p-docs"],
  ["t-busy", "p-app"],
  ["t-quiet", "p-app"],
  ["t-links", "p-docs"],
  ["t-long", "p-docs"],
  ["t-runs", "p-app"],
  ["t-archived", "p-app"],
  ["t-settled", "p-docs"],
  ["t-deleted", "p-app"],
  ["t-subagent", "p-app"],
  ["t-side", "p-app"],
  ["t-gone", "p-gone"],
];
for (const [id, projectId] of THREADS) await thread(id, projectId);
await dispatch({ type: "thread.archive", threadId: "t-archived" });
await dispatch({ type: "thread.settle", threadId: "t-settled" });
await dispatch({ type: "thread.delete", threadId: "t-deleted" });
// Picks, as the palette records them when a search result is opened.
const hour = 60 * 60 * 1000;
const visit = (threadId: string, ago: number, searchQuery?: string) =>
  dispatch({
    type: "thread.visit",
    threadId,
    visitedAt: new Date(Date.now() - ago).toISOString(),
    opened: true,
    ...(searchQuery === undefined ? {} : { searchQuery }),
  });
await visit("t-picked", 30 * hour, "sideb");
await visit("t-picked", 2 * hour, "sidebar");
await visit("t-busy", 20 * hour);
await visit("t-busy", 3 * hour);
await visit("t-quiet", 25 * 24 * hour, "sidebar");

// ---- Rows written straight into the projection ----

const db = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"));
db.exec("PRAGMA busy_timeout = 5000");
db.exec("BEGIN IMMEDIATE");
function editThread(id: string, edit: (payload: Record<string, any>) => void) {
  const row = db
    .prepare("SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?")
    .get(id) as { payload_json: string };
  const payload = JSON.parse(row.payload_json);
  edit(payload);
  checkThread(payload);
  db.prepare("UPDATE orchestration_v2_projection_threads SET payload_json = ? WHERE thread_id = ?").run(
    JSON.stringify(payload),
    id,
  );
}
editThread("t-subagent", (payload) => {
  payload.lineage = { ...payload.lineage, relationshipToParent: "subagent", parentThreadId: "t-sidebar" };
});
editThread("t-side", (payload) => {
  payload.lineage = { ...payload.lineage, sideChat: true, parentThreadId: "t-sidebar" };
});
db.prepare("UPDATE projection_projects SET deleted_at = ? WHERE project_id = 'p-gone'").run(
  "2026-12-01T12:00:00.000Z",
);

// Messages from late November, one a minute per thread, so recency and order are fixed.
const time = (day: number, minute: number) =>
  new Date(Date.UTC(2026, 10, day, 9, minute, 0, 250)).toISOString();
let ordinal = 0;
function message(
  threadId: string,
  role: "user" | "assistant" | "system",
  text: string,
  options: {
    id?: string;
    day?: number;
    createdBy?: "user" | "agent" | "system";
    streaming?: boolean;
    runId?: string | null;
  } = {},
) {
  const id = options.id ?? `m-${threadId}-${++ordinal}`;
  const at = time(options.day ?? 20, ordinal % 60);
  const payload = messageJson({
    id,
    threadId,
    runId: options.runId ?? null,
    nodeId: null,
    role,
    text,
    attachments: [],
    streaming: options.streaming ?? false,
    createdAt: at,
    updatedAt: at,
    createdBy: options.createdBy ?? (role === "user" ? "user" : "agent"),
    creationSource: "web",
  });
  db.prepare(
    `INSERT INTO orchestration_v2_projection_messages
       (message_id, thread_id, run_id, node_id, role, streaming, created_at, updated_at, payload_json, search_text)
     VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?, ?)`,
  ).run(id, threadId, options.runId ?? null, role, options.streaming ? 1 : 0, at, at, payload, readableSearchText(text));
  return id;
}
function run(id: string, threadId: string, status: string, userMessageId: string, started: boolean) {
  db.prepare(
    `INSERT INTO orchestration_v2_projection_runs
       (run_id, thread_id, ordinal, provider, provider_thread_id, status, requested_at, completed_at, payload_json)
     VALUES (?, ?, ?, 'codex', NULL, ?, ?, ?, ?)`,
  ).run(
    id,
    threadId,
    ++ordinal,
    status,
    time(21, 0),
    time(21, 5),
    runJson({
      id,
      threadId,
      ordinal,
      providerInstanceId: "codex",
      modelSelection: model,
      providerThreadId: null,
      userMessageId,
      rootNodeId: null,
      activeAttemptId: null,
      status,
      requestedAt: time(21, 0),
      startedAt: started ? time(21, 1) : null,
      completedAt: time(21, 5),
      checkpointId: null,
      contextHandoffId: null,
    }),
  );
}
function userItem(threadId: string, runId: string, messageId: string, text: string, inputIntent: string) {
  const id = `item-${messageId}`;
  db.prepare(
    `INSERT INTO orchestration_v2_projection_turn_items
       (turn_item_id, thread_id, run_id, ordinal, type, status, updated_at, payload_json)
     VALUES (?, ?, ?, ?, 'user_message', 'completed', ?, ?)`,
  ).run(
    id,
    threadId,
    runId,
    ++ordinal,
    time(21, 2),
    turnItemJson({
      id,
      threadId,
      runId,
      nodeId: null,
      providerThreadId: null,
      providerTurnId: null,
      nativeItemRef: null,
      parentItemId: null,
      ordinal,
      status: "completed",
      title: null,
      startedAt: null,
      completedAt: null,
      updatedAt: time(21, 2),
      createdBy: "user",
      creationSource: "web",
      type: "user_message",
      messageId,
      inputIntent,
      text,
      attachments: [],
    }),
  );
}

message("t-sidebar", "user", "Fix the sidebar scroll bug in SidebarView.tsx", { day: 28 });
message("t-sidebar", "assistant", "The sidebar scroll jumps because `scrollTop` resets on every render. I fixed SidebarView.tsx and the sidebar now keeps its place.", { day: 28 });
message("t-sidebar", "user", "Also the side bar width: fix sidebar width on narrow windows", { day: 28 });
message("t-parser", "user", "We should refactor the JSONSchema parser; see parser.tsx and index.ts", { day: 18 });
message("t-parser", "assistant", "Refactored the parser. Commit 7cafe52bb8 splits JSONSchema parsing out of parser.tsx.", { day: 18 });
message("t-cafe", "user", "Café open late? The cafeteria is closed. CAFÉ OPEN on weekends.", { day: 10 });
message("t-cafe", "assistant", "école and école, naïve vs naive: accents fold when you search.", { day: 10 });
message("t-ko", "user", "사이드바 스크롤이 깨졌습니다. 사이드바를 고쳐 주세요.", { day: 25 });
message("t-ko", "assistant", "사이드바 스크롤을 고쳤습니다. 한국어 검색도 확인했어요: 검색어 한국어 검색", { day: 25 });
message("t-ko", "user", "한글 두 글자 검색: 검색 결과 확인", { day: 25 });
message("t-ja", "user", "日本語のテキストを検索します。検索結果を確認", { day: 15 });
message("t-ja", "assistant", "ภาษาไทยไม่มีช่องว่าง ค้นหาข้อความ and किताब पढ़ो", { day: 15 });
message("t-mixed", "user", "İstanbul trip notes: ISTANBUL istanbul, ΟΔΥΣΣΕΥΣ and σοφός", { day: 12 });
message("t-mixed", "assistant", "emoji 😀 search 👍🏽 thumbs and family 👨‍👩‍👧 here; Julius’s branch, it's fine", { day: 12 });
message("t-mixed", "user", "camelCaseSearchTerm and snake_case_search_term and kebab-case-search-term", { day: 12 });
message("t-picked", "user", "Picked thread: the sidebar scroll again", { day: 5 });
message("t-picked", "assistant", "Looked at the sidebar once more.", { day: 5 });
for (let index = 0; index < 6; index++) {
  message("t-busy", index % 2 ? "assistant" : "user", `Busy thread ${index}: sidebar scroll sidebar render`, { day: 1 });
}
message("t-quiet", "user", "Quiet thread mentions the sidebar scroll once", { day: 1 });
message("t-links", "user", "Read [the `sidebar` docs](https://example.com/a_(b)) and ![shot](x.png) **bold** notes", { day: 22 });
message("t-links", "assistant", "Webhook: https://t3.example/v1/hooks/0123456789abcdef/abc/SECRETtoken_123 sends the sidebar event", { day: 22 });
message("t-links", "user", "See [\\_\\_init\\_\\_.py](file:///w/__init__.py) for the sidebar loader", { day: 22 });
message(
  "t-long",
  "assistant",
  `${"word ".repeat(150)}the needle sits deep inside a long answer about the sidebar ${"tail ".repeat(120)}`,
  { day: 23 },
);
message("t-long", "user", `${"🎉".repeat(20)} celebrate the release 🎉 now`, { day: 23 });
message("t-long", "user", "   lots   of\n\n\twhitespace    between   words   search   term   ", { day: 23 });
// What search leaves out: notices from agents, streaming text, answers inside a question card,
// the attachment placeholder, rolled-back and never-run turns.
message("t-runs", "user", "Agent notice about the sidebar", { createdBy: "agent", day: 21 });
message("t-runs", "assistant", "Streaming sidebar text", { streaming: true, day: 21 });
message("t-runs", "user", "sidebar answer to a question", { id: "async-answer:q1", day: 21 });
message(
  "t-runs",
  "user",
  "Ultrathink:\n[User attached one or more files without additional text. Respond using the conversation context and the attached files.]",
  { day: 21 },
);
const rolledBack = message("t-runs", "user", "Rolled back sidebar prompt", { runId: "run-rolled", day: 21 });
run("run-rolled", "t-runs", "rolled_back", rolledBack, true);
const queued = message("t-runs", "user", "Queued sidebar prompt that never ran", { runId: "run-queued", day: 21 });
run("run-queued", "t-runs", "cancelled", queued, false);
userItem("t-runs", "run-queued", queued, "Queued sidebar prompt that never ran", "queued_turn");
const stopped = message("t-runs", "user", "Stopped sidebar prompt that ran", { runId: "run-stopped", day: 21 });
run("run-stopped", "t-runs", "cancelled", stopped, true);
userItem("t-runs", "run-stopped", stopped, "Stopped sidebar prompt that ran", "turn_start");
const done = message("t-runs", "user", "Finished sidebar prompt", { runId: "run-done", day: 21 });
run("run-done", "t-runs", "completed", done, true);
// Threads search leaves out.
message("t-archived", "user", "Archived sidebar thread", { day: 27 });
message("t-settled", "user", "Settled sidebar thread", { day: 27 });
message("t-deleted", "user", "Deleted sidebar thread", { day: 27 });
message("t-subagent", "assistant", "Subagent sidebar work", { day: 27 });
message("t-side", "user", "Side chat about the sidebar", { day: 27 });
message("t-gone", "user", "Sidebar in a deleted project", { day: 27 });
db.exec("COMMIT");
db.close();

// ---- The frames ----

let frames: Array<{ dir: string; frame: string; at?: number }> = [];
async function record(payload: unknown) {
  const { request, at, exit } = await send("orchestration.searchThreads", payload);
  frames.push({ dir: "client", frame: request, at }, { dir: "server", frame: exit });
}
const QUERIES = [
  "sidebar", "Sidebar", "SIDEBAR", "sideb", "side", "fix sidebar", "\"fix sidebar\"", "“fix sidebar”",
  "sidebar scroll", "\"sidebar scroll\"", "scroll sidebar", "side bar", "sidebarview", "SidebarView.tsx", ".tsx",
  "parser", "json", "schema", "jsonschema", "7cafe", "7cafe52bb8", "cafe", "café", "Café open", "\"cafe open\"",
  "cafeteria", "ecole", "école", "naive", "사이드바", "사이드", "스크롤", "검색", "한국어 검색", "한글", "日本語",
  "検索", "ภาษาไทย", "किताब", "istanbul", "İstanbul", "ΟΔΥΣΣΕΥΣ", "odysseus", "σοφος", "julius's", "it’s",
  "😀 search", "family", "searchterm", "search_term", "case search", "docs", "bold", "shot", "SECRETtoken",
  "withheld", "__init__.py", "init", "needle", "long answer", "celebrate", "release", "whitespace between",
  "search term", "notice", "streaming", "answer", "rolled back", "queued", "stopped sidebar", "finished",
  "archived", "settled", "deleted", "subagent", "side chat", "nothing matches this", "zzzz", "ab", "a b c",
  "fix", "sid", "busy", "quiet", "picked", "x sidebar", "sidebar x", "nvme s", "de sidebar",
];
for (const query of QUERIES) await record({ query });
await record({ query: "sidebar", limit: 3 });
await record({ query: "sidebar", limit: 1 });
await record({ query: "sidebar", limit: 50 });
await record({ query: "sidebar", projectIds: ["p-docs"] });
await record({ query: "sidebar", projectIds: [" p-app ", "p-ko"] });
await record({ query: "sidebar", projectIds: [] });
await record({ query: "  sidebar  " });
await record({ query: "sidebar", titlesOnly: true });
await record({ query: "sidebar", titlesOnly: false, environmentLabel: "Laptop" });
// Payloads upstream refuses, and one Rust leaves to it.
await record({ query: "a" });
await record({ query: "   x   " });
await record({ query: "x".repeat(201) });
await record({ query: "sidebar", limit: 0 });
await record({ query: "sidebar", limit: 51 });
await record({ query: "sidebar", limit: 2.5 });
await record({ query: "sidebar", projectIds: [" "] });
await record({ query: 42 });
await record({ query: "sidebar", olderSettledBefore: "2026-12-01T00:00:00.000Z" });
const indexed = frames;

// Without the index. Upstream checks for it on every search.
const dropper = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"));
dropper.exec("PRAGMA busy_timeout = 5000");
dropper.exec(`
  DROP TRIGGER orchestration_v2_message_search_insert;
  DROP TRIGGER orchestration_v2_message_search_update;
  DROP TRIGGER orchestration_v2_message_search_delete;
  DROP TABLE orchestration_v2_message_search;
`);
dropper.close();
frames = [];
for (const query of QUERIES) await record({ query });
await record({ query: "sidebar", limit: 2 });
await record({ query: "sidebar", projectIds: ["p-docs"] });
const scanned = frames;
socket.close();

// ---- The rows ----

const TABLES = [
  "projection_projects",
  "orchestration_v2_projection_threads",
  "orchestration_v2_projection_runs",
  "orchestration_v2_projection_turn_items",
  "orchestration_v2_projection_messages",
];
const reader = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"), { readOnly: true });
const tables: Record<string, Array<Record<string, unknown>>> = {};
for (const table of TABLES) {
  // Search reads messages by rowid, so they keep theirs.
  tables[table] = reader
    .prepare(`SELECT ${table.endsWith("_messages") ? "rowid, " : ""}* FROM ${table} ORDER BY rowid`)
    .all() as Array<Record<string, unknown>>;
}
reader.close();

const scratch = realpathSync(workspaces);
const local = (text: string) => text.split(scratch).join("/scratch");
writeFileSync(rowsOut, `${local(JSON.stringify({ tables }, null, 1))}\n`);
const lines = (frames: Array<unknown>) => frames.map((frame) => local(JSON.stringify(frame))).join("\n") + "\n";
writeFileSync(framesOut, lines(indexed));
writeFileSync(scanOut, lines(scanned));
console.log(
  `recorded ${Object.values(tables).reduce((sum, rows) => sum + rows.length, 0)} rows, ` +
    `${indexed.length / 2} searches with the index and ${scanned.length / 2} without`,
);
