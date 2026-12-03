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
- **Shadow reads.** Some reads answer from upstream's database through a read-only store, while upstream keeps every write. The store opens on the first Rust method that needs it, follows only the upstream the proxy forwards to, and a read forwards whenever it could answer differently from upstream: the file does not match the baseline, a write the client sent is still in flight on the socket, or the handler would write first. The rules are in [Storage and orchestration](server-orchestration.md#what-the-shadow-reader-must-respect).
- **Upstream's base folder.** `--base-dir` names it (default `$T3CODE_HOME`, else `~/.t3`). Some answers depend on upstream's own folders: file reads refuse its databases and secrets, and host resources measure the disk where it keeps its data. Rust answers those methods only while the runtime file in that folder (`userdata/server-runtime.json`, or `dev/` in development) names the port the proxy forwards to; otherwise they go upstream.

### The route table

Every method not in the table is forwarded. A method served in Rust has a row naming its handler and the scope upstream requires for it (`RPC_REQUIRED_SCOPES` in `upstream/apps/server/src/auth/RpcAuthorization.ts`). Flipping a method back to upstream is changing its row to `Route::Forward`.

### Auth, pairing and the session token

- The proxy keeps no credentials of its own and issues none. Pairing links, `/oauth/token`, browser session cookies, bearer tokens, DPoP proofs and WebSocket tickets all pass through to upstream, which issues them and authenticates every upgrade as before. tern stores the session token upstream issued, as it does today.
- Upstream authorizes every forwarded RPC. A socket's authentication does not authorize every method on it, so a method served in Rust checks its scope too, against the scopes the socket's session held when it opened, as upstream does. Once upstream accepts a `/ws` upgrade, the proxy verifies the same credential itself (`crates/server/src/auth`): a bearer token, a WebSocket ticket, or a DPoP token or ticket with its proof, against upstream's signing key and the session's `auth_sessions` row, both read through the read-only store. It does so once per socket, when the socket first calls a Rust method, and judges expiry as of the upgrade.
- The checks are upstream's, and `crates/server/tests/fixtures/auth.json` records how a scratch upstream answered each case. Two things stay with upstream: replay, since upstream records a DPoP proof's `jti` when it accepts it (Rust checks the proof but not whether it was used), and closing a socket whose session is revoked or expires, which upstream does and the proxy passes on.
- When Rust cannot verify, it asks upstream (`GET /api/auth/session`) with the bearer token or cookie the upgrade carried, as it did before step 4: the store does not read upstream's database, the upgrade carried a cookie that may be upstream's session cookie (its name depends on upstream's configuration), or Rust and upstream disagree, as when a session was revoked after the upgrade. A ticket or a DPoP proof cannot be presented again, so then every request on the socket is forwarded. When the session lacks the method's scope, the request is forwarded too, and upstream answers or refuses it. Forwarding is always correct while upstream is there, so Rust answers only what it knows it may. `scopes::VERIFY` turns Rust's verification off and leaves only the lookup.
- A pairing link `t3 pair` prints names the upstream's address. To pair through the proxy, use the proxy's address with the same code.

## How tern runs it

tern starts `tern-server` in front of the server on this Mac and connects through it, so what moved to Rust reaches users. Remote servers are dialed directly.

- **Where it is.** `tern.app` carries `tern-server` beside `tern` in `Contents/MacOS` (`scripts/bundle-macos.sh`). In development it is beside `tern` in cargo's target folder once built (`cargo build -p tern-server`); without it tern connects directly and says so.
- **Which server.** Only the server on this Mac's T3 home, the one tern pairs with on its own: a saved server whose origin is `ws://` on loopback at the port the T3 home's runtime file names, or, while none runs, the port tern's own server took last, else 3773. A server elsewhere, or on another port of this Mac, goes directly. `TERN_SERVER` and `TERN_TOKEN` still name the one server tern dials, and turn the proxy off.
- **How it starts.** Off the UI thread: `tern-server --listen 127.0.0.1:0 --upstream http://127.0.0.1:<port> --base-dir <T3 home> --exit-with-stdin`. Port 0 lets the system pick a free loopback port, so nothing races for it; the proxy prints `tern-server listening on http://127.0.0.1:<port>`, and tern dials that. The backend waits for the route at most 5 s, so a slow start never holds the window.
- **Auth.** The proxy gets addresses only. tern's session token goes as the connection's bearer and passes through to upstream, as above; pairing still talks to upstream's own address. The proxy's output goes to `~/Library/Application Support/tern/tern-server.log` and never holds a token.
- **How it stops.** tern holds the proxy's standard input and closes it when it quits; when tern crashes, the system closes it. Either way the proxy exits. It also checks every 0.5 s that tern still runs, in case another process keeps the pipe open, and logging to a standard error nobody reads any more never stops it. It clears the signal mask it inherits, since a GPUI background thread blocks SIGTERM and SIGINT and a child keeps that mask, so a SIGTERM stops it at once. Measured on 2026-12-02 with debug builds on a scratch HOME, from the signal or the quit request to the proxy's exit: tern quitting 0.18 s (the quit request included), tern killed with SIGTERM 0.011 s or SIGKILL 0.016 s, the proxy sent SIGTERM 0.005 s, and the parent exiting while the pipe stays open 0.46 to 0.49 s. Before, the proxy outlived a killed tern and ignored SIGTERM.
- **Falling back.** When the proxy does not listen within 3 s, or exits on its own, the backend moves to the server's own address at once, and a notice says so once per launch. tern does not restart it until the next launch or until the setting is turned on again.
- **The setting.** Settings, Local server, "Connect through tern-server", on by default. Turning it off stops the proxies and moves each connection to its server's own address; turning it on starts them again.
- **What it costs.** Measured on 2026-12-02 with release builds against a scratch upstream server holding 300 threads in 10 projects, seven launches each: launch to the first synchronized thread list took a median of 332 ms through `tern-server` and 330 ms directly, so starting it adds no visible time. `tern-server` held about 9.4 MB of RSS after the list.
- **The code.** `tern_connections::front` decides and runs the process, GPUI-free and tested. `tern_connections_view::front` gives each followed server's backend its route and says when tern falls back. `tern_backend::Route` dials and moves the connection.

## Order of the move

Each step moves a group of methods whose state Rust can own without sharing it with upstream. Two servers never write the same state.

1. **The proxy and `server.probe`.** `server.probe` takes nothing, reads nothing and answers the server time, so it is the smallest RPC Rust can answer exactly. It is the one clients use to check that a socket still works, so the Rust answer waits for upstream to answer a `Ping` first: a stalled upstream still fails the probe and the client still replaces the socket.
2. **Stateless reads.** Host resources, filesystem browsing, and project file reads and search. They only read the disk, and file search is one of the hottest paths, so it gains the most from Rust. Each takes its folder as `cwd`, so no upstream state is read. File search runs the same fff core upstream does (`fff-search`, the version upstream's `@ff-labs/fff-node` ships), so ranking matches; Rust keeps its own indexes and rescans one after a `projects.writeFile` upstream completes, as upstream does after its writes. `workspace.listFolders` and `workspace.scanFolders` stay upstream: they read its project and task folder stores.
3. **Git ref listing.** `vcs.listRefs` reads a folder's branches with `git` and shares nothing with upstream, so it moves on its own. The rest of Git moves in step 6. Upstream keeps a snapshot of a repository's refs for up to two minutes and drops it after its own fetches and checkouts; Rust keeps none and reads the refs on every call, so a branch made outside T3 Code shows at once. That costs time: on macOS a call takes about 30 ms against about 8 ms from upstream's snapshot, mostly two rounds of starting `git` through the `/usr/bin/git` shim. Rust answers a folder given as an absolute path with no `.t3code/vcs.json` above it, and leaves every Git failure to upstream, which words it.
4. **Auth.** It splits in two (audit in [Storage and orchestration](server-orchestration.md#auth-step-4)). First, Rust verifies the bearer tokens, WebSocket tickets and DPoP proofs upstream issued, reading the signing key and session rows read-only, so the session lookup above is only a fallback and Rust methods also answer on ticket and DPoP sockets (done). Issuing, pairing, revocation and access management move with orchestration: MCP OAuth, T3 Connect, startup pairing and the `t3` CLI all issue sessions, and only the process holding the connections can revoke them. Own mode issues and checks sessions itself, with pairing codes from `tern-server auth pairing create` ([Auth in own mode](server-orchestration.md#auth-in-own-mode)).
5. **Storage and orchestration.** The event store, projections, commands and subscriptions. Rust owns the database from here. The design, the PR order and the baseline are in [Storage and orchestration](server-orchestration.md): shadow reads of upstream's database first, then an own mode on scratch folders (`tern-server --own <dir>`) with the provider bridge (`bridge/`), then one cutover. The shadow reads serve `getTurnItem`, `getArchivedShellSnapshot`, `subscribeShell` and `searchThreads` so far, and own mode serves them from its own database.
6. **Terminals, the rest of Git, and the device hub.** They move with orchestration, in the same cutover, together with the MCP tool server upstream gives agents, because upstream's own services drive the same state these methods serve (see below).
7. **Providers.** Codex through its app-server JSON-RPC and ACP agents in Rust. Claude through the Node bridge, which is then all that is left of Node.
   Usage limits move with them, and the Rust server keeps them current itself: it reads a provider's limits again when one of its windows resets and when the provider's sign-in changes on disk (Claude Code's `oauthAccount` in `.claude.json`), and it never answers a sign-in check from a cache older than that change. Upstream keeps Claude's capabilities probe, sign-in included, for 5 minutes (`CAPABILITIES_PROBE_TTL` in `ClaudeDriver.ts`) unless a refresh asks for `refreshModels`, and it refreshes nothing at a reset, so tern does both from the client until then.

The order can change when tern needs a feature sooner. The rule that two servers never own the same state does not.

### What waits for orchestration

Moving only a method's RPCs would give its state two owners whenever an upstream service drives the same state. These are the ties found in upstream (paths under `upstream/apps/server/src`):

- **Terminals.** A terminal is a process with its own output stream and history, and every `terminal.*` method moves at once, since one server must own the processes. But:
  - Worktree setup and settle scripts run in upstream's terminals (`project/ProjectSetupScriptRunner.ts`, `orchestration-v2/ThreadLaunchService.ts`), and clients attach to them like any other.
  - Storage cleanup keeps a worktree that a running terminal is in (`hasTerminal` in `storageCleanup.ts`), so it would delete one under a terminal it does not know.
  - Auto-settle waits while a terminal runs a program and closes a thread's terminals when it settles (`orchestration-v2/ThreadSettlementService.ts`); deleting a thread closes them and deletes their history (`orchestration-v2/ResourceCleanupService.ts`).
  - Port discovery for previews watches terminal processes (`registerTerminalProcesses` in `preview/PortScanner.ts`).
  - Opening one reads orchestration state: the thread's worktree, which it restores when missing (`makePrepareTerminalLaunch` in `workspace/restoreMissingWorktree.ts`), and a provider instance's environment from the server settings.
- **Git status.** `subscribeVcsStatus`, `subscribeVcsBranch`, `vcs.refreshStatus` and `vcs.refreshBranch` serve one `VcsStatusBroadcaster` (`vcs/VcsStatusBroadcaster.ts`). Upstream refreshes it itself: after a turn (`orchestration-v2/RunFinalizationService.ts`), when it syncs a worktree's branch (`orchestration-v2/WorktreeBranchSync.ts`), from the agents' worktree tools (`mcp/WorktreeMcpService.ts`), after its own Git actions, and through background fetches and its auto-pull policy. Subscribers in Rust would miss every such refresh.
- **Review.** `review.getBranchCommits`, `review.getDiffPreview` and `review.getDiffFileContents` admit a folder only inside upstream's working folder or a known workspace (`review/ReviewService.ts`, `workspace/KnownWorkspaces.ts`), which it reads from its database: project roots and tracked folders, and the threads' worktrees.
- **Git actions.** Some start threads, and the worktree ones run setup scripts in terminals.
- **The device hub.** The agents' device tools (`mcp/toolkits/device/handlers.ts`) open, list, capture and close devices through the same `DeviceService` (`device/DeviceService.ts`) that `device.*` and `subscribeDeviceState` serve, so clients see sessions agents opened; deleting a thread closes its device sessions (`orchestration-v2/ResourceCleanupService.ts`). The service also reads the server settings and upstream's secrets.
- **Auth issuance.** Sessions live in the same database, several upstream services issue them, and revocation reaches only the connections of the process that writes it (see [Auth](server-orchestration.md#auth-step-4)).

## What done means for a step

- The methods it moves answer from Rust, with the same payloads, errors and stream shapes upstream sends. Frames recorded from a real upstream server are the reference (`crates/protocol/tests/fixtures`, recorded, never written by hand).
- Each method checks the same scope upstream does.
- tern and upstream's web client, connected through the proxy, behave as when connected to upstream directly: threads, sending a message (Replay provider only), terminal, file search and settings.
- Tests cover what Rust decides: the route table, the logic of the moved methods, and their answers. Not decoding shapes or upstream's behavior.
- Upstream no longer serves the moved methods' state. Forwarding them again stays a one-row change until the next step is done.
