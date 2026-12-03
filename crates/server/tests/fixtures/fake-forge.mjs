// A forge for `own_git_actions.rs`: GitHub's API and Git over HTTPS for `https://127.0.0.1`, and
// an OpenAI-compatible model API on plain HTTP, so upstream's Git actions push, open pull
// requests, check them out and write their messages without reaching GitHub or a paid model.
// Every API request is appended to the log.
//
// - **Git.** `https://127.0.0.1/<owner>/<name>.git` is `git http-backend` on the bare
//   repositories under the git root, so fetches and pushes land there.
// - **GitHub's API.** Pull request lookups by head and by number (GraphQL), the repository,
//   the viewer, and opening a pull request (REST), which adds it to the list the lookups read.
//   A pull request's head commit is its branch's in the bare repository.
// - **The model.** `POST /v1/chat/completions` answers every prompt with one JSON object that
//   holds a commit message, a branch name and a pull request's title and body.
//
// Upstream reaches `https://127.0.0.1` on port 443, which a test cannot listen on, so an HTTP
// proxy tunnels every CONNECT to the API; Node (`NODE_USE_ENV_PROXY=1`) and Git use it through
// `HTTPS_PROXY`.
//
//   node fake-forge.mjs <api port> <proxy port> <model port> <cert.pem> <key.pem> <log> <git root>

import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createServer } from "node:https";
import { connect } from "node:net";

const [, , port, proxyPort, modelPort, certFile, keyFile, logFile, gitRoot] = process.argv;

const log = (entry) => appendFileSync(logFile, `${JSON.stringify(entry)}\n`);

const json = (response, status, body) => {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(body));
};

/** A branch's commit in the bare repository, or a fixed one when it has none. */
const headOf = (owner, name, branch) => {
  try {
    return execFileSync("git", ["-C", `${gitRoot}/${owner}/${name}.git`, "rev-parse", `refs/heads/${branch}`], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return "0".repeat(40);
  }
};

let nextNumber = 20;
const pullRequests = [];
const pullRequest = (owner, name, fields) => {
  const pr = {
    number: fields.number ?? nextNumber++,
    title: fields.title,
    body: fields.body ?? "",
    headRefName: fields.headRefName,
    baseRefName: fields.baseRefName ?? "main",
    state: "OPEN",
    isDraft: fields.isDraft ?? false,
    mergedAt: null,
    closedAt: null,
    updatedAt: "2026-12-02T10:00:00Z",
    isCrossRepository: false,
    headRepository: { name, nameWithOwner: `${owner}/${name}` },
    headRepositoryOwner: { __typename: "Organization", login: owner },
    owner,
    name,
  };
  pr.url = `https://127.0.0.1/${owner}/${name}/pull/${pr.number}`;
  pullRequests.unshift(pr);
  return pr;
};
pullRequest("acme", "demo", { number: 12, title: "Ship it", headRefName: "shipping" });
pullRequest("acme", "demo", { number: 8, title: "Draft work", headRefName: "drafty", isDraft: true });

/** A pull request as GraphQL returns it, with its head read now. */
const node = (pr) => {
  const { owner, name, ...fields } = pr;
  return { ...fields, headRefOid: headOf(owner, name, pr.headRefName) };
};

const graphql = (body) => {
  const { query, variables = {} } = body;
  // `GraphQLResolver.aliased` repeats a query under one alias per lookup, its variables
  // prefixed the same way (`_0_repository: repository(owner: $_0_owner ...)`).
  const data = {};
  for (const [, alias, prefix] of query.matchAll(/(?:(\w+):)?repository\(owner:\$(\w*?)owner name:\$\w*?name\)/g)) {
    const key = alias ?? "repository";
    const at = (field) => variables[`${prefix}${field}`];
    const mine = pullRequests.filter((pr) => pr.owner === at("owner") && pr.name === at("name"));
    if (at("head") !== undefined) {
      const states = at("states");
      data[key] = {
        pullRequests: {
          nodes: mine
            .filter((pr) => pr.headRefName === at("head") && (states == null || states.includes(pr.state)))
            .slice(0, at("first") ?? 100)
            .map(node),
        },
      };
    } else if (at("number") !== undefined) {
      const found = mine.find((pr) => pr.number === at("number"));
      data[key] = { pullRequest: found === undefined ? null : node(found) };
    } else {
      data[key] = null;
    }
  }
  return { data };
};

const repository = (owner, name) => ({
  id: 1,
  name,
  full_name: `${owner}/${name}`,
  owner: { login: owner },
  default_branch: "main",
  html_url: `https://127.0.0.1/${owner}/${name}`,
  clone_url: `https://127.0.0.1/${owner}/${name}.git`,
  ssh_url: `git@127.0.0.1:${owner}/${name}.git`,
  private: false,
  fork: false,
  permissions: { admin: false, push: true, pull: true },
});

/** Git's smart HTTP protocol, through `git http-backend` as CGI. */
const gitBackend = (request, response, path, query) => {
  const env = {
    PATH: process.env.PATH,
    GIT_PROJECT_ROOT: gitRoot,
    GIT_HTTP_EXPORT_ALL: "1",
    // A signed-in user may push.
    REMOTE_USER: "octo",
    REQUEST_METHOD: request.method,
    PATH_INFO: path,
    QUERY_STRING: query,
    CONTENT_TYPE: request.headers["content-type"] ?? "",
    ...(request.headers["content-encoding"] === undefined
      ? {}
      : { HTTP_CONTENT_ENCODING: request.headers["content-encoding"] }),
    ...(request.headers["git-protocol"] === undefined
      ? {}
      : { GIT_PROTOCOL: request.headers["git-protocol"] }),
  };
  const backend = spawn("git", ["http-backend"], { env });
  request.pipe(backend.stdin);
  let head = Buffer.alloc(0);
  let headersDone = false;
  backend.stdout.on("data", (chunk) => {
    if (headersDone) {
      response.write(chunk);
      return;
    }
    head = Buffer.concat([head, chunk]);
    const end = head.indexOf("\r\n\r\n");
    if (end === -1) return;
    headersDone = true;
    let status = 200;
    for (const line of head.subarray(0, end).toString("latin1").split("\r\n")) {
      const colon = line.indexOf(":");
      const field = line.slice(0, colon).trim();
      const value = line.slice(colon + 1).trim();
      if (field.toLowerCase() === "status") status = Number.parseInt(value, 10);
      else response.setHeader(field, value);
    }
    response.writeHead(status);
    response.write(head.subarray(end + 4));
  });
  backend.stdout.on("end", () => response.end());
  backend.stderr.on("data", (chunk) => log({ gitBackend: chunk.toString() }));
};

createServer({ cert: readFileSync(certFile), key: readFileSync(keyFile) }, (request, response) => {
  const url = new URL(request.url, "https://127.0.0.1");
  const git = url.pathname.match(/^\/[^/]+\/[^/]+\.git(\/.*)$/);
  if (git !== null) {
    log({ method: request.method, git: url.pathname + url.search });
    return gitBackend(request, response, url.pathname, url.search.slice(1));
  }
  let text = "";
  request.on("data", (chunk) => (text += chunk));
  request.on("end", () => {
    const body = text.length > 0 ? JSON.parse(text) : null;
    log({ method: request.method, url: request.url, body });
    response.setHeader("x-ratelimit-limit", "5000");
    response.setHeader("x-ratelimit-remaining", "4999");
    if (request.method === "POST" && url.pathname === "/api/graphql") {
      return json(response, 200, graphql(body));
    }
    if (url.pathname === "/api/v3/user") return json(response, 200, { id: 1, login: "octo" });
    const repo = url.pathname.match(/^\/api\/v3\/repos\/([^/]+)\/([^/]+)(\/.*)?$/);
    if (repo !== null) {
      const [, owner, name, rest] = repo;
      if (rest === undefined) return json(response, 200, repository(owner, name));
      if (rest === "/pulls" && request.method === "POST") {
        const pr = pullRequest(owner, name, {
          title: body.title,
          body: body.body,
          headRefName: String(body.head).split(":").at(-1),
          baseRefName: body.base,
          isDraft: body.draft === true,
        });
        return json(response, 201, { number: pr.number, html_url: pr.url, ...node(pr) });
      }
      if (rest.startsWith("/actions/runs")) return json(response, 200, { total_count: 0, workflow_runs: [] });
    }
    return json(response, 404, { message: "Not Found" });
  });
}).listen(Number(port), "127.0.0.1", () => process.stderr.write(`fake forge on ${port}\n`));

createHttpServer((_request, response) => {
  response.writeHead(405);
  response.end();
})
  .on("connect", (request, client, head) => {
    const api = connect(Number(port), "127.0.0.1", () => {
      client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      api.write(head);
      api.pipe(client);
      client.pipe(api);
    });
    api.on("error", () => client.destroy());
    client.on("error", () => api.destroy());
  })
  .listen(Number(proxyPort), "127.0.0.1");

const answer = JSON.stringify({
  subject: "Add the harness change",
  body: "Explains the harness change.",
  branch: "harness-change",
  title: "Add the harness change",
});

createHttpServer((request, response) => {
  let text = "";
  request.on("data", (chunk) => (text += chunk));
  request.on("end", () => {
    const body = text.length > 0 ? JSON.parse(text) : null;
    log({ model: request.url, prompt: body?.messages?.[0]?.content ?? null });
    if (request.method === "POST" && request.url === "/v1/chat/completions") {
      return json(response, 200, {
        choices: [{ finish_reason: "stop", message: { role: "assistant", content: answer } }],
      });
    }
    if (request.url === "/v1/models") return json(response, 200, { data: [{ id: "fake-model" }] });
    return json(response, 404, { error: { message: "Not Found" } });
  });
}).listen(Number(modelPort), "127.0.0.1");
