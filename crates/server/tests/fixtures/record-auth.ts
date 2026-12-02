// Records `auth.json`: credentials a scratch upstream server issued, how that
// server answered a `/ws` upgrade with each, its signing key and its
// `auth_sessions` rows. The auth tests check that Rust decides every upgrade
// as upstream did.
//
// Never point it at a live base folder: the fixture holds the folder's
// signing key. Start a scratch server first, from an upstream checkout at
// `UPSTREAM_REF` with Node 26:
//
//   HOME=<scratch>/home node apps/server/src/bin.ts serve \
//     --base-dir <scratch>/base --host 127.0.0.1 --port <port>
//
// then, from the same checkout (it takes about six minutes, since it waits for
// a session and a ticket to expire):
//
//   HOME=<scratch>/home node <this file> <checkout> <scratch>/base <port> <out>
//
// It prints no credential.

import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as sleep } from "node:timers/promises";

const [checkout, baseDir, portText, out] = process.argv.slice(2);
if (!checkout || !baseDir || !portText || !out) {
  console.error("usage: record-auth.ts <upstream checkout> <base dir> <port> <out>");
  process.exit(2);
}
const port = Number(portText);
const host = `127.0.0.1:${port}`;
const origin = `http://${host}`;
const { makeDpopKey } = await import(join(checkout, "apps/server/src/auth/dpop.testkit.ts"));

type Answer = { status: number; body?: unknown };
type Case = {
  name: string;
  path: string;
  headers: Record<string, string>;
  /** When the upgrade was sent, in epoch milliseconds. */
  at: number;
  upstream: Answer;
};

function run(args: string[]): string {
  return execFileSync(process.execPath, ["apps/server/src/bin.ts", "auth", ...args], {
    cwd: checkout,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  });
}

function cli(args: string[]): any {
  const output = run([...args, "--base-dir", baseDir, "--json"]);
  return JSON.parse(output.slice(output.indexOf("{")));
}

function issueSession(...flags: string[]): { sessionId: string; token: string } {
  const issued = cli(["session", "issue", ...flags]);
  return { sessionId: issued.sessionId, token: issued.token };
}

async function post(path: string, headers: Record<string, string>, body?: string) {
  const response = await fetch(`${origin}${path}`, {
    method: "POST",
    headers: { ...headers, ...(body ? { "content-type": "application/x-www-form-urlencoded" } : {}) },
    ...(body ? { body } : {}),
  });
  if (!response.ok) throw new Error(`POST ${path} answered ${response.status}`);
  return response.json() as Promise<any>;
}

const epochSeconds = () => Math.floor(Date.now() / 1000);

/** Sends a `/ws` upgrade and reports upstream's answer, leaving out the trace id. */
function upgrade(path: string, headers: Record<string, string>): Promise<Answer> {
  return new Promise((resolve, reject) => {
    const sent = request({
      // A fresh connection each time: a kept-alive one can close under the next upgrade.
      agent: false,
      host: "127.0.0.1",
      port,
      path,
      headers: {
        host,
        connection: "Upgrade",
        upgrade: "websocket",
        "sec-websocket-version": "13",
        "sec-websocket-key": randomBytes(16).toString("base64"),
        ...headers,
      },
    });
    sent.on("upgrade", (response, socket) => {
      socket.destroy();
      resolve({ status: response.statusCode ?? 0 });
    });
    sent.on("response", (response) => {
      let text = "";
      response.on("data", (chunk) => (text += chunk));
      response.on("end", () => {
        let body: any;
        try {
          body = JSON.parse(text);
          delete body.traceId;
        } catch {
          body = text;
        }
        resolve({ status: response.statusCode ?? 0, body });
      });
    });
    sent.on("error", reject);
    sent.end();
  });
}

const cases: Case[] = [];
async function record(name: string, query: string, headers: Record<string, string> = {}) {
  const path = `/ws?orchestrationProtocol=2${query}`;
  const at = Date.now();
  const upstream = await upgrade(path, headers);
  cases.push({ name, path, headers: { host, ...headers }, at, upstream });
  console.log(`${name}: ${upstream.status}`);
}
const bearer = (token: string) => ({ authorization: `Bearer ${token}` });
const tampered = (token: string) =>
  token.slice(0, -2) + (token.at(-2) === "A" ? "B" : "A") + token.at(-1);

const startedAt = new Date().toISOString();

// Sessions.
const standard = issueSession("--label", "standard");
const readOnly = issueSession("--label", "read-only", "--scope", "orchestration:read");
const shortLived = issueSession("--label", "short-lived", "--ttl", "1m");
const shortLivedAt = Date.now();
const revoked = issueSession("--label", "revoked");
const mcp = issueSession("--label", "mcp", "--subject", "mcp-client");

// Tickets.
const ticket = async (token: string, use = "") =>
  (await post(`/api/auth/websocket-ticket${use}`, bearer(token))).ticket as string;
const rpcTicket = await ticket(standard.token);
const mediaTicket = await ticket(standard.token, "/media");
const shortLivedTicket = await ticket(shortLived.token);
const revokedTicket = await ticket(revoked.token);
const expiringTicket = await ticket(standard.token);
const expiringTicketAt = Date.now();

// A DPoP-bound session from a pairing credential, and a ticket bound to its key.
const key = makeDpopKey();
const otherKey = makeDpopKey();
const pairing = cli(["pairing", "create", "--label", "dpop"]);
const exchanged = await post(
  "/oauth/token",
  {
    dpop: key.sign({ method: "POST", url: `${origin}/oauth/token`, token: "", iat: epochSeconds() }),
  },
  new URLSearchParams({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: pairing.credential,
    subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
  }).toString(),
);
if (exchanged.token_type !== "DPoP") throw new Error("the exchange issued no DPoP token");
const dpopToken: string = exchanged.access_token;
// Only a ticket for the `rpc` route is bound to the session's key.
const dpopTicketFor = async (route: string) =>
  (
    await post(route, {
      authorization: `DPoP ${dpopToken}`,
      dpop: key.sign({ method: "POST", url: `${origin}${route}`, token: dpopToken, iat: epochSeconds() }),
    })
  ).ticket as string;
const dpopTicket = await dpopTicketFor("/api/auth/websocket-ticket/rpc");
const unboundDpopTicket = await dpopTicketFor("/api/auth/websocket-ticket");

// Through the running server, which closes the session's sockets.
run(["session", "revoke", "--base-dir", baseDir, revoked.sessionId]);

// Session tokens.
await record("bearer", "", bearer(standard.token));
await record("bearer, lower-case scheme", "", { authorization: `bearer ${standard.token}` });
await record("bearer, a third part", "", bearer(`${standard.token}.extra`));
await record("bearer, a stray DPoP header", "", { ...bearer(standard.token), dpop: "proof" });
await record("bearer, fewer scopes", "", bearer(readOnly.token));
await record("bearer, bad signature", "", bearer(tampered(standard.token)));
await record("bearer, revoked", "", bearer(revoked.token));
await record("bearer, MCP client", "", bearer(mcp.token));
await record("bearer, a ticket", "", bearer(rpcTicket));
await record("DPoP scheme, unbound token", "", { authorization: `DPoP ${standard.token}` });
await record("no credential", "");
await record("empty bearer", "", { authorization: "Bearer " });

// Tickets.
await record("ticket", `&wsTicket=${rpcTicket}`);
await record("ticket, used again", `&wsTicket=${rpcTicket}`);
await record("ticket before a bearer", `&wsTicket=${rpcTicket}`, bearer(readOnly.token));
await record("blank ticket, then a bearer", "&wsTicket=%20%20", bearer(readOnly.token));
await record("ticket, bad signature", `&wsTicket=${tampered(rpcTicket)}`);
await record("ticket, for media", `&wsTicket=${mediaTicket}`);
await record("ticket, revoked session", `&wsTicket=${revokedTicket}`);
await record("ticket, a session token", `&wsTicket=${standard.token}`);

// DPoP.
const wsUrl = `${origin}/ws`;
const proof = (token: string, change: Partial<{ method: string; url: string; iat: number }> = {}) =>
  key.sign({ method: "GET", url: wsUrl, token, iat: epochSeconds(), ...change });
const dpopHeaders = (proofText: string) => ({ authorization: `DPoP ${dpopToken}`, dpop: proofText });
const replayed = proof(dpopToken);
await record("DPoP", "", dpopHeaders(replayed));
await record("DPoP, replayed proof", "", dpopHeaders(replayed));
await record("DPoP, no proof", "", { authorization: `DPoP ${dpopToken}` });
await record("DPoP token as a bearer", "", { ...bearer(dpopToken), dpop: proof(dpopToken) });
await record("DPoP, proof for another URL", "", dpopHeaders(proof(dpopToken, { url: `${origin}/api` })));
await record("DPoP, proof for another method", "", dpopHeaders(proof(dpopToken, { method: "POST" })));
await record("DPoP, proof for another token", "", dpopHeaders(proof(standard.token)));
await record("DPoP, proof from another key", "", dpopHeaders(
  otherKey.sign({ method: "GET", url: wsUrl, token: dpopToken, iat: epochSeconds() }),
));
await record("DPoP, old proof", "", dpopHeaders(proof(dpopToken, { iat: epochSeconds() - 600 })));
await record("DPoP, bad proof signature", "", dpopHeaders(tampered(proof(dpopToken))));
await record("DPoP, malformed proof", "", dpopHeaders("not-a-proof"));
await record("DPoP ticket, proof in the query", `&wsTicket=${dpopTicket}&dpop=${proof(dpopTicket)}`);
await record("DPoP ticket, proof in a header", `&wsTicket=${dpopTicket}`, { dpop: proof(dpopTicket) });
await record("DPoP ticket, no proof", `&wsTicket=${dpopTicket}`);
await record("DPoP ticket, proof for the token", `&wsTicket=${dpopTicket}&dpop=${proof(dpopToken)}`);
await record("DPoP ticket, proof from another key", `&wsTicket=${dpopTicket}&dpop=${otherKey.sign({
  method: "GET", url: wsUrl, token: dpopTicket, iat: epochSeconds(),
})}`);
await record("DPoP session, unbound ticket", `&wsTicket=${unboundDpopTicket}`);

// Expiry.
await sleep(Math.max(0, shortLivedAt + 61_000 - Date.now()));
await record("bearer, expired", "", bearer(shortLived.token));
await record("ticket, expired session", `&wsTicket=${shortLivedTicket}`);
await sleep(Math.max(0, expiringTicketAt + 301_000 - Date.now()));
await record("ticket, expired", `&wsTicket=${expiringTicket}`);

const stateDir = join(baseDir, "userdata");
const database = new DatabaseSync(join(stateDir, "statev2.sqlite"), { readOnly: true });
const sessions = database
  .prepare("SELECT * FROM auth_sessions WHERE issued_at >= ? ORDER BY issued_at")
  .all(startedAt);
database.close();
const signingKey = readFileSync(join(stateDir, "secrets/server-signing-key.bin")).toString("base64");

writeFileSync(out, `${JSON.stringify({ signingKey, sessions, cases }, null, 2)}\n`);
console.log(`recorded ${cases.length} upgrades and ${sessions.length} sessions`);
