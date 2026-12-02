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
- Open only when needed. The proxy starts the store on the first Rust method that reads it (a shadow read or a credential check), not when it starts, so a proxy nobody calls holds no connection to the user's file. The first look at upstream runs before that call returns, so it does not forward for want of an open file. The store follows only the upstream whose runtime file names the forwarded port, so a proxy in front of another server never opens a file.
- Never older than the client's own writes. A shadow read must not answer from a state older than a write the same client already saw acknowledged. Upstream commits a command before it answers it, and every read transaction starts at the newest commit, so a write the client saw acknowledged is always read, with no poll interval in between. A write still in flight is not: Rust would read at once, while upstream gets the read after the write on the same socket. So while a socket has a forwarded request that may write and that upstream has not begun to answer (no `Chunk` or `Exit` yet), its shadow reads are forwarded too, behind it (`crates/server/src/pending.rs`). Subscriptions and methods Rust answers do not count.
- Never a read that writes. A method whose handler writes first, such as the V1 transcript import some reads run (`ensureProjectionTranscript`), is forwarded whenever that write would run.
- Exact or forwarded. A shadow read re-encodes rows as upstream's schemas do (field order, dropped keys, trimmed ids, `toISOString` times, `undefined` sent as `null`) and forwards any row it cannot encode exactly: a type it does not port, a value the schema would refuse, or text whose numbers or strings serde would print differently from `JSON.stringify`.

## Phase 2: own mode

`tern-server --own <base-dir>` takes `server-owner.sqlite` the way upstream does, opens the database read-write with upstream's pragmas, and starts no upstream server. It is the development target for every write PR, run on scratch folders only. Users stay on the proxy, so these PRs carry no risk for them.

Two tools come with it:

- **The differential harness.** It runs one command script against a scratch upstream and against own mode, then compares every table row by row, leaving out ids and times. The projections cannot be rebuilt from events, so a Rust write that differs from upstream's would stay in the file for good. Every write PR adds its commands to the harness.
- **The provider bridge** ([below](#provider-bridge)), so turns run without the upstream server.

### What own mode serves so far

PR 8 started own mode before 7a: `tern-server --own <dir>` lays the folder out as upstream does and serves `/ws` itself. 7a added the owner lock, the database and the project commands; 7b the thread commands, the thread reads and the V1 transcript import.

- **Sockets.** Sessions are not issued until PR 14, so own mode makes a random token at start, prints it to the terminal only (`TERN_SERVER=… TERN_TOKEN=…`, never logged or written to disk), and accepts a socket only with `Authorization: Bearer <token>`. The socket gets every scope. Other HTTP paths answer 404, but for the thread history route.
- **The RPC protocol** is upstream's: a stream sends a chunk and waits for the client's `Ack` before the next, with what queued meanwhile in one chunk; `Interrupt` ends a call with an interrupt exit; `Ping` gets `Pong`; and a method own mode does not have ends with the defect `Unknown request tag: <tag>`, as [the inventory](server-inventory.md#methods-tern-does-not-port) says.
- **The owner lock.** Own mode takes `userdata/server-owner.sqlite` as upstream does (an exclusive transaction held for the process's life, `serverOwnership.ts`), so own mode and an upstream server never serve one folder at once; a second one exits with an error. Upstream's checks for servers from before the lock (a live pid in the runtime file, an old boot service) and its watch for a lock file removed under it are not ported, since own mode runs on folders only tern made.
- **The database.** `userdata/statev2.sqlite`, opened read-write with upstream's pragmas (`persistence/Sqlite.ts`) and only when its ledger is the baseline's. A folder without one gets the recorded schema and ledger (`crates/server/tests/fixtures/statev2-baseline.sql`), which matches what upstream creates: its other rows on a new database are the full-text index's own and the startup pairing link. One connection behind a lock serves the commands, so they commit one at a time; reads that may take a while (a thread's snapshot, a history page) run on a few query-only connections, and every commit is announced to the streams that follow it.
- **Methods:** `server.probe`, `server.updateSettings`, `subscribeServerConfig`, `projects.mutate`, the thread commands of `orchestration.dispatchCommand` with `thread.create` and a user's message that starts a turn, `orchestration.subscribeThread` with `GET /api/orchestration/threads/:threadId/history`, and `orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot`, `orchestration.searchThreads` and `orchestration.subscribeShell` with project enrichment.
- **The V1 transcript import**, when a thread is first read or changed and in the background once own mode starts ([below](#the-v1-transcript-import)).
- **Turns** through the provider bridge, which own mode starts from source with `TERN_NODE` and `TERN_UPSTREAM_DIR` ([below](#turns-in-own-mode)).

### Project commands in own mode

`projects.mutate` applies the three changes tern sends (`crates/connections/src/project.rs`): create with a title and a folder, rename, and delete with `force`. It is ported from `ProjectService`, `planProjectCommand`, `EventSink.commitProjectCommand` and `ProjectStore.apply`:

- The folder is resolved as upstream does (`~`, `..`, no link resolution), must exist, and must not be a folder that only holds a repository's worktrees. Its `trackedFolders` are the repositories found inside it (`WorkspaceFolders.discoverFolders`: children with their own history, one level into plain children, the folders a `.code-workspace` file lists, less submodules, `node_modules`, hidden folders and `t3.json`'s `ignoreRepositories`).
- The event, its `projection_projects` row and the command receipt commit in one transaction. A command the plan refuses (the project exists, another project has the folder, the project is gone) leaves a rejected receipt with upstream's encoded error, so a retry with the same command id gets the first outcome and a command id used for another command is refused.
- After each command, own mode reads the project as upstream does and, at most every 30 s per project, brings its found repositories back in step with the disk with a `project.meta.update` of its own.
- Deleting a project drops its settings overrides as upstream does: the entry and the per-setting maps upstream writes beside it.

What it leaves out, each with the PR that brings it:

- **Other fields** of `ProjectMutation` (scripts, icons, pins, archive, tracked folders, a new folder): refused with a `ProjectMutationError` and nothing written, until tern sends them.
- **The answer's favicon.** The project in the answer carries the repository identity own mode's enrichment has for it, after the invalidation upstream makes ([below](#the-shell-in-own-mode)), but no favicon found on disk, which upstream's favicon resolver adds; tern reads nothing from the answer. It comes when tern shows project icons from the server.
- **Settings normalization.** Upstream saves `settings.json` on every project delete and adds its normalized keys (`projectSettingsFolded`, `idleCompaction`); own mode writes the file only when an override is removed. PR 15, with the rest of the normalization.
- **`t3.json`** is read for `ignoreRepositories` only; upstream honors the list only when the whole file passes its schema.
- **Stored JSON columns** of an existing project are kept as they are, where upstream decodes and encodes the whole row on every change. The harness's second round shows no difference for rows upstream wrote at the baseline.

### Thread commands in own mode

`orchestration.dispatchCommand` applies the thread commands tern sends that need no provider (`crates/server/src/own/threads`): rename (`thread.metadata.update` with a title), archive and unarchive, pin, unpin and both reorders, visit, mark unread, delete, the runtime and interaction modes, settle and unsettle, snooze and unsnooze. It is ported from `Orchestrator.ts` (`dispatchThreadMutation`, `dispatchThreadVisit`, the receipt replay), `ThreadDeletion.ts`, `EventSink.commitCommand`, `ProjectionStore.apply` for thread events and `EffectOutbox`:

- A command's events, its thread row, its effects, the projection's sequence and its receipt commit in one transaction. A command upstream's decider refuses leaves a rejected receipt with the same message, so a retry gets `OrchestratorCommandPreviouslyRejectedError`, an id used for another thread gets `OrchestratorCommandIdConflictError`, and an id an accepted command used answers with that command's sequence, whatever the type. Answers carry upstream's `OrchestrationV2DispatchCommandError` with the same `detail` and cause chain.
- The thread payload is written in the schema's field order, with the defaulted fields upstream's encoder adds; a stored payload Rust could not write back the same way (not exact JSON, or a field missing) is not changed.
- The effects run after the commit, one at a time per thread in the order they were queued, and are recorded as upstream's worker records them: claimed, then succeeded. `scheduled-tasks.cleanup` deletes the thread's scheduled tasks; `thread-content.purge` runs `purgeDeletedThread` (its content, the events a resuming client no longer needs, the title "Deleted thread", the run-fork sources the thread was the last to show) in one transaction; `terminal.cleanup`, `preview.cleanup` and `provider-session.apply-thread-title` have nothing to act on in own mode yet.
- Deleting a project deletes its threads first, archived ones too, newest first, each with the command id `<project command id>:delete-thread:<thread id>`, and only with `force`. As upstream does, each thread's V1 transcript is imported and the thread deleted before the next; own mode does all of it in the project command's transaction, so a thread it cannot delete yet leaves nothing behind.
- A command imports the thread's V1 transcript first, as `ensureCommandTranscripts` does, but for a visit and mark-unread, which never touch messages.
- `thread.project.adopt-folder` is a command only the server sends at the baseline (`OrchestrationV2InternalCommand`), so upstream's schema refuses it with a defect; own mode answers with a defect too. tern no longer sends it.

What it leaves out, each with the PR that brings it. Each is refused with an answer that names it (`tern-server does not apply … in own mode yet.`) and nothing written:

- **`thread.model-selection.set`**, which checks the model against the provider registry: PR 9a-3.
- **Other fields of `thread.metadata.update`** (branch, worktree, title regeneration, a linked pull request, usage limit recovery, a continuation): when tern sends them.
- **Threads with work in flight**: queued or running runs, pending questions, delegated cohorts (PR 9b), provider sessions to detach (PR 9a-3) and attachment files to delete (PR 9a-2), side chats to cascade to (PR 10), waiting link requests and guest shares (PR 13 and not ported), and background work a settle or snooze would stop (PR 10).
- **The thread's other effects**: closing terminals, previews and device sessions (PRs 11 and 13), and the title a live provider session shows (PR 9a-3).

The harness (`crates/server/tests/own_threads.rs`) seeds a scratch upstream with two projects, 14 threads and three completed runs, copies its database, and runs 39 calls through both: every command above, accepted, refused, retried, replayed for another thread and on a deleted thread, a visit with a search pick and a stale one, deletes with and without `onlyIfUnused` (one with a run the purge removes), and a project delete with and without `force`. On 2026-12-02 against upstream `9677111`, tables and answers matched with no difference; times in epoch milliseconds (a thread's opens) are left out with the other times. `own_mode_matches_the_recorded_upstream` loads the seeded rows into a new database and replays the script against the recording in every test run.

Measured on 2026-12-02 with release builds (the harness's ignored `measure`): a scratch upstream with 20 projects and 1,000 threads (300 archived), and `tern-server --own` on a copy of its database, 250 commands on one socket each (rename, pin, unpin, archive and unarchive on 50 threads), two rounds. Median per command: 6.5 and 13.1 ms from upstream, 0.85 and 1.07 ms from own mode; a rename, which also queues the title for a provider session, took 21 and 18 ms from upstream and 0.9 and 1.0 ms from own mode. `tern-server` held 11 MB of RSS before the commands and 14 MB after; upstream held 828 and 538 MB.

### Thread reads in own mode

`orchestration.subscribeThread` and the history route serve a thread as tern reads it (`crates/server/src/own/reads`), ported from `ws.ts` (`subscribeOrchestrationV2Thread`), `ThreadStream.ts`, `ProjectionStore.ts` (`readProjection`, the retained window and timeline index, `getThreadSnapshotWindow`, `getThreadHistoryPage`), `threadHistoryPaging.ts`, `WireProjection.ts`, `ThreadLiveEventCoalescer.ts`, `LiveStreamBudget.ts`, `ThreadViewers.ts` and `orchestration-v2/http.ts`:

- **The opening.** Without `afterSequence`, a snapshot: the bounded one tern accepts (the latest ten user turns within 77 rows, older rows behind a history cursor, cut to upstream's 1 MiB budget) or the whole projection. With it, upstream's resume rules: the events after the cursor when they fit (at most 128 events and 1 MiB, none pruned, no `thread.created` for a thread whose shell exists), otherwise a snapshot. Turn items, context handoffs and checkpoints go out as `projectDomainEventForWire` and `projectTurnItemForWire` shape them, and stored events get the defaults upstream's schema fills in when it decodes them.
- **The live tail.** The stream reads each commit as it lands and coalesces what one commit wrote, as upstream coalesces events that arrive within its 50 ms window. What the client has not acknowledged waits, up to upstream's live budget (1,000 items, 8 MiB), past which the stream fails with `LiveStreamBufferError` as upstream's does. The events own mode commits keep the keys upstream's decider leaves `undefined` (such as `lastSnoozeWakeAt` on a pin), which the live wire writes as `null` and a replay from storage does not.
- **The completion marker** follows the opening once the client acknowledges it, and a missing thread fails with upstream's `OrchestrationV2GetThreadProjectionError`. Each subscription registers its viewer, which the commit batcher of PR 9a reads.
- **A pending V1 transcript** is imported before the subscription or the history page reads anything ([below](#the-v1-transcript-import)); the route checks the cursor first, as upstream's does.
- **The history route** checks the bearer token (`missing_credential`, `invalid_credential`), the protocol header and the cursor as upstream's `HttpApi` endpoint does, and answers the older page (up to 20 user turns) with upstream's error bodies.

What it leaves out:

- **A thread forked from another thread's run** reads its fork source's rows in upstream; own mode refuses it with a cause that names it until forks come (PR 10).
- **The opt-in flags** tern does not send (`acceptDeferredWork`, `acceptCompactTurnItems`, `acceptDedupedBodies`, `acceptCompactIds`) are accepted and ignored.
- **Messages created in the same millisecond** are ordered by id as bytes, where upstream uses `localeCompare`; ids tern and upstream make sort the same either way.

The harness (`crates/server/tests/own_thread_reads.rs`) runs a scratch upstream whose provider is the dev Replay agent, so 11 threads get real runs from its scenarios (plan and reads, command output, a pending approval, a pending question, a heavy turn, 48 turns for several history pages), and copies its database. Through both it opens every thread bounded and whole, resumes each from five cursors, follows every history page, tries the route's refusals, then watches two threads while ten commands change them and opens the deleted one. On 2026-12-02 against upstream `9677111`, all 101 observations matched byte for byte, chunk boundaries aside. `own_mode_matches_the_recorded_upstream` loads five of the threads into a new database and checks own mode's answers against digests of upstream's in every test run.

Measured on 2026-12-02 with release builds (the harness's ignored `measure`): a scratch upstream with 20 projects and 1,000 threads, and `tern-server --own` on a copy, 20 rounds each, two runs. From connecting to the completion marker of a bounded subscription, median: a two-turn thread 10.8 and 10.9 ms from upstream, 7.3 and 7.1 ms from own mode; a 48-turn thread 12.4 and 12.8 ms from upstream, 8.5 and 8.1 ms from own mode. An older history page: 4.6 and 4.1 ms from upstream, 1.3 ms from own mode. `tern-server` held 10 MB of RSS before and 19 MB after; upstream held 598 and 595 MB.

### The shell in own mode

`orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot`, `orchestration.searchThreads` and `orchestration.subscribeShell` answer from the owned database through the shadow reads of PRs 3 to 5 (`crates/server/src/own/shell.rs`). Those take a snapshot from the proxy's store or from own mode's query-only readers alike (`store::Source`), and the shell stream follows the store's polled commits or own mode's commit notices (`shell::stream::Feed`). Where a shadow read hands a call to upstream, own mode has none, so it answers for itself:

- **A pending V1 transcript** is imported before a turn item is read ([below](#the-v1-transcript-import)), as `ensureProjectionTranscript` does, and a refused import fails with upstream's `OrchestrationV2GetThreadProjectionError` around the import's cause.
- **What the reads do not port** is refused with upstream's error for the method and a cause that names it (`tern-server does not read … in own mode yet.`): a turn item other than a command, a file change or a tool call stored as upstream writes them, a shell row with a field Rust does not port (pending background work, issues, pull requests), and a search whose text or times Rust cannot grade exactly. `olderSettledBefore`, `omitIdleSubagents` and `omitOlderSettled`, which tern does not send, are refused the same way. A payload the schema refuses ends with a defect.
- **The shell stream** fails with upstream's `OrchestrationV2GetShellSnapshotError` where the proxy hands it upstream: "Failed to prepare the application shell stream" before its first item, "Failed while streaming the application shell" after, with the refusal's cause, or with upstream's `LiveStreamBufferError` for a client further behind than the live budget. Enrichment changes the stream missed are dropped, as upstream's sliding subscription drops them; the proxy hands over instead, so upstream sends the identities it has.
- **Project enrichment.** Own mode keeps its own enrichment ([Project enrichment](#project-enrichment)), with the same caches, and invalidates a project's root after a create and a delete, as `ProjectService` does; a rename keeps it, since only a new folder or favicon invalidates. The answer of `projects.mutate` then carries the identity as upstream's does: read with a lookup for a project that is not deleted, without one for a deleted project.
- **Decision: an identity a provider could refine is sent as it was before the refine.** In proxy mode such an identity goes upstream, whose GitHub and GitLab refines ask their CLIs whether an unknown host is theirs, and Forgejo's asks the signed-in login. Own mode has no CLI logins to ask yet, so it sends what upstream sends when no CLI claims the host: the identity unchanged, with `provider` `unknown`. An identity Rust cannot read exactly (remotes with non-ASCII text or punycode, remote names ICU would order) is `null`, as upstream sends for a lookup that failed. The source control providers move in PR 12, which refines these as upstream does.

- **Known difference.** A project's first item after its create reads the identity the create's lookup has found by then. Upstream reads it once its 50 ms group of events closes, by when the lookup has usually finished; own mode reads it at the commit, so the item may carry `null` where upstream's carries the identity. The refresh that follows the lookup carries it either way, so the client ends in the same state.

The harness (`crates/server/tests/own_shell_reads.rs`) runs a scratch upstream with the Replay agent in five projects whose folders are Git repositories with remotes on GitHub, GitLab and a host no CLI claims, or none, and seven threads, five with real runs and three archived, and copies its database. Both servers then answer the archived snapshot once their lookups finished, 14 searches (Hangul, accents, an exact phrase, a prefix, no hits, a limit, a project filter, titles only), every turn item of the three types, a missing item and thread, and the shell stream from the start and resumed from six cursors (the whole history, half of it, the last 40 and 3 events, none, and one past the end); then two project creates, and 10 commands while a shell stream watches (archive, unarchive, a refused pin, delete and rename threads; rename a project; rename and delete a new one; rename and delete a project whose identity was known); then the snapshot, the searches and the shell again, resumed from before the commands too. Each stream waits until every project's lookup is fresh, since a lookup stays fresh for a minute on each server's own clock, and the watching stream acknowledges each chunk as it comes, so neither server coalesces items waiting for an ack. On 2026-12-02 against upstream `9677111`, all 84 answers and streams matched byte for byte, the host no CLI claims included; own mode refused the 36 turn items of other types. `own_mode_matches_the_recorded_upstream` loads the rows into a new database, with the same repositories, and checks own mode's answers against digests of upstream's in every test run.

Measured on 2026-12-02 with release builds (the harness's ignored `measure`): a scratch upstream with 20 projects and 1,000 threads (300 archived), and `tern-server --own` on a copy, 30 calls each on one socket after 3 warmups, median of two runs. Before this, own mode answered these methods as unknown. `getArchivedShellSnapshot` (463 KB): 70.3 and 41.6 ms from upstream, 14.3 and 13.4 ms from own mode. `getTurnItem` (1 to 5 KB): 0.30 to 2.27 ms from upstream, 0.11 to 0.29 ms from own mode. `searchThreads` over the seeded messages: 3.7 to 5.0 ms from upstream, 1.8 to 2.5 ms from own mode, and a query with no hits 1.7 to 2.0 and 0.9 to 1.0 ms. `tern-server` held 34 MB of RSS before the calls and 37 MB after; upstream held 669 and 650 MB. In a second run with the shell stream, from opening a socket to `synchronized`, median of 20 after 3 warmups: from the start (1.06 MB of items, 700 active threads) 74.1 and 71.5 ms from upstream, 26.7 and 26.9 ms from own mode; resumed at the latest sequence 6.0 and 5.9 ms from upstream, 1.4 and 1.5 ms from own mode. `tern-server` held 34 MB before and 49 MB after; upstream held 527 and 581 MB.

### Turns in own mode

A user's message to an idle thread runs a turn of the dev Replay agent (`acpRegistry`) through the provider bridge, and `thread.create` makes the thread to send it to (`crates/server/src/own/turns`). It is ported from `Orchestrator.ts` (`dispatchThreadCreate`, `dispatchMessage`), `ProviderTurnStartService.ts`, `RunExecutionService.ts`, `ProviderEventIngestor.ts`, `ProviderCommitBatch.ts`, `assistantStreaming.ts`, `CheckpointCaptureService.ts`, and the parts of `EventSink.ts` and `ProjectionStore.ts` these write through:

- **Intake.** `message.dispatch` commits, with its receipt: the thread's first visit (one millisecond before, so a completion in the same millisecond still reads unread), the provider thread (a placeholder for the run's first message, else the thread's active one with the run's ordinal), the run (`starting`), its attempt, its root node, the checkpoint scope with the turn's folder, the message and its turn item, and the `provider-turn.start` effect. `thread.create` checks only that the id is new, tombstones included.
- **Turn start.** The effect opens the thread's session when none is live (`session.open`, then `provider-session.attached`), loads the provider thread (`thread.ensure` the first time, `thread.resume` once the session lost it), and writes the running transition (session, provider thread, run, attempt, root node) in one transaction that holds only while the run is still starting. It then starts ingesting the session's events and asks for the turn (`turn.start`); the effect succeeds once the bridge accepted it. A turn that cannot start settles its run as failed with an error item, and the effect fails.
- **Ingest.** Each adapter event passes the streaming filter (paragraph mode by default: Markdown boundaries, at most every 400 ms, a held snapshot whole after 800 ms idle; turn mode stores no streaming snapshot), then becomes its domain events, named after the entity it carries. Snapshots (nodes, messages, turn items, plans) go to the commit batcher until the root turn ends: one worker commits up to 64 of them or 1 MiB in one transaction, viewed threads first, then main threads, then delegated ones, and drops a snapshot a later one of its entity replaces. Every other event waits for its stream's queued snapshots, then writes alone. The root provider thread's updates are written only while the run is running, and after the terminal only while the run still owns the thread.
- **Settling.** `turn.terminal` settles the attempt, the run and its root node with the turn's status and sets the provider thread idle, in one transaction that holds only while the run is still running, and queues `checkpoint.capture`.
- **Checkpoints.** In a folder outside Git there is nothing to snapshot, so the run's checkpoint is recorded `missing` with no files, after the baseline it compares against and the thread's start unless kept ones are there, then its turn item and the run pointing at it, as one command with its receipt.
- **Where the bridge differs.** It decodes each call's input with upstream's schemas, which gives a provider thread `pendingBackgroundTasks` and `goal` that upstream's in-process call does not, and the adapter spreads that thread into its updates. Settling writes the adapter's last thread, so Rust drops a default the running thread lacked, as upstream's would not have it.

What it refuses, before anything is written, each with the PR that brings it: messages with attachments (9a-2), `thread.model-selection.set` and a message after a model switch (9a-3), queued, steered and deferred messages and a message while a run is under way (9b), threads with pending requests, handoffs or subagents (9b and 10), slash commands, forked, child and imported threads, rolled back runs and turns in Git repositories, whose checkpoints write refs (10), worktrees, branches and projects that track other folders (11), and providers other than `acpRegistry` (the cutover). Not ported, as the Replay agent's turns need none of it: the commit batcher's barrier, which holds a command's write until queued snapshots of its threads commit (own mode refuses commands on a thread with a run under way); native subagents, runtime requests, rewinds and steering in ingest; child and background work tracking; and the `system_notice` an interrupted turn adds.

The harness (`crates/server/tests/own_turns.rs`) runs four threads through both servers: `thread.create`, then six turns of the showcase, to-do list, command output and multi-turn scenarios, each after the last settled, with `responseStreamingMode: "turn"` so what a turn stores does not depend on timing, and `T3CODE_PROVIDER_COMMIT_BATCHING=false` in both, since which snapshots share a batch depends on timing in upstream too. On 2026-12-02 against upstream `9677111`, every table, every answer and every item of each thread's `subscribeThread` stream, from its creation on, matched with no difference (plan step durations left out with the times); upstream's event log maintenance mark is left out, as own mode has no maintenance yet. With batching on, the two differ only in which intermediate snapshots a batch dropped. There is no recorded replay, as a turn needs Node and upstream.

Measured on 2026-12-02 with release builds (the harness's ignored `measure`), batching on, after one warm-up turn each: five showcase turns one at a time, median from the message's request to its first stored item 605 ms from upstream and 594 ms from own mode, to the turn's end 5,248 and 5,212 ms; four bench-heavy turns at once, all done in 2,222 and 2,115 ms, first item 466 and 361 ms, turn end 1,999 and 1,913 ms. The Replay agent paces the turns, so both are close. Run from source, the bridge takes about 20 s to start, which own mode now spends when it starts rather than on the first turn.

### The V1 transcript import

Upstream imports a V1 thread (one a T3 Code from before V2 left in the V1 tables) in two halves: its shell and latest messages when it starts (`reconcileShells`), and the rest of its messages when the thread is first read or changed, or in the background right after it starts (`ensureTranscript`, `importPendingTranscripts`). A user's database has the first half done, since upstream at the baseline ran it at its last start, so own mode ports the second (`crates/server/src/own/legacy.rs`), from `LegacyV1ThreadImporter.ts` with the parts of `EventSink.write` and `ProjectionStore.apply` its two event types need:

- **When.** Before `subscribeThread` opens, before a history page (after its cursor is checked), before every command but a visit and mark-unread, for each thread a project delete takes along, and in the background once `tern-server --own` starts, in upstream's order (when the shell was imported, then by id).
- **What.** Each V1 message not imported yet becomes a `message.updated` and a `turn-item.updated` event, with their projection rows, the turn item's position, the thread's `updatedAt` moved as upstream's thread touch moves it, and the message's search text (a link's label read as its text). Fifty messages commit per transaction, as upstream's batches do; the import row is marked done with the count once none is missing. Each step reads what is still missing in its own transaction, so imports of one thread from several places never write a message twice.
- **Decoding.** Attachments are decoded as `ChatAttachment` decodes them (images, files with a pasted-text source, other types, trimmed and bounded, an array with one refused element read as none), times as `toISOString` writes them.
- **Refused, nothing written:** a message with a capture source on an image, a composer context, a time not written as `toISOString` writes it, an untrimmed id, an assistant quote (`t3-citation:` links), or attachments that are not JSON. Upstream decodes or falls back on these; own mode refuses with an answer that names it until a client sends them. The background import logs a refusal and writes no `last_error`, which upstream writes only for its own failures.
- **Not ported:** `reconcileShells`, the first half. A file that never met upstream at the baseline can hold V1 threads without V2 shells; own mode leaves them out, as upstream's shell import would bring them in at its next start.

The harness (`crates/server/tests/own_legacy_import.rs`) writes nine V1 threads into a scratch upstream's database (alternating turns, a streamed answer cut off, a system message, two messages at one time, attachments of every kind and refused ones, escaped link labels, 130 messages over three batches, an archived thread with an odd mode, threads with nothing left to import), runs upstream's shell import alone (`fixtures/reconcile-legacy-shells.ts`), and copies the file three times: upstream imports in the background, own mode imports in the background, and own mode imports on demand. The same 19 reads and commands then run through all three (subscriptions bounded and whole, a refused and a real history page, a refused unpin and a pin on pending threads, a visit, which does not import, and a project delete that takes two pending threads along). On 2026-12-02 against upstream `9677111`, every answer and every table matched, both ways. `own_mode_matches_the_recorded_upstream` replays the on-demand run against digests of upstream's answers and tables in every test run.

Measured on 2026-12-02 with release builds (the harness's ignored `measure`): 20 projects and 1,000 V1 threads of 20 messages, 18 of them left to import in each, two runs (the second on a busy machine, load about 25). Before this, own mode refused every one of these threads. Upstream's background import took 19.7 and 34.5 s, own mode's 9.7 and 17.8 s. Opening a pending thread in own mode, its import included, took 11.4 and 31.1 ms (median of 20), and opening it again 6.6 and 14.4 ms; upstream opened an imported thread in 11.8 and 39.5 ms. The test process running own mode held 16 MB of RSS before the import and 19 MB after; upstream held 724 and 720 MB.

The harness first compared answers as `serde_json::Value`, whose equality ignores the order of keys; it compares text now, which found the project in `projects.mutate`'s answer with `projectIcon` out of the schema's place (fixed).

### The differential harness

`crates/server/tests/own_projects.rs` holds it. The ignored test `differential` starts a scratch upstream (its own `HOME` and base folder), checks that own mode cannot take its folder, copies its database with the copy step below, and runs one script of `projects.mutate` calls through upstream and through own mode on the copy. It compares every table row by row (ids and times left out, the workspace path named `/W`), the answers, and `settings.json`, and prints every difference. It runs two rounds: one from upstream's new database, which `TERN_RECORD=1` records into `crates/server/tests/fixtures/own-projects.json`, and one after upstream alone made a project with scripts, an icon and a pin, to change it through both. `own_mode_matches_the_recorded_upstream` replays the first round against own mode alone in every test run. The file's comment says how to run the harness.

On 2026-12-02 against upstream `9677111`, both rounds showed no difference in tables or answers: 18 calls covering accepted, retried, conflicting, duplicate, missing, refused and reused-id commands, then a rename and delete of the seeded project. The one difference reported is the settings normalization above.

### The copy step

`own::copy::copy_database` copies a `statev2.sqlite` into own mode's folder as upstream copies V1 into V2 (`persistence/initializeV2Database.ts`): `VACUUM INTO` a snapshot in `.v2-import-<pid>-<random>` beside the destination, check the snapshot's ledger against the baseline, then link it into place. It never replaces an existing database, refuses a file another version migrated and leaves nothing behind, and removes copies a dead process abandoned. SQLite refuses upstream's `auto_vacuum` pragma on a read-only WAL file, as upstream's own copy would; V2 files were made with incremental vacuum, so the copy keeps it. The harness uses it on scratch folders; the cutover (PR 16) points it at the live database.

### Settings and keybindings in own mode

Own mode owns `userdata/settings.json`. Clients see the defaults recorded from upstream with the file laid over them, objects key by key. It writes only what differs from the defaults, two-space JSON through a rename, and follows edits on disk (after 100 ms of quiet, as upstream). The bridge starts with the current settings and gets each change.

It applies exactly the changes tern sends, as upstream's `applyServerSettingsPatch` and settings service do: `promptSuggestionsEnabled`, `setModelFavorites`, and a `providerInstanceMutation` (create, upsert, remove, with upstream's folding of `config.enabled`). Any other patch key is refused with a `ServerSettingsError` and nothing is written. What is left out, and when it comes:

- **Other patch keys**, with their special cases (background activity profiles, worktree cleanup rules, source control hosts, project overrides): when tern sends them. Own mode serves tern only, and at the cutover it owns a copy of the data ([decided](#decided-own-mode-takes-a-copy)), so no other client needs them.
- **Secrets**: moving inline secrets to the secret store, secret references and their redaction for clients, secret providers. With the secret store in PR 15. Until then own mode serves settings unredacted, which is safe only on scratch folders.
- **Normalization** upstream applies on every read and write besides the folding above (idle compaction, legacy project overrides, the text generation provider check), the lenient JSON reader (comments and trailing commas), and a schema check of the file. PR 15, with the provider registry. A file that is not plain JSON reads as the defaults and refuses writes, as upstream does for a file it cannot parse.
- **Records with non-empty defaults** merge key by key rather than replace, a difference from upstream's decoding that no default at the baseline triggers. The bump PR checks it when it records the defaults again.
- **Managed policy files** are not ported.
- **Keybindings.** tern does not read them, so own mode serves upstream's resolved defaults and does not read `keybindings.json`, watch it, or serve `server.upsertKeybinding`. They move when a client of own mode needs them.
- **The config snapshot** has no environment or auth descriptor (PR 14), no providers (PR 15), no editors, and no capability flag for a feature own mode does not serve yet; each PR that serves a feature adds its flag.

## Phase 3: cutover

tern starts `tern-server` in own mode instead of the upstream server and the proxy. The bridge runs the providers. Rollback is the launch mode: start the upstream server and the proxy again. Upstream at the same baseline opens the file Rust wrote, because Rust writes upstream's schema and never migrates it. If the ledger in the file does not match tern's baseline, own mode does not start and tern falls back to the proxy by itself.

Own mode takes a copy of the live `~/.t3/userdata` database, made once at the cutover, and owns that copy ([decided](#decided-own-mode-takes-a-copy)).

At the cutover, every method tern uses that touches orchestration or the database must answer from Rust: nothing can be forwarded, because no upstream server owns the data any more. The [inventory](server-inventory.md) found no stateless method among those tern uses, so no upstream is started on a throwaway base folder either. What tern does not use is not ported, as CLAUDE.md says: own mode answers it as upstream answers an unknown tag, and its tables stay untouched in the file.

### Project enrichment

Shell projects carry a repository identity that upstream computes from Git and keeps only in memory (`project/ProjectEnrichmentService.ts`, `project/RepositoryIdentityResolver.ts`). Rust cannot read that memory, so it computes its own copy with the same rules (`crates/server/src/shadow/enrich.rs`, `shadow/identity`):

- A read answers from the cache at once and never waits for Git. A root that has no lookup yet reads as `null`, and one whose lookup is older than a minute reads as its last identity; either way the read asks for a lookup in the background. Upstream's resolver caches under it are ported too: a folder's root and a root's identity are kept 15 minutes, or a minute when there is none, at most 512 entries, with 4 lookups at once.
- Each finished lookup is published, so the shell stream can send the refresh upstream sends after its own lookups.
- The resolver is ported whole: `git rev-parse` and `git remote -v` with upstream's `gitEnv`, the preferred remote, `ssh -G` for SSH aliases of public forges, and the parsing, keys and URLs of upstream's shared package, checked byte for byte against 73 recorded cases (`crates/server/tests/fixtures/repository-identities.json`). What the source control providers add is ported where it needs no CLI or network (Cursor's `webUrl`). An identity a provider could still change, such as a GitHub or GitLab host the CLI would resolve, or a Forgejo remote, is `Unsure`, and a read that would include one goes upstream. Remotes with non-ASCII text or punycode are `Unsure` too.

**Decision: start cold, as upstream does after a restart.** Upstream's identities are `null` until its first lookup finishes, and Rust's are too, so a proxy that has just started answers its first shell with `null` identities and fills them in as its lookups finish, as upstream does when it starts. The alternatives were to forward until Rust's lookups finish, which would put upstream's 1.5 MB snapshot back on the connect path, or to persist identities, which would answer with values that may have changed. What Rust does not see in phase 1 is upstream clearing its cache on project create, update, delete and clone, and refreshing a project's identity after a run completes. Rust's copy then lags until its own entry expires: at most a minute for the enrichment and 15 minutes for the resolver's identity, which is the same lag upstream has for a remote changed by hand. The stream sees those project events and could clear the entry as upstream does; that is left for later, since the lag is the one upstream already has for a remote changed by hand. Own mode applies the project commands itself, so it invalidates as upstream does ([The shell in own mode](#the-shell-in-own-mode)).

### The shell stream

`orchestration.subscribeShell` runs in Rust in proxy mode (`crates/server/src/shadow/shell/stream.rs`), with upstream's rules from `ShellStream.ts` and `ws.ts`: the snapshot and the marked snapshot of resolved projects, the completion marker, then the latest item of each project and thread per group of events, unchanged thread shells skipped for five seconds, enrichment refreshes, repeated refreshes dropped, one chunk at a time as the client acknowledges, and while a chunk waits, a newer item replacing a queued one with the same key. A resume replays up to 1,000 events, not past the pruned history and not over 8 MB of stored payloads, else it sends the snapshot or `snapshot-required`.

- **Events from the database.** Upstream follows its in-memory commit feed; Rust reads `orchestration_events` after its cursor whenever the store's `data_version` poll sees a commit. Every application event upstream publishes is a row, so the items are the same; only how events group into chunks can differ, since Rust groups what one poll finds (at most 512) and upstream what arrives within 50 ms.
- **Handing over mid-stream.** Before its first chunk, Rust forwards a request it cannot answer as it came. After that, a row Rust does not port, an identity upstream could refine, a store that closes, or a client further behind than upstream's live budget (1,000 items or 8 MB) hands the call to upstream as a resume from the last event the client's chunks cover, without the completion marker, which was sent already. Upstream then replays the rest or sends its snapshot, as it does for a client that reconnects. It waits for the client's last ack first, so no ack reaches upstream for a chunk Rust sent. Upstream itself fails the stream when the budget overflows, and the client resubscribes; the resume reaches the same state without a new socket.
- **What stays upstream.** `omitIdleSubagents` and `omitOlderSettled`, which tern does not send.
- **In own mode** the same stream follows own mode's commits ([The shell in own mode](#the-shell-in-own-mode)).
- **Known differences.** A row with an event type this baseline does not know updates its aggregate in Rust, where upstream's replay skips it; the update carries the current state either way. A replayed event whose payload upstream cannot decode fails upstream's stream; Rust reads only the fields the shell needs, so it replays it.

### Thread search

`orchestration.searchThreads` runs in Rust in proxy mode (`crates/server/src/shadow/search`), ported from `ThreadSearch.search` (`orchestration-v2/ThreadSearch.ts`) and the message half of `packages/shared/src/paletteSearch.ts`:

- **SQL as upstream's.** The same query reads the newest hits of the FTS5 trigram index (`orchestration_v2_message_search`), or scans the newest 20,000 messages when the file has no index, with upstream's filters: hidden, archived and deleted threads, deleted projects, agent notices, streaming text, question-card answers, the attachment placeholder, and rolled-back or never-run turns. Each search reads its hits and then the threads' open stats in two short read transactions, as upstream does.
- **Matching on JavaScript strings.** Grading (`messageMatcher`), one hit per thread, ranking with the user's picks, hits and recency (`rankMessageMatches`), links read as their text, webhook tokens withheld, and the snippet (`buildSearchSnippet`) work on UTF-16 code units with JavaScript's case folding, `normalize`, `\s` and one-unit Unicode property tests, so offsets, highlights and cuts land where upstream's do. A ported regular expression has no lookaround, so Rust checks the boundaries upstream writes as lookarounds itself.
- **What stays upstream.** `olderSettledBefore`, which adds shell rows of older settled threads (tern sends only `query`); payloads upstream refuses, so the refusal is its own; a row upstream's decode would fail on; a query word that folds to nothing (a lone combining mark); a text whose fold changes its length; and a time not written as `toISOString` writes it, since upstream compares those with `Date.parse` and `localeCompare`. `titlesOnly` answers no matches without reading, as upstream does.
- **Known differences.** Rust's Unicode tables are version 18 and Node 26's are 17, so a character assigned in 18 can fold or split words differently. Ranking weighs recency with `pow` and `log2`, whose last bit can differ between V8 and the platform's library; only two threads whose scores differ in the last bit could swap.
- **Not this RPC.** Agents' `t3_thread_search` runs upstream's `ThreadSearch.searchThreads` in process behind `/mcp` (titles first, then messages), which the proxy forwards as HTTP, so it stays upstream until PR 13.
- **In own mode** the same reads run on own mode's database ([The shell in own mode](#the-shell-in-own-mode)).

## PR order

Each item is one thread and one PR unless it says it splits. "Visible" is what a user notices. Phases 1 and 3 change what users run; phase 2 runs only in own mode.

### Phase 1: shadow reads

1. **Read-only store.** A store module in `crates/server` on `rusqlite` opens `statev2.sqlite` read-only (`query_only`, short transactions), checks the ledger and projection version against `UPSTREAM_REF`, follows upstream restarts, and runs the `data_version` poller. `scripts/record-store-baseline.py` records the ledger and the schema at the baseline from a scratch upstream, and the tests build their databases from that schema. Visible: nothing. Rollback: nothing routes to it yet.
2. **Auth verification (first half of step 4).** Rust checks bearer tokens and WebSocket tickets itself, from `secrets/server-signing-key.bin` and the `auth_sessions` row, instead of asking `GET /api/auth/session`. See [Auth](#auth-step-4). Visible: methods served in Rust (file search, host resources, refs) also answer on sockets opened with a ticket or DPoP, which upstream's client runtime uses for remote sockets (`packages/client-runtime/src/connection`); the first Rust call on a socket saves an HTTP round trip. Rollback: one switch back to the lookup (`scopes::VERIFY`).
	- **Done.** Rust's verdict matches a scratch upstream's on 40 recorded upgrades (`crates/server/tests/fixtures/auth.json`, `record-auth.ts` beside it), all but a replayed proof, which only upstream can see. Measured on 2026-12-02 with release builds against a scratch upstream, 30 fresh sockets each, from the socket opening to the answer of its first `filesystem.getMetadata`: bearer 5.3 ms before and 1.3 ms after (median), a ticket 3.1 and 1.2 ms, a DPoP token 2.8 and 1.6 ms; tickets and DPoP were forwarded before and answer in Rust now. Verifying takes about 0.2 ms once the store is open. A revoked session's socket through the proxy closed 2 ms after the revocation returned.
3. **Shadow turn items.** `getTurnItem`, wired to the store with the rules [above](#what-the-shadow-reader-must-respect). It answers the three item types tern fetches (`command_execution`, `file_change`, `dynamic_tool`), with `projectTurnItemForDetail`'s bounds and image omission, and forwards other types and threads whose V1 transcript import is pending. Visible: expanded steps open faster. Rollback: one row.
	- **Done.** Rust's answers match frames a scratch upstream sent for the same rows byte for byte (`crates/protocol/tests/fixtures/shadow-turn-items.jsonl`, rows in `crates/server/tests/fixtures/turn-items.json`, recorded with `record-turn-items.ts` beside them), and 312 of 312 calls through the proxy matched the same calls made directly. Measured on 2026-12-02 with release builds against a scratch upstream holding 20 projects, 1,000 threads (300 archived) and 20,011 turn items, 100 calls each on one socket, median of two runs: a 2.7 KB item 0.43 ms directly and 0.15 ms through the proxy, a 256 KB command output 2.35 and 1.74 ms, a 387 KB tool call 8.7 and 4.1 ms, a missing item 0.33 and 0.11 ms. `tern-server` held 7.2 MB of RSS before the first Rust call, 18.0 MB right after these calls with the store open, and 13.1 MB after 30 s idle.
4. **Shadow shell.** `orchestration.subscribeShell` and `getArchivedShellSnapshot` from Rust: snapshot rows, project enrichment (the repository identity resolver and its caches), an update per committed event, resume from `afterSequence`, `snapshot-required` past the pruned history, and the same stream shape. Visible: the thread list on connect and reconnect, against the baseline of about 100 ms idle and up to 470 ms busy for 1,000 threads, and the archived list against about 29 ms; upstream stops building a 1.5 MB snapshot for each client, which is where its memory peaks. Rollback: one row each. Splits in two:
	- **4a.** The shell read model (`readShellSnapshotRows` and its decode: fork sources, runs, item counts, provider threads, pending turn items), the project list with enrichment, and `getArchivedShellSnapshot`. **Done.** Rust's answer matches a frame a scratch upstream sent for the same rows byte for byte (`crates/protocol/tests/fixtures/shadow-archived-shell.jsonl`, rows in `crates/server/tests/fixtures/shell-rows.json`, recorded with `record-shell.ts` beside them). Rows that need a feature Rust does not port go upstream: pending runtime requests and background work, thread issues, link and delegation origins, workflow runs, and legacy shapes Rust cannot re-encode exactly. Measured on 2026-12-02 with release builds against the scratch upstream of item 3 (1,000 threads, 300 archived, 458 KB answer), 30 calls each on one socket after 3 warmups, median of two runs: 33.1 ms directly and 9.6 ms through the proxy. `tern-server` held 33 MB of RSS after these calls; upstream held 496 MB.
	- **4b.** The stream: the snapshot, the resolved-roots refresh and `synchronized`, then an update per committed event, coalesced as upstream does, enrichment refreshes, resume and `snapshot-required`. **Done**; see [The shell stream](#the-shell-stream). Rust's chunks match frames a scratch upstream sent for the same rows byte for byte, from the start and resumed (`crates/protocol/tests/fixtures/shadow-shell-stream.jsonl`, recorded with `record-shell.ts`). Against a live scratch upstream, the items through the proxy matched upstream's own, item for item: the snapshot, nine live updates from thread and project commands (create, pin, rename, settle, project rename, archive, unarchive, delete), resumes from three cursors, and both answers to a cursor upstream cannot replay. Measured on 2026-12-02 with release builds against the scratch upstream of item 3 (20 projects, 700 active threads, a 1.05 MB snapshot), from opening a socket to `synchronized`, median of 20, two runs: 73.7 and 280 ms directly (min 72), 25.7 and 26.4 ms through the proxy (min 24). Right after upstream restarted, alternating calls (12 and 13 of 15 answered while upstream started): 207 ms directly (max 421) and 105 ms through the proxy, which still opens its upstream socket on the busy server first. tern's own client (`tern-core --example shell`, process start included) showed the thread list in 83 to 88 ms directly and 34 to 39 ms through the proxy. `tern-server` held 41 MB of RSS after these calls; upstream, which no longer sees the shell call, held 490 MB.
5. **Shadow thread search.** `searchThreads` from the FTS5 table (`persistence/Migrations/069_ThreadMessageSearch.ts`), after the same check. Visible: faster search. Rollback: one row each.
	- **Done**; see [Thread search](#thread-search). Rust's answers match frames a scratch upstream sent for the same rows byte for byte: 98 searches with the index (Korean, Japanese, Thai and Devanagari text, accents, prefixes, exact phrases, links, empty results, archived, settled, deleted and hidden threads, picks, limits and project filters) and 91 by scanning without it (`crates/protocol/tests/fixtures/shadow-search.jsonl` and `shadow-search-scan.jsonl`, rows in `crates/server/tests/fixtures/search-rows.json`, recorded with `record-search.ts` beside them). Against a live scratch upstream holding 20 projects, 1,000 threads and 41,815 messages, 96 searches through a release `tern-server` matched the same searches made directly, frame for frame; 93 answered in Rust and 3 went upstream (two refusals and `olderSettledBefore`). Measured on 2026-12-02 against that upstream, 30 calls each on one socket after 3 warmups, alternating direct and proxied calls, median of two runs (the machine was busy, load about 10): `render` 29.2 ms directly and 18.2 ms through the proxy, `sidebar scroll` 42.6 and 32.6 ms, `fix the build` 38.1 and 28.9 ms, the exact phrase `"database migration"` 23.3 and 21.9 ms, `사이드바` 22.2 and 11.4 ms, the prefix `pars` 28.6 and 18.6 ms, a query with no hits 0.86 and 0.78 ms. Both run the same SQL, which is most of the time for multi-word queries; Rust's gain is in grading and ranking. `tern-server` held 32 MB of RSS after these calls; upstream held 946 MB.

### Phase 2: own mode

6. **Inventory (docs).** [Server inventory](server-inventory.md): every RPC upstream exposes and every HTTP route tern uses, each marked as in Rust, moving at the cutover, stateless, or not ported, with the PR that moves it. It fixes the cutover's scope.
7. **Own mode and the write path.** Splits in two:
	- **7a.** The owner lock, the writer with upstream's pragmas, event append, projection apply and receipts in one transaction, project commands, the copy step, and the differential harness. **Done**; see [Project commands in own mode](#project-commands-in-own-mode).
	- **7b.** In three PRs. First the thread commands tern sends that need no provider, and deleting a project's threads with the project, which 7a refused. **Done**; see [Thread commands in own mode](#thread-commands-in-own-mode). `thread.create` and `thread.fork` stay with the turns that start them (9a and 10), and `thread.model-selection.set` needs the provider registry (9a). Then `subscribeThread` with history paging (`GET /api/orchestration/threads/:threadId/history`). **Done**; see [Thread reads in own mode](#thread-reads-in-own-mode). Last, in three PRs: the V1 transcript import, which lets commands and reads take threads whose import is pending (**done**; see [The V1 transcript import](#the-v1-transcript-import)); then `getArchivedShellSnapshot`, `getTurnItem` and `searchThreads` read from the owned store with project enrichment and its invalidation, through the reads PRs 3 to 5 left for it; then `subscribeShell` (both **done**; see [The shell in own mode](#the-shell-in-own-mode)).
8. **Provider bridge.** The bridge package and protocol, the Rust client, a fake bridge for tests. See [Provider bridge](#provider-bridge). Own mode starts here, since 7a had not landed: `tern-server --own <dir>` with its own `/ws` server and a token printed at start. The settings file moves here too, with `server.updateSettings` and `subscribeServerConfig` (provider statuses and usage limits join it in PR 15), since the bridge takes each instance's settings from Rust. What own mode leaves out of settings is listed under [Phase 2](#settings-and-keybindings-in-own-mode).
9. **Turns.** Splits in two:
	- **9a.** In three PRs, each merged before the next, with the dev Replay agent as the one provider through the bridge. **9a-1**: `thread.create`, a user's message to an idle thread, turn start, event ingest with the streaming filter and commit batching, settling the run, and the checkpoint of a run in a folder outside Git. **Done**; see [Turns in own mode](#turns-in-own-mode). **9a-2**: attachment upload and asset URLs (`attachments.createUploadUrl`, `assets.createUrl` and their HTTP routes) and messages with attachments. **9a-3**: `subscribeCommandOutput`, `subscribePromptSuggestion`, `thread.model-selection.set`, detaching a thread's session so threads that ran can be archived and deleted (with the 30-minute idle release), and the title a live provider session shows. tern makes new threads with `orchestration.launchThread`, not `thread.create`; its path without a worktree may move into 9a-3 so tern can start a thread in own mode before PR 11.
	- **9b.** Runtime requests (approvals and questions), steering, interrupts, queued turns.
10. **Recovery and checkpoints.** Restart recovery and continuation, compaction, checkpoint capture and rollback, fork, provider switch, context handoff.
11. **Workspace.** Thread launch with worktrees and setup scripts, the terminal manager and every `terminal.*` method, auto-settle, storage cleanup, resource cleanup, port discovery for previews.
12. **Git.** `VcsStatusBroadcaster` with the refreshes upstream triggers, the Git actions, review and `KnownWorkspaces`, and the pull request reads tern makes (`pullRequests.checks`, `git.resolvePullRequest`).
13. **Agent tools.** The MCP tool server on `/mcp` with per-thread tokens and its toolkits, the device hub with its HTTP and WebSocket proxy (`/api/device-hub/*`), preview automation.
14. **Auth issuance (second half of step 4).** Sessions, pairing links, tickets, DPoP proof consumption, revocation and the access stream, MCP OAuth, the environment descriptor and the token exchange (`/.well-known/t3/environment`, `/oauth/token`), a way for tern to mint a pairing code without `t3 auth pairing create`, and the runtime file the `t3` CLI uses to reach a running server.
15. **The rest from the inventory.** Scheduled tasks, the provider registry and status through the bridge, provider setup (sign-in, install, reset credits, MCP server sign-in), client activity leases, usage, title generation, database maintenance (event pruning, thread purge, incremental vacuum). It may split.

### Phase 3: cutover

16. **Cutover.** tern launches own mode on the chosen file when the ledger matches, with the bridge, and no upstream server. Visible: memory (one Node bridge instead of a 490 to 680 MB server), start time (3.6 s to a synchronized shell today), and every latency above. Run from source, the bridge alone holds about 420 MB after a turn ([cost](#where-it-lives-and-how-it-ships)), so the gain depends on the bundle and on loading only the drivers in use, which this PR measures. Rollback: the launch mode, back to the upstream server and the proxy.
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
- **Driver.** `rusqlite` with its bundled SQLite (it has FTS5, which message search uses), one writer and a small pool of read connections, upstream's pragmas, and short read transactions. Own mode has one writer behind a lock and a pool of query-only readers that thread reads borrow (`own::db`). Other writers stay possible, since the `t3` CLI writes sessions and projects directly, so Rust relies on `busy_timeout` and reads auth rows on every check rather than caching them.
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

- **One Node process** started and supervised by `tern-server` (`crates/server/src/bridge`). It hosts upstream's own provider drivers unchanged, through upstream's own `ProviderInstanceRegistry`, behind a small JSON-RPC wrapper. Each driver's `ProviderAdapterV2` is the instance's `orchestrationAdapter`.
- **Which drivers.** Every built-in driver (`provider/builtInDrivers.ts`) except Codex and Antigravity: Codex's managed token broker reads upstream's secret store and Antigravity's installation writes settings, so both wait for the secret store and settings writes in Rust (PR 15); Codex moves to Rust in step 7 anyway. Settings that name them show their instances as unavailable.
- **The bridge reads no settings, secrets or database.** Rust sends the base folder, the effective settings (as `server.getSettings` encodes them) and their changes; upstream's registry derives the instances from them (`deriveProviderInstanceConfigMap`) and rebuilds them on each change, as upstream's settings watcher does. Credentials are asked of Rust. The legacy subagent thread ids upstream reads from its database at startup (`layerIdAllocator` in `provider/ProviderOrchestrationAdapterInfrastructure.ts`) come in `initialize`. The SDK still reads Claude Code's own files, as it does today.
- **What the bridge leaves out for now**, each with the PR that brings it: client activity leases gate no background work (PR 15); port discovery tracks no agents (PR 11); the model manifest is the bundled one, not refreshed from the network (PR 15); secret references and secret providers resolve to nothing (PR 15); provider event logs are off.

### Where it lives and how it ships

- **Source.** `bridge/` at the repository root: `src/main.ts` (the methods), `src/host.ts` (the services the drivers run on), `src/protocol.ts` (the framing). It is TypeScript that Node 26 runs as is, with no install of its own: `src/dev.mjs` resolves bare imports as upstream's server package would, from an upstream checkout that has its packages installed, and `#upstream/<path>` names a file in it.
- **Running it from source.** `TERN_UPSTREAM_DIR=<installed checkout> node --import ./src/dev.mjs src/main.ts`, with Node 26.13.1, the version upstream pins. The bridge reports the commit of that checkout as its baseline (`git rev-parse HEAD`), so a checkout at another commit is refused. `cargo run -p tern-server --example bridge -- <scratch dir>` runs one Replay turn through it.
- **Shipping it (later, with the cutover).** A bundle built from upstream at `UPSTREAM_REF` with upstream's own packer settings (`apps/server/vite.config.ts`, which keeps the packages `scripts/lib/cli-external-packages.ts` lists outside the bundle), stamped with `TERN_BRIDGE_BASELINE`, and copied with those packages and upstream's MIT license notice to `tern.app/Contents/Resources/bridge/`. `scripts/bundle-macos.sh` gains that step in PR 16. Node is found the way other tools are ([integrations](integrations.md)), and its path can be set. The app shows none of T3 Code's names or marks.
- **Cost, measured from source** on an M-series Mac with the packages warm on disk: about 2 s to answer `initialize` (10 to 20 s on the first run after a reboot, while Node strips upstream's TypeScript) and about 420 MB resident after a Replay turn. A bundle should start faster; PR 16 measures it.
- **Recording what own mode serves.** `bridge/scripts/record-own-baseline.ts` writes the settings defaults and default keybindings own mode serves (`crates/server/src/own/baseline/`) from upstream's code. The baseline bump PR runs it again.

### Transport

Newline-delimited JSON-RPC 2.0 on the bridge's stdin and stdout, with requests in both directions. Logs go to stderr, which `tern-server` logs at info.

- Codex's app-server speaks the same framing (`packages/effect-codex-app-server/src/protocol.ts:111`), so one codec serves both.
- No port and no token are needed.
- The pipe closing is how either side learns the other died.
- **Cancellation.** Either side cancels a request it sent with the notification `$/cancelRequest {id}`, as LSP does; the other side interrupts the call and answers it with error `-32800` unless it already answered. In Rust, dropping a request's future cancels it.
- **Errors.** `-32601` unknown method, `-32602` params that do not decode, `-32603` an unexpected failure, `-32000` a failure of the method itself with the error encoded with its schema as `data` (`ProviderAdapterV2Error` for adapter calls), and `-32001` an operation the session's runtime does not have, since adapters leave optional ones out.
- **Payloads** are the contract types encoded with upstream's JSON codecs (`Schema.toCodecJson`), as upstream's RPC encodes them, so dates and defaults read as the adapters expect and Rust decodes them with the types `tern-protocol` already ports. `PROTOCOL_VERSION` in `crates/server/src/bridge/mod.rs` and `bridge/src/protocol.ts` changes with any method.

### Messages

Rust sends a session's methods as `{sessionId, input}`, with `input` shaped as the matching `ProviderAdapterV2SessionRuntime` method takes it (`packages/provider-core/src/server/ProviderAdapter.ts`).

- **Server to bridge requests:**
	- `initialize {protocolVersion, baseline, paths: {cwd, baseDir}, settings, legacySubagentThreadIds?, environment?}`, answered with `{protocolVersion, baseline, pid}`; `shutdown`, which closes every session
	- `provider.list` (every instance's `ServerProvider` snapshot, the unavailable ones included), `provider.capabilities {instanceId}`, `provider.planSelectionTransition {instanceId, input}`
	- `session.open {instanceId, input}`, answered with the session id, its `providerSession`, `canResumeAfterRestart`, `backgroundTasksEndWithProcess`, and the operations its runtime has; `session.close {sessionId}`
	- `thread.ensure`, `.resume`, `.injectHistory`, `.compact`, `.readSnapshot`, `.rollback`, `.fork`, `.applyModelSelection`, `.applyTitle`, `.unload`, `.nativeTurnKept`
	- `turn.start`, `.resume`, `.steer`, `.interrupt`
	- `runtimeRequest.respond`
	- `task.stop`, `tasks.await`, `subagent.stop`, `feedback.upload`
	- Not yet: `mcpApps.*` and `mcpSignIn.*` (PR 13), and the background work probes (`hasPendingBackgroundWork…`, PR 10).
- **Bridge to server notifications:**
	- `session.event {sessionId, event}` (one `ProviderAdapterV2Event`), `session.ended {sessionId, error?}`
	- `continuation.offer {offerId, request}`; its callbacks stay in the bridge under `offerId`
	- Not yet: `usageLimits.updated` (PR 15).
- **Bridge to server requests**, the only ones that wait on Rust: `credentials.get`, `.set`, `.remove {namespace, bindingId, value?}` (base64), for the provider credentials upstream keeps in its secret store. Not yet: `mcpApproval.find`, `mcpApproval.answer` (PR 13) and `thread.hasPendingWake` (PR 9b); until then the bridge serves upstream's in-process versions.
- **Server to bridge notifications:** `settings.changed {settings}`, `continuation.clear {offerId}`, `continuation.endedWithoutStart {offerId}`.

### Lifecycle

- Rust starts the bridge when something first asks for it (`Bridge::client`) and checks the protocol version and the bridge's baseline in `initialize`. A bridge that answers with another version or baseline, or not within a minute, is stopped and the call fails.
- When the bridge exits, every open session counts as lost: Rust gets `Event::Exited` after the last notification the bridge sent, and requests still waiting end as closed. The next ask starts a new bridge, at most once a second, with the settings as they are then. Rust recovers sessions as upstream does after its own restart: unfinished runs are reconciled (`orchestration-v2/ProviderRuntimeRecoveryService.ts:80-89`), and threads resume from the stored native thread ref and conversation head (`ClaudeAdapterV2.ts:2650`, `orchestration-v2/RestartContinuation.ts:39`). That recovery is PR 10.
- On shutdown, Rust sends `shutdown`, closes stdin, and kills the bridge if it has not exited within five seconds.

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
- **The bridge.** It ties tern to Node and to upstream's adapters at the baseline. A bridge crash is handled like an upstream restart today: sessions resume. Loading every hosted driver costs about 420 MB from source, close to what the upstream server costs now.
- **Cutover scope.** Everything tern uses that touches orchestration must be in Rust at once. The [inventory](server-inventory.md) (PR 6) bounds it: 54 methods besides those Rust answers already, and seven HTTP routes, none of them stateless.
- **Live data.** Development and tests never open `~/.t3/userdata`, only scratch folders. Only the cutover touches a user's file, and only as decided below.

## Decided: own mode takes a copy

At the cutover, own mode copies the live `~/.t3/userdata` database once into tern's own folder (as upstream copies V1 into V2 with `VACUUM INTO`, `persistence/initializeV2Database.ts:31-97`) and owns that copy. The user chose this on 2026-12-02.

- T3 Code keeps its own server and data and runs beside tern. The two apps diverge from the copy on, so threads made in tern do not show in T3 Code and the other way round.
- tern no longer has to keep its baseline at or above the user's T3 Code version once the copy is made; only the copy's schema has to match tern's.
- T3 Code's clients do not need to work against `tern-server`, so methods only upstream's web client calls stay "not ported". tern's own web client, when it comes, talks to `tern-server` and needs only what tern uses.
- Rollback to the proxy returns to T3 Code's data as it was at the copy.
- The schema stays upstream's, so phases 1 and 2 do not change.

The option not taken was sharing the live folder with T3 Code, which would have stopped T3 Code's server from running while `tern-server` owned it.
