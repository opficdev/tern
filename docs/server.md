# Server

tern grows its own server in Rust, in `crates/server`, and becomes independent of T3 Code over time. This page holds the direction, the model that gets there, and what each step must show before it counts as done. The direction is tentative: change this page when it changes.

## Direction

- The upstream server (`upstream/apps/server`) is about 350k lines without tests. There is no big-bang rewrite.
- The Rust server sits in front of the upstream Node server and forwards every request it does not handle yet. Features move to Rust one at a time, and the client keeps working after every step.
- The end state: orchestration, storage, Git, terminals, the device hub, Codex (its app-server JSON-RPC) and other agents (ACP, for example through the `agent-client-protocol` crate) run in Rust. Only Claude stays behind a thin Node bridge around the official `@anthropic-ai/claude-agent-sdk`, because that SDK is the supported way to drive Claude Code.

## The proxy model

`tern-server` listens on one port and is given the upstream server's address:

```sh
tern-server --listen 127.0.0.1:3780 --upstream http://127.0.0.1:3773
```

- **HTTP is forwarded as it is.** Method, path, query, headers and body go upstream unchanged and stream in both directions, so pairing, `/.well-known/t3/environment`, assets, uploads, OAuth and server-sent streams behave as on the upstream port. `Host` is kept, so links the upstream builds name the proxy. The client's address is appended to `X-Forwarded-For`, which upstream trusts from a loopback peer, so session listings still show the real client.
- **WebSocket upgrades are forwarded too.** Upstream answers the upgrade, so it still authenticates the socket and refuses an old orchestration protocol with 426. Every socket except `/ws` is then a byte tunnel.
- **`/ws` is read message by message.** It carries Effect RPC messages (`Request`, `Ack`, `Interrupt`, `Ping`, `Eof` from the client; `Chunk`, `Exit`, `Pong` from the server; see `crates/protocol/src/rpc.rs`). The proxy reads each request's `tag` and looks it up in the route table in `crates/server/src/routes.rs`. A forwarded request goes upstream with its text unchanged; a request served in Rust never reaches upstream, and its answer uses the client's request id. Per-message compression is not offered on `/ws`, so the proxy can read the messages.
- **Logging.** With `RUST_LOG=tern_server=debug`, the proxy logs each RPC's method, request id, route and how long it took.
- **Bind to loopback.** Upstream closes connections from outside the private network itself. The proxy does not port that check yet, so it listens on loopback unless told otherwise.
- **Upstream's base folder.** `--base-dir` names it (default `$T3CODE_HOME`, else `~/.t3`). Some answers depend on upstream's own folders: file reads refuse its databases and secrets, and host resources measure the disk where it keeps its data. Rust answers those methods only while the runtime file in that folder (`userdata/server-runtime.json`, or `dev/` in development) names the port the proxy forwards to; otherwise they go upstream.

### The route table

Every method not in the table is forwarded. A method served in Rust has a row naming its handler and the scope upstream requires for it (`RPC_REQUIRED_SCOPES` in `upstream/apps/server/src/auth/RpcAuthorization.ts`). Flipping a method back to upstream is changing its row to `Route::Forward`.

### Auth, pairing and the session token

- The proxy keeps no credentials of its own and issues none. Pairing links, `/oauth/token`, browser session cookies, bearer tokens, DPoP proofs and WebSocket tickets all pass through to upstream, which issues and checks them as before. tern stores the session token upstream issued, as it does today.
- Upstream authorizes every forwarded RPC. A socket's authentication does not authorize every method on it, so a method served in Rust checks its scope too. The proxy asks upstream which scopes the socket's session holds (`GET /api/auth/session` with the credential the upgrade carried), once per socket and only when the socket first calls a Rust method.
- When the proxy cannot learn the scopes, or the session lacks the method's scope, it forwards the request, and upstream answers or refuses it. That is the case for a socket opened with a one-time `wsTicket` or a DPoP proof, which the proxy cannot replay. Forwarding is always correct while upstream is there, so Rust answers only what it knows it may.
- A pairing link `t3 pair` prints names the upstream's address. To pair through the proxy, use the proxy's address with the same code.

## Order of the move

Each step moves a group of methods whose state Rust can own without sharing it with upstream. Two servers never write the same state.

1. **The proxy and `server.probe`.** `server.probe` takes nothing, reads nothing and answers the server time, so it is the smallest RPC Rust can answer exactly. It is the one clients use to check that a socket still works, so the Rust answer waits for upstream to answer a `Ping` first: a stalled upstream still fails the probe and the client still replaces the socket.
2. **Stateless reads.** Host resources, filesystem browsing, and project file reads and search. They only read the disk, and file search is one of the hottest paths, so it gains the most from Rust. Each takes its folder as `cwd`, so no upstream state is read. File search runs the same fff core upstream does (`fff-search`, the version upstream's `@ff-labs/fff-node` ships), so ranking matches; Rust keeps its own indexes and rescans one after a `projects.writeFile` upstream completes, as upstream does after its writes. `workspace.listFolders` and `workspace.scanFolders` stay upstream: they read its project and task folder stores.
3. **Terminals.** A terminal is a process with its own output stream and history, and none of it lives in the orchestration database. Every `terminal.*` method moves at once, since one server must own the processes.
4. **Git and VCS.** Reads first (status, refs, diffs), then actions. They call `git` and touch no shared state, but some actions start threads, so those wait for step 6.
5. **The device hub.** A separate subsystem with its own sockets (`/api/devices/ws`), so it moves as a whole.
6. **Auth.** Sessions, pairing, tickets and DPoP move to Rust. The proxy then checks every request itself, scopes included, and opens its upstream sockets with an internal session of its own, so the session lookup above goes away.
7. **Storage and orchestration.** The event store, projections, commands and subscriptions. Rust owns the database from here. This is the largest step and needs the provider boundary below in place first.
8. **Providers.** Codex through its app-server JSON-RPC and ACP agents in Rust. Claude through the Node bridge, which is then all that is left of Node.

The order can change when tern needs a feature sooner. The rule that two servers never own the same state does not.

## What done means for a step

- The methods it moves answer from Rust, with the same payloads, errors and stream shapes upstream sends. Frames recorded from a real upstream server are the reference (`crates/protocol/tests/fixtures`, recorded, never written by hand).
- Each method checks the same scope upstream does.
- tern and upstream's web client, connected through the proxy, behave as when connected to upstream directly: threads, sending a message (Replay provider only), terminal, file search and settings.
- Tests cover what Rust decides: the route table, the logic of the moved methods, and their answers. Not decoding shapes or upstream's behavior.
- Upstream no longer serves the moved methods' state. Forwarding them again stays a one-row change until the next step is done.
