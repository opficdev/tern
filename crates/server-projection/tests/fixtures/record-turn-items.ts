// Records how a scratch upstream server answers `orchestration.getTurnItem`.
//
// It writes turn items into the server's database, each encoded by
// upstream's own `OrchestrationV2TurnItemJson` codec as its projection
// stores them, then asks the running server for each one and records the
// frames. The rows go to `turn-items.json` and the frames to
// `crates/protocol/tests/fixtures/shadow-turn-items.jsonl`; the shadow tests
// load the same rows and check that Rust answers every frame byte for byte.
//
// No provider runs and no message is sent. Never point it at a live base
// folder. Start a scratch server first, from an upstream checkout at
// `UPSTREAM_REF` with Node 26:
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout, with a session token from
// `node apps/server/src/bin.ts auth session issue --base-dir <scratch>/base --token-only`:
//
//   TERN_TOKEN=<token> HOME=<scratch>/home node <this file> \
//     <checkout> <scratch>/base <port> <rows out> <frames out>

import { realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";

const [checkout, baseDir, portText, rowsOut, framesOut] = process.argv.slice(2);
const token = process.env.TERN_TOKEN;
if (!checkout || !baseDir || !portText || !rowsOut || !framesOut || !token) {
  console.error(
    "usage: TERN_TOKEN=<token> record-turn-items.ts <checkout> <base dir> <port> <rows out> <frames out>",
  );
  process.exit(2);
}

const effect = realpathSync(join(checkout, "packages/contracts/node_modules/effect"));
const Schema = await import(pathToFileURL(join(effect, "dist/Schema.js")).href);
const { OrchestrationV2TurnItemJson } = await import(
  pathToFileURL(join(checkout, "packages/contracts/src/orchestrationV2.ts")).href
);
const decode = Schema.decodeUnknownSync(OrchestrationV2TurnItemJson);
const encode = Schema.encodeSync(Schema.fromJsonString(OrchestrationV2TurnItemJson));

const THREAD = "thread-shadow";
// `MAX_ON_DEMAND_BYTES` less the truncation marker.
const BUDGET = 256 * 1024 - Buffer.byteLength("\n… output truncated for transport", "utf8");
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

function item(id: string, ordinal: number, fields: Record<string, unknown>) {
  return {
    id,
    threadId: THREAD,
    runId: "run-1",
    nodeId: "node-1",
    providerThreadId: "provider-thread-1",
    providerTurnId: "provider-turn-1",
    nativeItemRef: { driver: "codex", nativeId: `call-${ordinal}`, strength: "strong" },
    parentItemId: null,
    ordinal,
    status: "completed",
    title: null,
    startedAt: "2026-12-02T06:00:00.000Z",
    completedAt: "2026-12-02T06:00:01.250Z",
    updatedAt: "2026-12-02T06:00:01.250Z",
    ...fields,
  };
}

const items = [
  item("command-short", 1, {
    type: "command_execution",
    input: "cargo test -p demo",
    output: "running 3 tests\ntest result: ok. 3 passed\n",
    exitCode: 0,
  }),
  // Korean text, three bytes a character, cut in the middle of one.
  item("command-long", 2, {
    type: "command_execution",
    status: "failed",
    title: "Build",
    input: `make ${"target ".repeat(10)}`,
    output: `${"x".repeat(BUDGET - 1)}${"빌드 실패 ".repeat(100)}`,
    exitCode: 2,
    outputIndicatesFailure: true,
  }),
  // A pair cut in half by the UTF-16 budget.
  item("command-surrogate", 3, {
    type: "command_execution",
    input: "cat emoji.txt",
    output: `${"e".repeat(BUDGET - 1)}😀${"tail ".repeat(100)}`,
    monitor: true,
    completionWake: "always",
  }),
  item("command-no-output", 4, {
    type: "command_execution",
    nativeItemRef: null,
    startedAt: null,
    input: "true",
  }),
  item("file-diff", 5, {
    type: "file_change",
    fileName: "src/lib.rs",
    additions: 2,
    deletions: 1,
    diffStr: "@@ -1,2 +1,3 @@\n-fn a() {}\n+fn a() {}\n+fn b() {}\n",
    oldStr: "fn a() {}\n",
    newStr: "fn a() {}\nfn b() {}\n",
    changes: [{ operation: "update", path: "src/lib.rs", fileType: "rust" }],
  }),
  item("file-old-new", 6, {
    type: "file_change",
    status: "failed",
    fileName: "README.md",
    diffStr: "   ",
    oldStr: "# Demo\n",
    newStr: "# Demo app\n",
    changes: [{ operation: "rename", path: "README.md", oldPath: "docs/README.md" }],
  }),
  item("tool-images", 7, {
    type: "dynamic_tool",
    toolName: "mcp__fs__read_image",
    toolSurface: "browser",
    toolIcon: { _tag: "website", pageUrl: "https://example.com", faviconUrl: "https://example.com/icon.png" },
    toolSource: {
      key: "fs",
      name: "Files",
      kind: "integration",
      icon: { _tag: "native-app", app: { _tag: "app-id", appId: "com.example.Files" } },
    },
    input: { path: "logo.png", options: { scale: 0.5, retries: 3, tags: ["a", "b"] } },
    output: {
      content: [
        { type: "text", text: "Here is the image." },
        { type: "image", mimeType: "image/PNG", data: PNG },
        { type: "image", source: { type: "base64", media_type: "image/webp", data: PNG } },
        { type: "image", mimeType: "image/svg+xml", data: "PHN2Zz4=" },
      ],
    },
  }),
  item("tool-large", 8, {
    type: "dynamic_tool",
    toolName: "mcp__search__grep",
    input: { pattern: "fn ", matches: Array.from({ length: 7_000 }, (_, n) => `src/file-${n}.rs:${n}: fn item_${n}() {}`) },
    output: [
      { type: "text", text: "모든 결과 ".repeat(20_000) },
      { type: "image", mimeType: "image/jpeg", data: PNG },
    ],
  }),
  item("tool-app", 9, {
    type: "dynamic_tool",
    toolName: "weather.forecast",
    input: { city: "Seoul" },
    output: {
      result: { content: [{ type: "image", mimeType: "image/png", data: PNG }], structuredContent: { high: 3 } },
      t3McpApp: {
        attachmentId: "app-1",
        server: "weather",
        tool: "forecast",
        resourceUri: "ui://weather/forecast",
        csp: { connectDomains: ["https://api.example.com", "javascript:alert(1)"], frameDomains: [] },
        permissions: { geolocation: {}, camera: true },
        prefersBorder: false,
      },
    },
    outputOmitted: true,
  }),
  item("tool-null-input", 10, {
    type: "dynamic_tool",
    toolName: null,
    viewedImagePath: "screens/shot.png",
    input: null,
  }),
  item("reasoning", 11, { type: "reasoning", text: "Thinking.", streaming: false }),
];

const db = new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"));
db.exec("PRAGMA busy_timeout = 5000");
const insert = db.prepare(`
  INSERT OR REPLACE INTO orchestration_v2_projection_turn_items (
    turn_item_id, thread_id, run_id, node_id, provider_thread_id, provider_turn_id,
    parent_item_id, ordinal, type, status, updated_at, payload_json
  ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
const rows = items.map((fields) => {
  const payload = encode(decode(fields));
  const stored = JSON.parse(payload);
  insert.run(
    stored.id,
    stored.threadId,
    stored.runId,
    stored.nodeId,
    stored.providerThreadId,
    stored.providerTurnId,
    stored.parentItemId,
    stored.ordinal,
    stored.type,
    stored.status,
    stored.updatedAt,
    payload,
  );
  return { threadId: stored.threadId, itemId: stored.id, type: stored.type, payload };
});
db.close();
writeFileSync(rowsOut, `${JSON.stringify(rows, null, 1)}\n`);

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
  const messages = [JSON.parse(frame)].flat();
  for (const message of messages) {
    if (message._tag === "Exit") waiting.get(message.requestId)?.(frame);
  }
};

const frames: Array<{ dir: string; frame: string }> = [];
let next = 0;
async function call(payload: unknown) {
  const id = String(++next);
  const request = JSON.stringify({
    _tag: "Request",
    id,
    tag: "orchestration.getTurnItem",
    payload,
    headers: [],
  });
  const answered = new Promise<string>((resolve) => waiting.set(id, resolve));
  socket.send(request);
  frames.push({ dir: "client", frame: request });
  frames.push({ dir: "server", frame: await answered });
}

for (const row of rows) await call({ threadId: row.threadId, itemId: row.itemId });
await call({ threadId: THREAD, itemId: "no-such-item" });
await call({ threadId: ` ${THREAD} `, itemId: "command-short", revision: "r1" });
await call({ threadId: THREAD });
socket.close();

writeFileSync(framesOut, frames.map((frame) => JSON.stringify(frame)).join("\n") + "\n");
console.log(`recorded ${rows.length} rows and ${frames.length / 2} calls`);
