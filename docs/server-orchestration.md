# Storage and orchestration

This page designs steps 5 and 6 of [the server plan](server.md): how `crates/server` comes to own the database, orchestration, and the services tied to it. It also holds the audit of step 4 (auth) and the baseline later PRs measure against. Upstream paths are under `upstream/apps/server/src` unless they name a package, and refer to the baseline in `UPSTREAM_REF` (`9677111`).

## What moves, and why as one block

The audit in [What waits for orchestration](server.md#what-waits-for-orchestration) found that these share state and must end up behind one owner: orchestration-v2 (event store, projections, commands, shell and thread subscriptions, thread launch, settlement, resource cleanup), `ProjectStore` and `KnownWorkspaces`, storage cleanup, the terminal manager, `VcsStatusBroadcaster` and the Git actions, review, the device hub, and the MCP tool server agents use. Upstream's `orchestration-v2` alone is about 98k lines without tests; with the services above the block is about 250k.

Commands and writes cannot move piece by piece. Every upstream service that reacts to orchestration (settlement, run finalization, pull request reactors, scheduled tasks, the MCP tools) learns of a change from in-process queues fed by its own writes, so a write made by Rust would be invisible to them. The design therefore has three phases:

1. **Shadow reads.** Rust reads upstream's database and serves reads that have no side effects. Upstream keeps every write.
2. **Own mode.** Rust gains the write path, the provider bridge and the rest of the block, but runs it only on scratch base folders (`tern-server --own <dir>`). Users stay on the proxy.
3. **Cutover.** tern starts `tern-server` in own mode on the user's data. Node is left running only the provider bridge.

## What upstream does today

These facts decide the design.

- **One SQLite file.** Everything lives in `<base>/userdata/statev2.sqlite` (`config.ts:150-154`), opened with the built-in `node:sqlite` through `packages/shared/src/nodeSqliteClient.ts`: one writer and four read-only readers (`nodeSqliteClient.ts:355`, `:953-966`). Pragmas are WAL, `synchronous = NORMAL`, `busy_timeout = 5000`, `foreign_keys = ON` and a 128 MB journal size limit (`persistence/Sqlite.ts:72-89`). Besides orchestration, the same file holds auth, scheduled tasks and their webhooks, workflows, pull request and issue tracker state, peer links, task folders, feedback and MCP app context. Settings are a file (`settings.json`), not a table.
- **One owner per base folder.** A running server holds an exclusive transaction on `server-owner.sqlite` (`serverOwnership.ts:172-197`). The `t3` CLI still writes to `statev2.sqlite` directly while a server runs (`persistence/Sqlite.ts:71`, `cli/auth.ts:308`).
- **The migration ledger.** `effect_sql_migrations` records 120 migrations (`persistence/Migrations.ts:135-256`). A database newer than the build only logs a warning (`Migrations.ts:397-414`). Since the V2 foundation (055), 65 migrations have been added and about 26 of them rewrite data. The projections also carry `ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION = 2` (`orchestration-v2/ProjectionStore.ts:949`), written to `orchestration_v2_projection_metadata` with every event commit. A new database records version 1 there until its first event commit (`persistence/Migrations/OrchestrationV2/Foundation.ts:158-171`), and upstream reads the version only in a test harness.
- **Projections are the truth, not the events.** An event, its projection updates and its outbox entries commit in one transaction (`orchestration-v2/EventSink.ts:526-531`). But events older than a day are pruned (`orchestration-v2/ProjectionMaintenance.ts:55`, `:538-564`), purging a thread rewrites its events and edits projection rows without an event (`ProjectionMaintenance.ts:441-520`), and the legacy importer writes projections directly (`orchestration-v2/legacy/LegacyV1ThreadImporter.ts:615-631`). Nobody can rebuild the projections from the event log.
- **Change notification is in-process only.** Subscribers learn of commits from `PubSub`s (`persistence/OrchestrationEventStore.ts:306`, `EventSink.ts:294-309`), replay from the database and then follow the live tail (`orchestration-v2/LiveStreamBudget.ts:333-387`). There is no signal another process could follow: no file, socket or SQLite hook.
- **The subscriptions.** `orchestration.subscribeShell` sends a snapshot, then `project.*` and `thread.*` updates, each with an event sequence; it resumes from `afterSequence` and asks for a new snapshot past the pruned history (`packages/contracts/src/orchestrationV2.ts:2616-2655`, `orchestration-v2/ShellStream.ts:54-80`). A shell update is not an event payload: upstream reads the thread's shell row again for each committed event (`ws.ts`, around `:1290`). The snapshot reads about thirteen projection tables (`ProjectionStore.ts:8545-8987`, `:9528`) and `projection_projects`, then adds each project's repository identity and favicon from an in-memory cache (`project/ProjectEnrichmentService.ts:27-56`). `orchestration.subscribeThread` sends a snapshot and then stored events.

## Baseline

Measured on 2026-12-02 on macOS (Darwin 27.2) with Node 26.13.1 and upstream `9677111`, on a scratch base folder: 20 projects in empty folders and 1,000 idle threads made with `thread.create` (no messages, no provider). Shell timing runs from opening a new socket to the `synchronized` item of `orchestration.subscribeShell` with `requestCompletionMarker`.

| What | Result |
| :-- | --: |
| Start to HTTP answering | 2.5 to 3.4 s |
| Start to the first synchronized shell (1,000 threads) | 3.6 s |
| RSS just after start | 570 to 620 MB |
| RSS after 60 s idle | 490 MB, 4.6% CPU |
| RSS after about 2.5 min idle | 194 MB |
| RSS right after 40 shell snapshots of 1,000 threads | 684 MB |
| Shell, 0 threads (median of 5) | 5.8 ms |
| Shell, 1,000 threads, upstream idle (median of 20, two runs) | 97 and 104 ms (min 93) |
| Shell, 1,000 threads, upstream busy after start (median of 15) | 234 to 474 ms (max 568) |
| Shell snapshot size, 1,000 threads | 1.57 MB of JSON |
| `thread.create` round trip, sequential | about 15 ms (980 in 15.1 s) |
| Database after seeding | 4.8 MB plus a 41 MB WAL |

The shell stream sent two snapshots before `synchronized`: the first with every thread, then one with projects only. A Rust port must send the same shape, so the shell PR records it as a fixture.

## Phase 1: shadow reads

Rust opens `statev2.sqlite` read-only next to upstream and answers some reads itself.

### Does it keep one owner per state?

For stored state, yes. Upstream stays the only writer, and Rust is a cache of upstream's file that uses the same event sequences, so a client's cursor stays valid when a method flips between Rust and upstream. It fails for reads that change something or that upstream ties to memory:

- `orchestration.subscribeThread` writes: it first imports a V1 thread's transcript (`ws.ts:956`, `LegacyV1ThreadImporter.ts:532`). It also registers the viewer (`ws.ts:2402`), and the provider commit batcher ranks viewed threads first (`orchestration-v2/ProviderCommitBatch.ts:159`). Served from Rust, upstream would lose that ranking. It stays upstream until the cutover.
- `orchestration.subscribeCommandOutput` and `subscribePromptSuggestion` carry data that is never stored (`orchestration-v2/CommandOutputHub.ts:16`). They stay upstream.
- The shell's project enrichment is an upstream memory cache, but it is computed from Git and the disk, so Rust computes its own.

`orchestration.subscribeShell` and unary reads that only select rows are safe. Each read is checked for writes and memory state before it moves.

### Tied to upstream's schema

Rust reads upstream's tables as they are, so a schema change upstream breaks Rust's queries. Rust serves a shadow read only while the ledger in the file equals the ledger of `UPSTREAM_REF` and the projections are at version 1 or 2 (a new database records 1 until its first event, and upstream at the baseline reads both); otherwise it forwards, which is always correct. A user who updates T3 Code past tern's baseline therefore loses the speedup until tern bumps its baseline, but nothing breaks. The cost is real work at each bump that changes the schema (see [Storage](#storage)), but the same queries are needed after the cutover, so none of it is thrown away.

### How Rust learns of commits

- Upstream notifications are not available: Rust would need its own upstream subscription, and it holds no credential of its own until auth issuance moves.
- Watching the WAL file alone is not exact: a checkpoint or an unrelated table's write also touches it.
- **Chosen: poll `PRAGMA data_version`** on one held read connection every 20 ms, only while something watches for changes. One statement reads it with the schema cookie, so each poll is one short read transaction that reads no page of the file. `data_version` changes only when another connection commits; the cookie changes when one migrates the file under a running server, as the `t3` CLI can, and Rust then checks the ledger again. A poll adds at most one interval to a shell update. Measured with `cargo run -p tern-server --example store` against a scratch upstream: 0.21 s of CPU in 60 s idle (about 0.35% of one core) and 7 MB RSS for the whole process. When it changes, Rust reads `orchestration_events` after its last sequence (kept for at least a day) and reads the affected shells again, as upstream does. A kqueue watch on the `-wal` file can wake the poller early later if 20 ms shows up in measurements.

### What the shadow reader must respect

- Short read transactions. A long one stops upstream's passive checkpoints from rewinding the WAL (`persistence/Sqlite.ts:88`).
- Never write. Connections open read-only with `query_only` and `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE`, so they take no write lock, run no migration, and never checkpoint, not even as the file's last connection. A read waits at most 250 ms on a lock, then forwards.
- Close when upstream stops and reopen by file identity. Rolling back a service update replaces the database and its `-wal` and `-shm` while the server is stopped (`serviceLauncher.ts:664-692`). Rust reads upstream's runtime file once a second and closes when it no longer names the forwarded port. Upstream removes that file when it stops cleanly (`serverOwnership.ts:246-255`), but a killed server leaves it behind, so Rust also checks that the pid it names still runs, before every read and poll as well: the server exits before a launcher replaces the file. A new pid or start time, or a new inode, opens the file again and checks it again.
- Upstream's last connection checkpoints and removes the WAL when it closes, which it cannot while another connection is open. Rust's usually is when upstream stops, so the WAL stays until upstream opens the file again and recovers it, as after a crash. Nothing is lost, and upstream's offline backup copies `-wal` and `-shm` too (`serviceLauncher.ts:593-619`).
- `t3 doctor compact` refuses to run while any other connection is open (`persistence/DatabaseMaintenance.ts:153-170`). The same rule covers upstream's own server, so doctor already expects the server to be stopped. Rust closes with it.

## Phase 2: own mode

`tern-server --own <base-dir>` takes `server-owner.sqlite` the way upstream does, opens the database read-write with upstream's pragmas, and starts no upstream server. It is the development target for every write PR, run on scratch folders only. Users stay on the proxy, so these PRs carry no risk for them.

Two tools come with it:

- **The differential harness.** It runs one command script against a scratch upstream and against own mode, then compares every table row by row, leaving out ids and times. The projections cannot be rebuilt from events, so a Rust write that differs from upstream's would stay in the file for good. Every write PR adds its commands to the harness.
- **The provider bridge** ([below](#provider-bridge)), so turns run without the upstream server.

## Phase 3: cutover

tern starts `tern-server` in own mode instead of the upstream server and the proxy. The bridge runs the providers. Rollback is the launch mode: start the upstream server and the proxy again. Upstream at the same baseline opens the file Rust wrote, because Rust writes upstream's schema and never migrates it. If the ledger in the file does not match tern's baseline, own mode does not start and tern falls back to the proxy by itself.

Which file own mode takes at the cutover, the live `~/.t3/userdata` or a copy, is [open](#open-decisions).

At the cutover, every method tern uses that touches orchestration or the database must answer from Rust: nothing can be forwarded, because no upstream server owns the data any more. The [inventory](server-inventory.md) found no stateless method among those tern uses, so no upstream is started on a throwaway base folder either. What tern does not use is not ported, as CLAUDE.md says: own mode answers it as upstream answers an unknown tag, and its tables stay untouched in the file.

## PR order

Each item is one thread and one PR unless it says it splits. "Visible" is what a user notices. Phases 1 and 3 change what users run; phase 2 runs only in own mode.

### Phase 1: shadow reads

1. **Read-only store.** A store module in `crates/server` on `rusqlite` opens `statev2.sqlite` read-only (`query_only`, short transactions), checks the ledger and projection version against `UPSTREAM_REF`, follows upstream restarts, and runs the `data_version` poller. `scripts/record-store-baseline.py` records the ledger and the schema at the baseline from a scratch upstream, and the tests build their databases from that schema. Visible: nothing. Rollback: nothing routes to it yet.
2. **Auth verification (first half of step 4).** Rust checks bearer tokens and WebSocket tickets itself, from `secrets/server-signing-key.bin` and the `auth_sessions` row, instead of asking `GET /api/auth/session`. See [Auth](#auth-step-4). Visible: methods served in Rust (file search, host resources, refs) also answer on sockets opened with a ticket or DPoP, which upstream's client runtime uses for remote sockets (`packages/client-runtime/src/connection`); the first Rust call on a socket saves an HTTP round trip. Rollback: one switch back to the lookup (`scopes::VERIFY`).
	- **Done.** Rust's verdict matches a scratch upstream's on 40 recorded upgrades (`crates/server/tests/fixtures/auth.json`, `record-auth.ts` beside it), all but a replayed proof, which only upstream can see. Measured on 2026-12-02 with release builds against a scratch upstream, 30 fresh sockets each, from the socket opening to the answer of its first `filesystem.getMetadata`: bearer 5.3 ms before and 1.3 ms after (median), a ticket 3.1 and 1.2 ms, a DPoP token 2.8 and 1.6 ms; tickets and DPoP were forwarded before and answer in Rust now. Verifying takes about 0.2 ms once the store is open. A revoked session's socket through the proxy closed 2 ms after the revocation returned.
3. **Shadow unary reads.** `getArchivedShellSnapshot` and `getTurnItem`, the unary reads tern calls; each moves only after its handler is checked for writes. Visible: the archived list and expanded turn items open faster (measured in the PR). Rollback: one row each.
4. **Shadow shell.** `orchestration.subscribeShell` from Rust: snapshot rows, project enrichment, an update per committed event, resume from `afterSequence`, `snapshot-required` past the pruned history, and the same stream shape. It may split into the read model and the route. Visible: the thread list on connect and reconnect, against the baseline of about 100 ms idle and up to 470 ms busy for 1,000 threads; upstream stops building a 1.5 MB snapshot for each client, which is where its memory peaks. Rollback: one row.
5. **Shadow thread search.** `searchThreads` from the FTS5 table (`persistence/Migrations/069_ThreadMessageSearch.ts`), after the same check. Visible: faster search. Rollback: one row each.

### Phase 2: own mode

6. **Inventory (docs).** [Server inventory](server-inventory.md): every RPC upstream exposes and every HTTP route tern uses, each marked as in Rust, moving at the cutover, stateless, or not ported, with the PR that moves it. It fixes the cutover's scope.
7. **Own mode and the write path.** Splits in two:
	- **7a.** The owner lock, the writer with upstream's pragmas, event append, projection apply and receipts in one transaction, project commands, and the differential harness.
	- **7b.** Thread management commands (create, rename, archive, pin, settle, delete, and the rest of the 64 command types that need no provider), `subscribeThread` with history paging (`GET /api/orchestration/threads/:threadId/history`) and the legacy import, and the shell from the owned store.
8. **Provider bridge.** The bridge package and protocol, the Rust client, a fake bridge for tests. See [Provider bridge](#provider-bridge). The settings and keybindings files move here too, with `server.updateSettings` and `subscribeServerConfig` (provider statuses and usage limits join it in PR 15), since the bridge takes each instance's settings from Rust.
9. **Turns.** Splits in two:
	- **9a.** Message intake, run execution, turn start, event ingest and commit batching, for one provider through the bridge. Attachment upload and asset URLs (`attachments.createUploadUrl`, `assets.createUrl` and their HTTP routes), `subscribeCommandOutput` and `subscribePromptSuggestion`.
	- **9b.** Runtime requests (approvals and questions), steering, interrupts, queued turns.
10. **Recovery and checkpoints.** Restart recovery and continuation, compaction, checkpoint capture and rollback, fork, provider switch, context handoff.
11. **Workspace.** Thread launch with worktrees and setup scripts, the terminal manager and every `terminal.*` method, auto-settle, storage cleanup, resource cleanup, port discovery for previews.
12. **Git.** `VcsStatusBroadcaster` with the refreshes upstream triggers, the Git actions, review and `KnownWorkspaces`, and the pull request reads tern makes (`pullRequests.checks`, `git.resolvePullRequest`).
13. **Agent tools.** The MCP tool server on `/mcp` with per-thread tokens and its toolkits, the device hub with its HTTP and WebSocket proxy (`/api/device-hub/*`), preview automation.
14. **Auth issuance (second half of step 4).** Sessions, pairing links, tickets, DPoP proof consumption, revocation and the access stream, MCP OAuth, the environment descriptor and the token exchange (`/.well-known/t3/environment`, `/oauth/token`), a way for tern to mint a pairing code without `t3 auth pairing create`, and the runtime file the `t3` CLI uses to reach a running server.
15. **The rest from the inventory.** Scheduled tasks, the provider registry and status through the bridge, provider setup (sign-in, install, reset credits, MCP server sign-in), client activity leases, usage, title generation, database maintenance (event pruning, thread purge, incremental vacuum). It may split.

### Phase 3: cutover

16. **Cutover.** tern launches own mode on the chosen file when the ledger matches, with the bridge, and no upstream server. Visible: memory (one Node bridge instead of a 490 to 680 MB server), start time (3.6 s to a synchronized shell today), and every latency above. Rollback: the launch mode, back to the upstream server and the proxy.
17. **Retire the proxy mode** once the cutover has held for a while. Step 7 then moves Codex and the ACP agents from the bridge into Rust, one row each in the adapter registry.

## Storage

- **Keep upstream's schema and ledger.** Rust pins the ledger of `UPSTREAM_REF` (migrations 1 to 120 at `9677111`, in `crates/server/src/store/ledger.txt`) and projection versions up to 2.
	- A user's existing database carries over with no import.
	- Upstream at the same baseline can open what Rust wrote, which is what makes the cutover a one-step rollback.
	- The shadow reads and the final store share one data model, and tern's client already speaks its wire shapes.
	- A new schema would need an importer for about 70 tables, would lose the rollback, and would decide compatibility with T3 Code's data, which is the user's call. Nothing in this plan needs it.
- **Rust never runs upstream's migrations.**
	- Phase 1 never writes.
	- Own mode opens only a file whose ledger equals the pinned head.
	- A new base folder gets the recorded schema and the full ledger.
	- An older file is migrated by starting upstream once, as the proxy mode does anyway. A newer one means proxy mode.
- **Bumping the baseline.** The bump PR records the schema again with `scripts/record-store-baseline.py`, from a scratch upstream started on an empty base folder, and updates the projection version in `crates/server/src/store/baseline.rs` if upstream's changed. When it differs, Rust's queries are updated in that PR, so a schema change upstream is always visible in review.
- **No migrations of Rust's own** until the proxy mode is retired. After that, Rust's changes go in a ledger of its own, so upstream's never lists ids it does not know.
- **Driver.** `rusqlite` with its bundled SQLite (it has FTS5, which message search uses), one writer thread and a small pool of read connections, upstream's pragmas, and short read transactions. Other writers stay possible, since the `t3` CLI writes sessions and projects directly, so Rust relies on `busy_timeout` and reads auth rows on every check rather than caching them.
- **Tables Rust does not serve** are never written or dropped.
- **Where the code lives.** Modules in `crates/server` (`store`, `orchestration`, and so on). A split into more crates is recorded in `docs/crates.md` when compile times call for it.

## Provider bridge

### What upstream's adapters look like

Every provider implements `ProviderAdapterV2` (`packages/provider-core/src/server/ProviderAdapter.ts:897-917`):

- **Adapter methods.** `getCapabilities`, `planSelectionTransition`, and `openSession`, which returns a session runtime (`:567-577`).
- **Session runtime.** It has an event stream and methods for threads (`ensureThread`, `resumeThread`, `injectHistory`, `compactThread`, `readThreadSnapshot`, `rollbackThread`, `forkThread`), turns (`startTurn`, `resumeTurn`, `steerTurn`, `interruptTurn`), runtime requests (`respondToRuntimeRequest`), background work, and MCP apps (`:770-895`).
- **Events.** The adapter emits already normalized records (`ProviderAdapterV2Event`, `:101-250`): sessions, threads, turns, messages, turn items, runtime requests, plans, subagents, background work, and a terminal turn result. `ProviderEventIngestor.ts:472-691` only commits them.
- **Ids.** The adapter allocates them deterministically (`packages/provider-core/src/server/IdAllocator.ts`).

Approvals and questions are asynchronous. Claude's `canUseTool` emits a `runtime_request.updated` event and waits on a deferred until `respondToRuntimeRequest` arrives (`orchestration-v2/Adapters/ClaudeAdapterV2.ts:13533-13800`). The agents' MCP tools are not served inside the SDK either: Claude and Codex get `http://host:port/mcp` with a per-thread bearer token (`ClaudeAdapterV2.ts:2937-2945`, `mcp/McpSessionRegistry.ts:113-160`), and ACP agents reach it through a stdio bridge (`mcp/AcpMcpStdioBridge.ts`). So the MCP server lives in Rust (PR 13) and the bridge only passes its address on.

The bridge must call back into the server in only a few places:

- MCP elicitations ask the server's MCP sessions whether it opened the request (`ClaudeAdapterV2.ts:13828`, `:13936`).
- The stop hook asks whether a wake is pending (`:14187-14193`).
- Continuation offers carry callbacks (`packages/provider-core/src/server/ProviderContinuationRequests.ts:9-29`).

### Shape of the bridge

- **One Node process** started and supervised by `tern-server`. It hosts upstream's own `ProviderAdapterV2` implementations unchanged (Claude, and at first Codex and the ACP family too, since tern's provider settings list them), behind a small JSON-RPC wrapper.
- **Built from upstream at `UPSTREAM_REF`** into one bundled file shipped inside `tern.app`. Upstream stays a read-only reference: the wrapper lives in tern (`bridge/`) and imports upstream's packages at build time. The bundle carries upstream's MIT license notice, and the app shows none of T3 Code's names or marks.
- **Node is found** the way other tools are ([integrations](integrations.md)), and its path can be set.
- **The bridge reads no settings, secrets or database.** Rust sends what an adapter needs: the instance's settings and environment, the Claude home, the attachments folder, the MCP endpoint and token, and the user's MCP servers with their secrets filled in. The SDK still reads Claude Code's own files, as it does today.

### Transport

Newline-delimited JSON-RPC 2.0 on the bridge's stdin and stdout, with requests in both directions. Logs go to stderr.

- Codex's app-server speaks the same framing (`packages/effect-codex-app-server/src/protocol.ts:111`), so one codec serves both.
- No port and no token are needed.
- The pipe closing is how either side learns the other died.
- Payloads are the contract types encoded with their schemas, so Rust decodes them with the types `tern-protocol` already ports.

### Messages

- **Server to bridge requests:**
	- `initialize` (protocol version, the bridge's baseline, instances), `shutdown`
	- `provider.capabilities`, `provider.probe` (account, models, commands and usage, which need the SDK's `initializationResult()`, `provider/ClaudeProvider.ts:523-603`)
	- `session.open`, `session.close`
	- `thread.ensure`, `.resume`, `.injectHistory`, `.compact`, `.readSnapshot`, `.rollback`, `.fork`, `.applyModelSelection`, `.applyTitle`, `.unload`
	- `turn.start`, `.resume`, `.steer`, `.interrupt`
	- `runtimeRequest.respond`
	- `task.stop`, `tasks.await`, `subagent.stop`
	- `mcpApps.*`, `mcpSignIn.*`, `feedback.upload`
- **Bridge to server notifications:**
	- `session.event` (one `ProviderAdapterV2Event`), `session.ended` (with the error, if any)
	- `usageLimits.updated`, `continuation.offer`
- **Bridge to server requests**, the only ones that wait on Rust: `mcpApproval.find`, `mcpApproval.answer`, `thread.hasPendingWake`.
- **Server to bridge notifications:** `continuation.clear`, `continuation.endedWithoutStart`.

### Lifecycle

- Rust starts the bridge when a provider is first needed and checks the protocol version and the bridge's baseline in `initialize`.
- When the bridge exits, every open session counts as lost. Rust recovers them as upstream does after its own restart: unfinished runs are reconciled (`orchestration-v2/ProviderRuntimeRecoveryService.ts:80-89`), and threads resume from the stored native thread ref and conversation head (`ClaudeAdapterV2.ts:2650`, `orchestration-v2/RestartContinuation.ts:39`).
- On shutdown, Rust sends `shutdown`, waits, then closes stdin.

What needs no SDK moves to Rust instead of the bridge: `claude --version`, the transcript usage reader (`provider/Drivers/claudeUsage.ts`), Claude home detection, and the usage limit mapping (`provider/claudeUsageLimits.ts`, which only maps types). Codex runs `codex app-server` over stdio JSON-RPC (`orchestration-v2/Adapters/CodexAdapterV2.ts:1857-1867`), so step 7 can drive it from Rust directly.

## Auth (step 4)

### Where auth state lives

- **Rows in the shared database:** `auth_sessions`, `auth_pairing_links` and `auth_connect_devices`, in `statev2.sqlite` (`persistence/AuthSessions.ts:232`, `AuthPairingLinks.ts:196`, `AuthConnectDevices.ts:67`).
- **Signing keys in files:** `secrets/server-signing-key.bin` signs session tokens and WebSocket tickets with HMAC-SHA256 (`auth/SessionStore.ts:484`, `:564`, `auth/PayloadSigner.ts:9`). MCP OAuth, guest shares and asset URLs have keys of their own.
- **DPoP replay markers in files:** one file per proof, created exclusively, so several processes can share them (`auth/dpop.ts:105`, `auth/ServerSecretStore.ts:256-280`).
- **Memory:** the connected-session map, the change `PubSub`, the latest session per DPoP key (`SessionStore.ts:567-571`), the desktop pairing grant, and pending OAuth codes.

### Who issues sessions and who checks them

- **Issuers besides pairing:** MCP OAuth (`auth/McpOAuth.ts:571`), T3 Connect (`cloud/CloudLink.ts:1652`), startup pairing (`startupAccess.ts:285`), and the `t3` CLI, which writes rows directly while a server runs (`cli/auth.ts:308`).
- **Checking:** reads the row on every request (`SessionStore.ts:897`), and scopes come from the row, not the token (`SessionStore.ts:928`).
- **Revocation:** only takes effect through the process that holds the connections. It wakes `awaitInvalidation` (`SessionStore.ts:1296-1318`), which closes the WebSocket (`ws.ts:4043-4055`) and the long streams for MCP, previews, devices and milestones. That is why the CLI revokes through the running server (`cli/auth.ts:57`, `cli/runningServer.ts:87-90`).

### What the RPC socket checks

- Upstream captures a socket's scopes once, at the upgrade (`ws.ts:3923-3949`), as the proxy does.
- WebSocket tickets are signed five-minute claims and are not used up (`SessionStore.ts:1086-1150`).
- Only a ticket minted on `/api/auth/websocket-ticket/rpc` carries the session's DPoP key and needs a proof at the upgrade. A DPoP session's ticket from `/api/auth/websocket-ticket` binds no key and opens a socket without one (`issueWebSocketTicket` in `EnvironmentAuth.ts`).

### Orchestration and auth

Orchestration does not record sessions: events carry `createdBy` and `creationSource` only (`ws.ts:2087-2091`). One authorization decision reads orchestration state, though: `ThreadMessageIntake.ts:121` reads a pending run's attachments to decide whether `providers:manage` is needed.

### Verdict

- **Verifying can move now (PR 2).** Rust reads the signing key file and the session row, both read-only, and checks the token or ticket signature, expiry and revocation. The upgrade itself is still forwarded, so upstream still validates a DPoP proof and records it against replay. Once upstream answers 101, Rust needs only the session the credential names; it checks the proof as well, but records nothing. Nothing gains a second owner: Rust writes nothing, and upstream still closes a revoked socket, which the proxy passes on to the client.
- **Issuing cannot move before the cutover.**
	- If Rust issued sessions, MCP OAuth, Connect, startup pairing and the CLI would keep writing the same table.
	- A revocation written by Rust would not wake upstream's streams, which would stay open until the session expires (30 days by default, `SessionStore.ts:485`).
	- Upstream sockets opened with one internal session would erase per-client identity, which the connected-client list and the per-session provider sign-in flows use (`ws.ts:2810-2825`).
- **So step 4 splits.** Verification goes first (PR 2). Issuance, pairing, revocation and access management move in own mode (PR 14) and reach users with the cutover.

## Risks

- **Projection drift.** If Rust writes a row differently from upstream, the file stays wrong for good (no rebuild from events), and a rollback to upstream reads it too. The differential harness guards every write PR, and own mode reaches users only at the cutover.
- **Schema churn.** Upstream changes the schema often (65 migrations since the V2 foundation). The ledger gate turns a mismatch into forwarding in phase 1 and into proxy mode at the cutover, never into a wrong read.
- **The shadow reader and upstream's maintenance.** Short transactions, closing when upstream stops, and reopening by file identity (see [Phase 1](#what-the-shadow-reader-must-respect)).
- **Lag in phase 1.** A shell update can trail upstream's commit by up to one poll interval (20 ms).
- **Stream exactness.** The shell's double snapshot, enrichment, and the `omitIdleSubagents` and `omitOlderSettled` flags must match. Recorded fixtures are the reference.
- **The bridge.** It ties tern to Node and to upstream's adapters at the baseline. A bridge crash is handled like an upstream restart today: sessions resume.
- **Cutover scope.** Everything tern uses that touches orchestration must be in Rust at once. The [inventory](server-inventory.md) (PR 6) bounds it: 55 methods and seven HTTP routes, none of them stateless.
- **Live data.** Development and tests never open `~/.t3/userdata`, only scratch folders. Only the cutover touches a user's file, and only as decided below.

## Open decisions

- **Which file own mode takes at the cutover.** This is the user's call and is not decided here.
	- **(a) The live `~/.t3/userdata`, shared with T3 Code.** Threads stay the same in both apps. T3 Code's own server cannot run while `tern-server` owns the folder, since one lock admits one owner, but T3 Code's clients can connect to `tern-server` for what it serves. Rollback is starting `t3` again. tern must keep its baseline at or above the user's T3 Code version, or own mode falls back to the proxy.
	- **(b) A copy in tern's own folder, made once at the cutover** (as upstream copies V1 into V2 with `VACUUM INTO`, `persistence/initializeV2Database.ts:31-97`). The two apps diverge from then on, and threads made in tern do not show in T3 Code. Rollback to the proxy returns to the old data.
	- Either way the schema stays upstream's, so phases 1 and 2 do not depend on this choice.
