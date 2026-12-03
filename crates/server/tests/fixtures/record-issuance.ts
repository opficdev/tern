// Records `issuance.json`: how a scratch upstream server answered token exchanges
// (`POST /oauth/token`), renewals and WebSocket ticket requests, with the pairing
// link and session rows before and after, and its signing key. The issuance
// tests replay each request against own mode at the same time and check that it
// answers and writes as upstream did.
//
// Never point it at a live base folder: the fixture holds the folder's signing
// key. Start a scratch server first, from an upstream checkout at
// `UPSTREAM_REF` with Node 26:
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout:
//
//   HOME=<scratch>/home node <this file> <checkout> <scratch>/base <port> <out>
//
// Credentials in the answers are replaced with `<token>` or `<ticket>`, beside
// their claims with the session id masked and the times as a lifetime; the
// requests keep theirs, since the replay needs them. It prints no credential.

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";

const [checkout, baseDir, portText, out] = process.argv.slice(2);
if (!checkout || !baseDir || !portText || !out) {
  console.error("usage: record-issuance.ts <upstream checkout> <base dir> <port> <out>");
  process.exit(2);
}
const port = Number(portText);
const origin = `http://127.0.0.1:${port}`;
const { makeDpopKey } = await import(join(checkout, "apps/server/src/auth/dpop.testkit.ts"));

function cli(args: string[]): any {
  const output = execFileSync(
    process.execPath,
    ["apps/server/src/bin.ts", "auth", ...args, "--base-dir", baseDir, "--json"],
    { cwd: checkout, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] },
  );
  return JSON.parse(output.slice(output.indexOf("{")));
}

type Answer = { status: number; headers: Record<string, string>; body: unknown };
type Case = {
  name: string;
  /** `exchange` cases run against `links`; the others against `sessions`. */
  phase: "exchange" | "session";
  method: string;
  path: string;
  headers: Record<string, string>;
  body?: string;
  at: number;
  upstream: Answer;
  claims?: unknown;
};
const cases: Case[] = [];
const issued = new Map<string, string>();

const KEPT_HEADERS = ["cache-control", "pragma", "www-authenticate", "content-type"];

async function send(
  name: string,
  phase: Case["phase"],
  path: string,
  headers: Record<string, string>,
  body?: string,
): Promise<any> {
  const at = Date.now();
  const response = await fetch(`${origin}${path}`, { method: "POST", headers, ...(body ? { body } : {}) });
  const text = await response.text();
  let parsed: any = text;
  try {
    parsed = JSON.parse(text);
  } catch {}
  const kept: Record<string, string> = {};
  for (const header of KEPT_HEADERS) {
    const value = response.headers.get(header);
    if (value !== null) kept[header] = value;
  }
  let recorded = parsed;
  let claims: unknown;
  if (parsed && typeof parsed === "object") {
    recorded = { ...parsed };
    delete recorded.traceId;
    if (typeof recorded.access_token === "string") {
      issued.set(name, recorded.access_token);
      claims = masked(recorded.access_token);
      recorded.access_token = "<token>";
    }
    if (typeof recorded.ticket === "string") {
      claims = masked(recorded.ticket);
      recorded.ticket = "<ticket>";
    }
  }
  cases.push({
    name,
    phase,
    method: "POST",
    path,
    headers,
    ...(body ? { body } : {}),
    at,
    upstream: { status: response.status, headers: kept, body: recorded },
    ...(claims ? { claims } : {}),
  });
  console.log(`${name}: ${response.status}`);
  return parsed;
}

/** A token's claims in their order, with the session id masked and the times as a lifetime. */
function masked(token: string) {
  const claims = JSON.parse(Buffer.from(token.split(".")[0]!, "base64url").toString("utf8"));
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(claims)) {
    out[key] = key === "sid" ? "<sid>" : key === "iat" ? 0 : key === "exp" ? claims.exp - claims.iat : value;
  }
  return out;
}

const FORM = { "content-type": "application/x-www-form-urlencoded" };
const form = (fields: Record<string, string>) => new URLSearchParams(fields).toString();
const exchangeForm = (code: string, extra: Record<string, string> = {}) =>
  form({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: code,
    subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
    ...extra,
  });
const renewForm = (token: string, extra: Record<string, string> = {}) =>
  form({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: token,
    subject_token_type: "urn:ietf:params:oauth:token-type:access_token",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
    ...extra,
  });
const epochSeconds = () => Math.floor(Date.now() / 1000);
const key = makeDpopKey();
const otherKey = makeDpopKey();
const tokenUrl = `${origin}/oauth/token`;
const proof = (signer = key, change: Partial<{ url: string; method: string; token: string }> = {}) =>
  signer.sign({ method: "POST", url: tokenUrl, token: "", iat: epochSeconds(), ...change });

const startedAt = new Date().toISOString();
const pairing = (...flags: string[]) => cli(["pairing", "create", ...flags]).credential as string;
// One code per exchange, made before any is spent.
const tern = pairing("--label", "tern", "--ttl", "2m");
const grouped = pairing();
const scoped = pairing();
const narrow = pairing("--scope", "orchestration:read", "--scope", "terminal:read");
const narrowMiss = pairing("--scope", "orchestration:read");
const dpop = pairing("--label", "phone");
const dpopBadProof = pairing();
const browser = pairing();
const expiring = pairing("--ttl", "1s");
const revokedLink = cli(["pairing", "create"]);
execFileSync(
  process.execPath,
  ["apps/server/src/bin.ts", "auth", "pairing", "revoke", revokedLink.id, "--base-dir", baseDir],
  { cwd: checkout, stdio: "ignore" },
);
const unspent = pairing();
const database = () => new DatabaseSync(join(baseDir, "userdata/statev2.sqlite"), { readOnly: true });
let db = database();
const links = db
  .prepare("SELECT * FROM auth_pairing_links WHERE created_at >= ? ORDER BY created_at")
  .all(startedAt);
db.close();
await sleep(1500);

// As tern pairs: a label, a device type and an OS, no proof.
await send("exchange, as tern pairs", "exchange", "/oauth/token", FORM, exchangeForm(tern, {
  client_label: "tern",
  client_device_type: "desktop",
  client_os: "macOS",
}));
await send("exchange, the code again", "exchange", "/oauth/token", FORM, exchangeForm(tern));
const groupedCode = `${grouped.slice(0, 4)}-${grouped.slice(4, 8)} ${grouped.slice(8)}`.toLowerCase();
await send("exchange, grouped lower-case code", "exchange", "/oauth/token", FORM, exchangeForm(groupedCode));
await send("exchange, unknown code", "exchange", "/oauth/token", FORM, exchangeForm("ZZZZZZZZZZZZ"));
await send("exchange, expired code", "exchange", "/oauth/token", FORM, exchangeForm(expiring));
await send("exchange, revoked code", "exchange", "/oauth/token", FORM, exchangeForm(revokedLink.credential));
await send("exchange, a scope", "exchange", "/oauth/token", FORM, exchangeForm(scoped, {
  scope: "orchestration:read filesystem:read relay:configure",
}));
await send("exchange, an unknown scope", "exchange", "/oauth/token", FORM, exchangeForm(unspent, {
  scope: "nonsense",
}));
await send("exchange, a scope the link lacks", "exchange", "/oauth/token", FORM, exchangeForm(narrowMiss, {
  scope: "terminal:read",
}));
await send("exchange, part of a narrow link", "exchange", "/oauth/token", FORM, exchangeForm(narrow, {
  scope: "terminal:read",
}));
await send("exchange, with a proof", "exchange", "/oauth/token", { ...FORM, dpop: proof() }, exchangeForm(dpop));
await send(
  "exchange, a proof for another URL",
  "exchange",
  "/oauth/token",
  { ...FORM, dpop: proof(key, { url: `${origin}/oauth/other` }) },
  exchangeForm(dpopBadProof),
);
await send("exchange, a browser's metadata", "exchange", "/oauth/token", {
  ...FORM,
  "user-agent":
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
}, exchangeForm(browser));
await send("exchange, no grant type", "exchange", "/oauth/token", FORM, form({
  subject_token: unspent,
  subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
  requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
}));
await send("exchange, a bad device type", "exchange", "/oauth/token", FORM, exchangeForm(unspent, {
  client_device_type: "toaster",
}));
await send("exchange, JSON", "exchange", "/oauth/token", { "content-type": "application/json" }, JSON.stringify({
  grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
  subject_token: unspent,
  subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
  requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
}));

db = database();
const sessions = db
  .prepare("SELECT * FROM auth_sessions WHERE issued_at >= ? ORDER BY issued_at")
  .all(startedAt);
const linksAfter = db
  .prepare("SELECT * FROM auth_pairing_links WHERE created_at >= ? ORDER BY created_at")
  .all(startedAt);
db.close();

// Renewal and tickets, against the sessions above.
const dpopToken = issued.get("exchange, with a proof")!;
const bearerToken = issued.get("exchange, as tern pairs")!;
const renewProof = proof();
await send("renew", "session", "/oauth/token", { ...FORM, dpop: renewProof }, renewForm(dpopToken));
await send("renew, a replayed proof", "session", "/oauth/token", { ...FORM, dpop: renewProof }, renewForm(dpopToken));
await send("renew, no proof", "session", "/oauth/token", FORM, renewForm(dpopToken));
await send("renew, another key", "session", "/oauth/token", { ...FORM, dpop: proof(otherKey) }, renewForm(dpopToken));
await send("renew, a bearer token", "session", "/oauth/token", { ...FORM, dpop: proof() }, renewForm(bearerToken));
await send("renew, a scope", "session", "/oauth/token", { ...FORM, dpop: proof() }, renewForm(dpopToken, {
  scope: "orchestration:read",
}));
const bearer = { authorization: `Bearer ${bearerToken}` };
await send("ticket", "session", "/api/auth/websocket-ticket", bearer);
await send("ticket, for media", "session", "/api/auth/websocket-ticket/media", bearer);
await send("ticket, for rpc", "session", "/api/auth/websocket-ticket/rpc", bearer);
await send("ticket, unknown use", "session", "/api/auth/websocket-ticket/other", bearer);
await send("ticket, no credential", "session", "/api/auth/websocket-ticket", {});
await send("ticket, a bad token", "session", "/api/auth/websocket-ticket", { authorization: "Bearer nope.nope" });
const dpopTicketUrl = `${origin}/api/auth/websocket-ticket/rpc`;
await send("ticket, DPoP for rpc", "session", "/api/auth/websocket-ticket/rpc", {
  authorization: `DPoP ${dpopToken}`,
  dpop: key.sign({ method: "POST", url: dpopTicketUrl, token: dpopToken, iat: epochSeconds() }),
});
await send("ticket, DPoP without a proof", "session", "/api/auth/websocket-ticket/rpc", {
  authorization: `DPoP ${dpopToken}`,
});

const signingKey = readFileSync(join(baseDir, "userdata/secrets/server-signing-key.bin")).toString("base64");
writeFileSync(
  out,
  `${JSON.stringify({ signingKey, links, linksAfter, sessions, cases }, null, 2)}\n`,
);
console.log(`recorded ${cases.length} requests, ${links.length} links and ${sessions.length} sessions`);
