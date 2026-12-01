# Crates

tern is built from micro features (µFeatures), as large iOS apps are with Tuist and as Toss describes it. A change rebuilds and tests only the crate it touches and the crates above it, and a feature builds, tests and runs on its own. This page holds the target, the rules, where today's code goes, and the stages that get there. Each stage is written so that a thread can take it with only this page and `CLAUDE.md`. Change the page when the plan changes, and mark a stage done when its PR merges.

## Layers

Four layers. Dependencies point down only, and a lower layer never knows an upper one.

| Layer | Crates | Holds |
| --- | --- | --- |
| **App** | `tern` | The composition root: the window, the workspace shell, the settings page frame, prefs, menus and the key map. It wires each feature's implementation into the interfaces other features use. |
| **Feature** | `tern-<feature>`, `tern-<feature>-view`, `tern-<feature>-interface` | One feature each: its logic, its views, its strings, its fakes and its example. |
| **Core** | `tern-core`, `tern-backend`, `tern-command-output` | The connection with a generic call and subscribe, the shell state, and the small types several features share. A shared type that changes often, such as command output, gets a Core crate of its own. |
| **Foundation** | `tern-protocol`, `tern-text`, `tern-ui` | Wire types; the locale and the text framework; the design system. |

`tern-server` sits outside these layers and shares only `tern-protocol` with them.

## Rules

1. **Foundation knows no feature.** `tern-ui` is a design system: theme, controls, icons, surfaces, and the GPUI side of the text framework. `tern-text` is the GPUI-free side: `Locale` and choosing a table by it. Neither holds a feature's strings or types.
2. **Core stays small and stable.** The connection, the shell and shared state only. A type moves down into Core only when two features need it, such as git's `Tone`. A shared module that still changes often goes into a Core crate of its own that depends on nothing above Foundation, such as `tern-command-output`, so an edit to it rebuilds only the crates that use it, not everything above `tern-core`.
3. **Strings live with their features.** Each feature owns its English and Korean strings (see Text), so editing a device string rebuilds only the device crates and the app. `docs/l10n.md` still governs how they read, and every translation moves as it is.
4. **Features use each other only through interface crates.** `tern-<feature>-interface` holds the traits, actions and small types other features call. It exists only when another feature needs it; a leaf has none.
5. **Each feature has a logic crate and a view crate.** `tern-<feature>` is GPUI-free, so `cargo test -p tern-<feature>` links no GPUI. `tern-<feature>-view` holds its GPUI views and depends only on `tern-ui`, its own logic, Core, and other features' interfaces.
6. **Each feature has fakes and, where it can run alone, an example.** Fakes sit behind a `testing` cargo feature of the crate they fake. A view crate that can run alone has `examples/` that open its view on fakes or on a scratch server, such as `cargo run -p tern-git-view --example changes`.
7. **The app only composes.** It holds no feature logic or feature view.
8. **No cycles and no sibling implementation edges.** `scripts/check-layers.py` enforces the layer order and rules 1, 4 and 5 in CI.

## A feature's parts in Rust

µFeatures give each feature five parts: interface, implementation, testing, tests and example. In Rust each part need not be a crate, and every crate costs its own metadata, link and scheduling. So:

- **Interface**: a crate only when another feature needs it. Traits and actions defined in the logic or view crate would make callers depend on the implementation.
- **Implementation**: two crates, logic and view. One crate with a `view` cargo feature would save a crate, but cargo refuses it as soon as a crate between the two uses the logic, and the logic's tests would link GPUI whenever the workspace builds.
- **Testing**: a `testing` cargo feature, not a crate. Other crates turn it on in `[dev-dependencies]`.
- **Tests**: `#[cfg(test)]` modules in each crate, as today. Fixtures recorded from a real server stay in `crates/protocol/tests/fixtures`.
- **Example**: `examples/` in the view crate.

## Text

`tern-text` holds `Locale` and `pick(locale, &EN, &KO)`, which chooses a table by it. `tern-ui` adds the GPUI side in its `text` module: `locale(cx)` and `pick(cx, &EN, &KO)`. The app keeps `text::ChosenLocale` in step with the chosen language (`prefs::install`) and sets `text::SystemLocale` at launch. A feature's strings are its own table:

```rust
// crates/devices-view/src/text.rs
pub struct Text { pub tab: &'static str, /* … */ }
static EN: Text = Text { tab: "Devices", /* … */ };
static KO: Text = Text { tab: "기기", /* … */ };
pub fn t(cx: &App) -> &'static Text { tern_ui::text::pick(cx, &EN, &KO) }
```

GPUI-free logic that writes text takes a `Locale`, as `timestamps` and `snooze` do today. `tern-ui` keeps only the words its own controls draw. A word two features show is kept in each, or in the interface of the feature it belongs to. The device views have their own table, `crates/devices-view/src/text.rs` (stage 4), the terminal views theirs, `crates/terminal-view/src/text.rs` (stage 5), the Git views theirs, `crates/git-view/src/text.rs` (stage 6), the Docker tab its own, `crates/docker-view/src/text.rs` (stage 7), the scheduled tasks theirs, `crates/scheduled-view/src/text.rs` (stage 8), and the providers theirs, `crates/providers-view/src/text.rs` (stage 9), and the servers theirs, `crates/servers-view/src/text.rs` (stage 10). Every other string is still in one table, `crates/ui/src/l10n.rs`.

## Target graph

Every crate may use `tern-protocol` and `tern-text`; feature crates may use `tern-core`; view crates may use `tern-ui`. Only other edges are listed.

| Feature | Logic `tern-<feature>` | View `tern-<feature>-view` | Interface and other edges |
| --- | --- | --- | --- |
| devices | hub state, simulator frames, mini player, Xcode lookup, Mac app mirroring logic, device stream and video decoder | device tab, setup, screen, device art, Mac app tab, pop-out window, `place` | `tern-devices-interface` if another feature needs the floating player's source |
| terminal | emulator, sessions, output batching, terminal streams and calls | terminal view, drawer height and edge | |
| git | branches, changes, diff, Git actions, pull requests, stashes, `git` CLI runner | Changes and pull request tabs, Git action dialogs, stashes | |
| docker | containers, `docker` CLI runner | Docker tab | |
| scheduled | schedules in words, next runs | scheduled tasks settings section and form | |
| providers | models, model picker, provider status and settings, usage limits, Claude sign-in and accounts | provider settings, model picker, usage items, account switch, MCP sign-in | `tern-providers-interface`: a model to pick, for the scheduled tasks, and provider status for the composer |
| servers | servers, pairing, local server, folders, projects, presence, saved tokens | connect form, local server section, folder browser | |
| sidebar | rows, groups, pins, snooze, visits, titles, archive, selection, undo, thread search | sidebar, archive page | `tern-sidebar-interface`: thread actions other features offer |
| conversation | thread state, timeline, work log, messages, tool output, Markdown, rewind, questions, context, message rail, image viewer, file links | thread view, file panel | `tern-conversation-interface`: opening a thread or a link, a thread's title |
| composer | drafts, attachments, the `@` `/` `$` menu, dispatch, modes, new thread, relocate | composer, its menu and chips, queue | → `tern-providers-interface` |
| search | command palette, project search, file picker | palette, Search tab | → `tern-sidebar-interface`, `tern-conversation-interface` |
| notifications | which changes notify, mutes | macOS notifications | → `tern-conversation-interface` |

**Core**, `tern-core`: the connection with a generic call and subscribe (today `crates/backend`), `shell` (with `shell::is_snoozed`), the `command` helpers several features send, `timestamps`, `tone::Tone`, `panel` state, `cli` helpers (`is_executable`, `error_text`, `CheckError`). **Core**, `tern-command-output`: command output, which the conversation and Docker both show, with its GPUI highlights behind a `view` feature. It depends only on `tern-protocol`.

**App**, `tern`: `main`, `workspace` (layout, title bar, status bar frame, right panel, dialogs, events), `settings_page` (the frame that hosts each feature's section), `prefs`, `keymap`, `window_state`, `perf`, and the glue that hands one feature's implementation to another's interface.

## Today, and what has to change

Crates now: `tern-protocol`; `tern-text` (`Locale` and `pick`); `tern-ui` (look, theme, assets, surfaces, the `text` module, the `l10n` table of every feature but devices, terminal, git, Docker, scheduled tasks, providers and servers); `tern-core` (the connection, the shell, `tone` and `cli`, and everything below not yet split); `tern-command-output` (command output); `tern-devices` (device logic, calls, stream and video decoder), `tern-terminal` (terminal logic, streams and calls), `tern-git` (with the `git` CLI runner), `tern-docker` (with the `docker` CLI runner); `tern-providers` (models, the model picker's lists, the AI services settings, usage limits, the Claude sign-in and accounts, adding an account, and choosing the Claude account to switch to, with fakes); `tern-providers-interface` (`ModelChoice`); `tern-scheduled` (schedules in words, next runs, the task calls, with fakes); `tern-servers` (the servers tern follows, pairing, the local server and the `t3` CLI, folders, project changes, the saved servers and tokens, with a fake local server); `tern-devices-view` and `tern-terminal-view` (the device and terminal views and their text); `tern-git-view` (the Changes and Pull Request tabs, the Git action and stash dialogs, checking a pull request out, and their text); `tern-docker-view` (the Docker tab and its text); `tern-scheduled-view` (the scheduled tasks section and form, and their text); `tern-providers-view` (the AI services settings with the Claude accounts card, the account switch, the status bar's usage items, and their text); `tern-servers-view` (the connect form, the local server, the folder browser, the window's presence, and their text); `tern-backend` (the server runner with its call and subscribe); `tern` (the other views and the glue); `tern-server`.

What breaks the rules today, from the module graph:

- **`tern-core` mixes features.** It splits into the feature logic crates until only Core is left.
- **`command.rs` builds every feature's commands.** Each function moves to the feature that sends the command; the few several features send stay in Core.
- **The backend knows feature calls** (`SetupCall`). It has a generic call and subscribe (`Backend::call`, `Backend::subscribe`, `Backend::with`, `Event::Feature`) since stage 4, which the device and scheduled task calls use, and work on the connection (`Backend::with_connection`, `Backend::on_connect`) since stage 5, which the terminal streams use; each other feature defines its calls and events on it as it moves, and the runner moves to Core once none is left.
- **`tern-ui` holds every feature's strings** and imports feature types to name them (Core types). Each feature's strings move to its crates.
- **`thread` and `timeline` use each other.** Both are conversation logic and stay in one crate.
- **Views call back into the workspace** (`open_link`, `open_thread`, `thread_title`, `link_menu`) and dispatch actions defined in `main.rs`, as `SetUpDevices` and `CopyPullRequestNumber` did until stages 4 and 6. These become actions and traits in an interface or in the view's own crate, which the app binds.
- **Views read `Prefs`** (`device_frame`, `xcode_path`, `docker_cli` and others). A view reads its settings through a global its crate defines; the app keeps it in step with `Prefs` in `prefs::install` and saves a change through function pointers it puts in that global.
- **The workspace holds each feature's glue** (`workspace/devices.rs`, `git.rs`, `docker.rs` and so on). Each moves to the feature's view crate as that feature's state and actions; the workspace keeps the layout.

## The check

Every crate tags itself in its `Cargo.toml`:

```toml
[package.metadata.tern]
layer = "feature"      # app, feature, core, foundation or server
feature = "devices"    # feature crates only
part = "view"          # logic, view or interface; feature crates only
```

`scripts/check-layers.py` (Python 3, standard library only) reads `cargo metadata --format-version 1 --no-deps` and fails when a normal or build dependency between workspace crates:

- points up a layer (app > feature > core > foundation), or comes from a crate with no tag;
- goes from one feature to another feature's logic or view crate;
- goes from a logic or interface crate to a view crate, or from a logic crate to `tern-ui`;
- goes from `tern-server` to anything but `tern-protocol`, or from anything to `tern-server`.

A dev-dependency may also use another feature's logic crate for its `testing` fakes. Edges that break a rule today are listed one per line in `scripts/layers-allowed.txt` (`from -> to`); each stage deletes the lines it fixes, and the check fails on a listed edge that no longer exists, so the list only shrinks. The plan is done when the file is empty.

## Stages

One PR per stage, each on its own branch from the latest `main`, merged by squash after CI. A stage moves code without changing behavior, adding only the traits, actions and globals its interfaces need. Every stage:

- runs `cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `./scripts/check-colors.sh`, `./scripts/check-layers.py` (from stage 1), and `cargo build -p tern` on macOS (Linux CI skips `cfg(target_os = "macos")` code);
- runs `cargo clippy -p <crate> --all-targets -- -D warnings` for each new crate alone, since a library's public types meet lints a binary's do not;
- uses its own `CARGO_TARGET_DIR` and `TERN_KEYCHAIN=off`;
- moves files with `git mv`, updates every path and the docs that name them, and lists old path → new path in the PR;
- measures, before and after, on the `dev` profile with a warm target folder, twice each: the time of `cargo build -p tern` after adding a public function to one file of the moved feature; the time of that feature's logic tests (`cargo test -p <logic crate>`); and the time of `cargo build -p tern` after adding a public function to `crates/ui/src/look.rs`. Put the numbers and the crate graph (crates and their workspace edges) in the PR body;
- deletes the lines it fixes from `scripts/layers-allowed.txt`, updates the graph and marks the stage done on this page, and updates `CLAUDE.md`'s Layout when crates are added or renamed.

### 1. The check and link settings (done)

- **Scope:** add `[package.metadata.tern]` to every crate's `Cargo.toml` (today's crates: `tern` app; `tern-devices`, `tern-terminal`, `tern-git`, `tern-docker` feature logic; `tern-client` and `tern-backend` core; `tern-ui` and `tern-protocol` foundation; `tern-server` server). Write `scripts/check-layers.py`, list today's violations in `scripts/layers-allowed.txt`, and run the check in `.github/workflows/ci.yml` beside `check-colors.sh`.
- **Link settings:** measure `cargo build -p tern` after an edit with today's dev profile, with `[profile.dev] debug = "line-tables-only"`, and with a faster linker if one is available on macOS without new installs (for example `-C link-arg=-fuse-ld=lld` when `lld` is present, or Apple's default `ld-prime`). Keep a setting only if it shortens the edit loop and backtraces still name files and lines. Write down what was chosen and why, here and in the PR.
- **Done:** CI runs the check and passes; the allow list holds exactly today's violations; the timings and the chosen profile are recorded below.
- **Chosen:** today's dev profile, unchanged. Linking `tern` takes about 1.0 s of the 3.5 to 4.5 s an edit costs, and no setting tried shortened it (see Timings). `rust-lld`, the only lld on a stock Mac (it ships with the Rust toolchain), cannot read the `.tbd` files of the macOS 27.2 SDK and fails to link. Apple's `ld-prime` (ld-27106) is already the default linker, and `-Wl,-no_deduplicate` left the link at 1.0 s. `debug = "line-tables-only"` left it at 1.0 s too, since on macOS the dev profile's debug info stays in the object files (`split-debuginfo = "unpacked"`) and the linker never reads it; it would only cost the debugger its variables.

### 2. Foundation: `tern-text` (done)

- **Scope:** create `tern-text` (GPUI-free) with `Locale` from `crates/client/src/locale.rs` and a `pick(locale, &EN, &KO)` helper. Give `tern-ui` a `text` module with `locale(cx)` and `pick(cx, &EN, &KO)` on top of it, replacing `l10n::locale` and `ChosenLocale`/`SystemLocale` without changing behavior. `tern-client` and the feature crates take `Locale` from `tern-text`.
- **Done:** `tern-ui`'s text lookup no longer needs `tern-client` for `Locale`; nothing else changes.
- **Result:** `crates/client/src/locale.rs` moved to `crates/text/src/locale.rs`. `tern_ui::text` holds `SystemLocale`, `ChosenLocale`, `system_locale`, `locale(cx)` and `pick(cx, &EN, &KO)`; `l10n::strings` picks through `tern_text::pick`. No allow-list line goes yet: `tern-ui` still uses `tern-client` for the types its strings name, until each feature takes its strings.

### 3. Core: `tern-core` (done)

- **Scope:** rename `tern-client` to `tern-core` (crate and folder) and move into it the shared types the features need from each other: `pull_request::Tone` (from `tern-git`), the command output module `terminal` (from `tern-terminal`), the `cli` helpers (from the app's `docker.rs`), and `snooze::is_snoozed` (so `shell` no longer needs `snooze`). Merge `tern-backend`'s runner into Core as a generic call and subscribe if it can be done without changing behavior; otherwise leave `tern-backend` in Core and note it.
- **Done:** `tern-docker` no longer depends on `tern-git` or `tern-terminal`; the allow list loses those edges.
- **Result:** `crates/client` moved to `crates/core` (`tern-core`). `Tone` moved from `tern_git::pull_request` to `tern_core::tone`; `crates/terminal/src/terminal/` moved to `crates/core/src/terminal/`, and `tern-terminal` now uses it from Core; `is_executable`, `error_text` and `CheckError` moved from the app's `docker.rs` to `tern_core::cli`, and the app's `local_server.rs` uses that `CheckError` in place of its own copy; `snooze::is_snoozed` moved to `shell::is_snoozed`. `tern-backend` stays a separate Core crate: its runner names each feature's calls (`DeviceCall`, `SetupCall`, `ScheduledTaskCall`, the terminal calls) and uses `tern-devices` and `tern-terminal`, so Core could not take it without pointing up a layer, and a generic call and subscribe changes every caller. Stages 4 and 5 move the device stream and the terminal calls out of it, and the runner turns generic as they do. An edit to the command output now rebuilds everything above Core, as the shared types are meant to change rarely.

### 4. devices (done)

- **Scope:** `tern-devices` gains `device_stream` and `device_video` (from `tern-backend`, macOS only). Create `tern-devices-view` with `device_art`, `device_list`, `device_panel`, `device_setup`, `xcode`, `mac_app`, `mac_app_panel`, `place` and `pop_out` from `crates/app/src`, the device glue from `workspace/devices.rs`, its strings (`DeviceStrings`, `MacAppStrings` and the other device words in `l10n.rs`) in its own `text.rs`, its settings global (`device_frame`, `xcode_path`), and the `SetUpDevices` action. Its calls go through Core's call and subscribe, which this stage adds to `tern-backend` (stage 3 left the runner as it was). Add a `testing` feature with a fake device state, and an example that shows the device list on it.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** the app holds no device view or device string; `cargo run -p tern-devices-view --example <name>` opens; the allow list loses the device edges.
- **Result:** `crates/backend/src/device_stream.rs` and `device_video.rs` moved to `crates/devices/src/`. `tern-backend` gained `Backend::call` (a method and its input, answered on a oneshot), `Backend::subscribe` (a stream opened again on every connection, each item handed to the feature's state on the backend's thread) and `Backend::with` (work on that state, which lasts across connections until the backend stops); a feature's events reach the UI as `Event::Feature`, which it downcasts. `tern_devices::server` holds `DeviceCall`, `DeviceCallError`, `Watch` and `DeviceEvent`, and the device calls, the device state stream (`follow_state`, which the app calls as it starts a backend) and the hub stream on top of them, so `tern-backend` no longer uses `tern-devices`. `device_art`, `device_list`, `device_panel`, `device_setup`, `xcode`, `mac_app`, `mac_app_panel`, `place` and `pop_out` moved from `crates/app/src/` to `crates/devices-view/src/`, with the setup's dialog from `workspace/devices.rs`, the settings page's Xcode row (`xcode::setting`), the `SetUpDevices` action and a `prefs` global that the app sets in `prefs::install`. `DeviceStrings`, `MacAppStrings` and 33 other device words moved from `l10n.rs` to `crates/devices-view/src/text.rs`; five words other features show too (cancel, dismiss, more, choose, reset) are kept in both. The app's menus, palette, settings page and floating player read the device words there, and `keymap::Shortcut`'s label takes the locale so the device toggle's can. `tern-devices` has a `testing` feature (`testing::device_state`), and `cargo run -p tern-devices-view --example device_list` opens the list on it. The workspace's device state (`devices`, `device`, `user_devices`, `closed_device`) and `workspace/mini_player.rs` stay in the app: the floating player, the panel tabs and the thread selection all reach into them, so they move when the workspace hands each feature its state. `tern-devices`' tests now build `tern-core` and `tern-backend` before them.

### 5. terminal (done)

- **Scope:** `tern-terminal-view` with `terminal_view.rs` and the terminal glue from `workspace/terminals.rs`, its strings, its key context and actions (bound by the app's key map). Terminal calls go through Core. Example: a terminal view on a fake session, if it costs little. Also give command output a crate of its own below the features that share it: stage 3 put it in `tern-core`, so an edit to it rebuilt everything above Core.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/core/src/terminal/` moved to the new Core crate `tern-command-output` (`crates/command-output/src/lib.rs` and its modules), with `crates/terminal/src/command_output.rs` as its `view` module behind a `view` feature; it depends only on `tern-protocol`, and `tern-terminal` keeps its own `Rgb` alias, so an edit to it rebuilds only it, `tern-docker` and `tern`. It sits in Core, not Foundation, because it is a type two features share (rule 2), not part of the design system or the text framework. `tern-backend` gained `Backend::with_connection` (work on a feature's state with the connection that is up), `Backend::on_connect` (work at the start of this connection and each one after) and `Events::try_send`; `crates/backend/src/terminals.rs` moved to `crates/terminal/src/server.rs` on top of them, with the server's list of terminals, so the terminal streams reach the UI as `TerminalEvent` in `Event::Feature` and `tern-backend` no longer uses `tern-terminal`. The app calls `tern_terminal::server::follow` as it starts a backend. `crates/app/src/terminal_view.rs` moved to `crates/terminal-view/src/terminal_view.rs`, with the terminal commands (`ToggleTerminal`, `NewTerminal`, `CloseTerminal`, `NextTerminal`, `PreviousTerminal`) from `main.rs` and the drawer's height and resize edge from `workspace/terminals.rs` (`drawer.rs`). The ten terminal words moved from `l10n.rs` to `crates/terminal-view/src/text.rs`, and a shortcut group's heading takes the locale. `tern-terminal` and `tern-backend` have `testing` features (a shell's first snapshot, a backend with no server), and `cargo run -p tern-terminal-view --example terminal` opens a terminal's screen on them. The workspace's terminal state (`ServerTerminals`) and the drawer's layout stay in the app: the tabs, the thread selection and the focus moves all reach into the workspace, so they move when the workspace hands each feature its state.

### 6. git (done)

- **Scope:** `tern-git` gains the `git` CLI runner (`crates/app/src/git_cli.rs`). `tern-git-view` with `changes_panel`, `pull_request_panel`, the glue from `workspace/git.rs`, `git_actions.rs`, `pull_requests.rs` and `stash.rs`, its strings and the `CopyPullRequestNumber` action. Add `tern-git-interface` only for what docker's view needs. Example: the Changes tab on a recorded diff.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/app/src/git_cli.rs` moved to `crates/git/src/cli.rs` (`tern_git::cli`). `changes_panel` and `pull_request_panel` moved from `crates/app/src/` to `crates/git-view/src/`, with the `CopyPullRequestNumber` action. From the glue, the dialogs moved: the commit and push-to-default dialogs, the Git actions' icons and labels and a running action's label (`git_actions`, from `workspace/git_actions.rs`), the dialog that checks a pull request out (`checkout`, from `workspace/pull_requests.rs`), and the stash and drop dialogs with a stash's title, why a stash command is blocked and how the last one ended (`stash`, from `workspace/stash.rs`). Each dialog hands what it asked for to a callback the workspace gives it. 146 Git words moved from `l10n.rs` to `crates/git-view/src/text.rs`; seven words other features show too (cancel, choose path, copy path, copy link, open in tern, files changed, how long ago) are kept in both, and `show_changes_tooltip`, which only the conversation shows, stays in `l10n.rs`. The app's menus, key map, palette, panel tabs, sidebar and settings page read the Git words there. `tern-git` has a `testing` feature (`testing::turns`, `testing::turn_diff`) with patches recorded by `git diff` in a scratch repository, and `cargo run -p tern-git-view --example changes` opens the Changes tab on them. `tern-ui` no longer uses `tern-git` or `tern-protocol`. No `tern-git-interface` yet: the Docker tab is still in the app and draws a pull request's tone with `pull_request_panel::tone_color`, so stage 7 adds the interface when `tern-docker-view` needs it. The Git state of the thread on screen (`ThreadGit`), the stashes (`ThreadStashes`) and the Source Control tab's list, the new thread's branch picker (`DraftGit` in `workspace/git.rs`), the Git actions control and the pull request mark in the title bar stay in the workspace: they read the selected thread, the panel tabs and the Changes tab, so they move when the workspace hands each feature its state. The backend's Git calls (refs, status, Git actions, turn diffs, pull requests) stay in `tern-backend` too: they name only protocol types, so no layer rule asks for the move, and their events go to the workspace that keeps that state. The git CLI's setting row stays on the settings page, which draws it with the Docker and `t3` CLI rows.

### 7. docker (done)

- **Scope:** `tern-docker` gains the `docker` CLI runner (`crates/app/src/docker.rs`). `tern-docker-view` with `docker_panel.rs`, the glue from `workspace/docker.rs`, its strings and its settings global (`docker_cli`).
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/app/src/docker.rs` moved to `crates/docker/src/cli.rs` (`tern_docker::cli`), with the tokio features it runs the CLI with. `docker_panel` moved from `crates/app/src/` to `crates/docker-view/src/`, with a `prefs` global (`docker_cli` and how to save it) that the app sets in `prefs::install`. No `tern-git-interface`: the one thing the tab used of the Git views was `pull_request_panel::tone_color`, which turns Core's `Tone` into a theme color, and the tab keeps its own copy of those nine lines, as two features each keep a word they share, rather than add a crate and an edge for it. The interface leaves the target graph until a feature needs Git. 50 Docker words moved from `l10n.rs` to `crates/docker-view/src/text.rs`; retry, which the local server's setup shows too, and cancel, remove and close are kept in both, and the words every CLI setting shows (automatic, checking, cannot run, no file, not a program) stay in `l10n.rs` for the git and `t3` rows. The app's menus, key map, palette, panel tabs and settings page read the Docker words there. `tern-docker` has a `testing` feature (`testing::containers`, `testing::runtime` and `cli::Docker::detached`) with the containers `docker inspect` recorded for its tests, `DockerPanel::on` opens the tab on a runtime already started, and `cargo run -p tern-docker-view --example containers` opens the tab on the fake. `tern-ui` no longer uses `tern-docker`. The glue in `workspace/docker.rs` stays in the workspace: showing the tab reads the panel tabs and whether the server is on this Mac, and the thread's folders read the selected thread, the new thread's project and the shell's projects, so it moves when the workspace hands each feature its state. `ToggleDocker` stays in `main.rs` beside `ToggleDevices`, as only the app dispatches and handles it, and the docker CLI's setting row stays on the settings page with the git and `t3` rows, reading its words from `tern-docker-view`.

### 8. scheduled (done)

- **Scope:** `tern-scheduled` with `crates/core/src/scheduled_tasks.rs` and its tests; `tern-scheduled-view` with `crates/app/src/scheduled_tasks.rs`, `workspace/scheduled.rs`, `ScheduledStrings`, and its calls on Core. The settings page hosts its section.
- **Done:** as for devices.
- **Result:** `crates/core/src/scheduled_tasks.rs` and its tests moved to `crates/scheduled/src/schedule.rs` (`tern_scheduled::schedule`). `ScheduledTaskCall` moved from `tern-backend` to `tern_scheduled::server`, whose `call` sends each change through `Backend::call` and answers with the same error text, so the backend no longer has a scheduled task request. The scheduled task stream stays in the backend's session loop (`Event::ScheduledTasks`, `Event::ScheduledTasksUnavailable`), as it names only protocol types: on `Backend::on_connect` it would run in a task of its own, which a dropped connection ends with an error, and the app would then show the server as having no scheduled tasks until it reconnects. `crates/app/src/scheduled_tasks.rs` moved to `crates/scheduled-view/src/scheduled_tasks.rs`, with `ScheduledState`, `ScheduledTasksShown`, `TaskChoices` and `TaskProject` from `workspace/mod.rs` and `workspace/scheduled.rs` in `tern_scheduled_view::host`. The section reaches the workspace through `host::Host`, a global of functions the app sets at launch (`workspace::install_scheduled`): the backend, the task choices, a project's default model, a task's latest run thread, leaving the settings for a thread, and a project's default branch, which the app still reads with `tern_git::branches`, since a view crate may not use another feature's logic. The workspace keeps `show_scheduled`, opening the section, and `thread_title`, which the conversation reads. `ScheduledStrings` (67 words) moved from `l10n.rs` to `crates/scheduled-view/src/text.rs`; three words other features show too (cancel, save, and the delete dialog's button) are kept in both. The settings page, the palette and the mark on a message a schedule sent read the scheduled words there. The `OpenScheduledTasks` and `NewScheduledTask` actions stay in the app, which binds them to open its settings window. `tern-scheduled` has a `testing` feature (`testing::task_list`), and `cargo run -p tern-scheduled-view --example scheduled_tasks` opens the section on it. No allow-list line goes: the scheduled strings named no `tern-core` or `tern-docker` type.

### 9. providers (done)

- **Scope:** `tern-providers` (which already holds `claude_add`, `claude_switch`, `accounts` and `account_setup`) gains `models`, `model_picker`, `provider_settings`, `provider_status`, `usage_limits`, `claude_sign_in` and `claude_accounts` from `crates/core/src`; `tern-providers-view` with `provider_settings.rs`, `claude_accounts.rs`, `workspace/model_picker.rs`, `providers.rs`, `mcp_sign_in.rs`, the usage items of `status_bar.rs`, `ProviderStrings`; `tern-providers-interface` with what the composer needs of provider status.
- **Done:** as for devices.
- **Result:** `models`, `model_picker`, `provider_settings`, `usage_limits`, `claude_sign_in` and `claude_accounts` moved from `crates/core/src/` to `crates/providers/src/` with their tests. `ModelChoice` moved to `tern-providers-interface` (`crates/providers-interface/src/model_choice.rs`), which the scheduled tasks' form uses in place of `tern_core::models`; `tern_providers::models` re-exports it. `provider_status` stays in `tern-core`: `new_thread`, composer logic still in Core, picks a new thread's model with it, so it moves to the interface with the composer (stage 12). `crates/app/src/provider_settings.rs` and its `accounts` and `add_account` modules moved to `crates/providers-view/src/`, with the provider marks (`assets/providers`). The views reach the workspace through `host::Host`, a global of functions the app sets at launch (`workspace::install_providers`): saving, forgetting, setting up and checking a provider instance, and switching, adding, ordering, naming, forgetting and showing Claude accounts. `ProvidersState`, `SetupState`, `ProvidersShown`, `AccountsShown`, `AddShown` and `ClaudeAddShown` moved from `workspace/providers.rs` and `workspace/accounts.rs` to `host.rs`; `AddShown` holds the sign-in's terminal as an `AnyView`, since a view crate may not use another feature's view. The Claude account settings reach the views through a `prefs` global the app sets in `prefs::install`. `AccountError` moved from the app's account store to `tern_providers::claude_accounts`. The account switch a usage limit offers (`switch_control`) moved to `switch.rs`, and from `workspace/status_bar.rs` the usage item, its meter and share, a window's row and `provider_icon` moved to `usage.rs`. The settings page's segmented control (`choices`) moved to `tern_ui::look`, as the settings page and the Claude accounts card both draw it. `ProviderStrings` and `AccountStrings`, with the notice above the composer when its provider cannot run and its Refresh button, moved from `l10n.rs` to `crates/providers-view/src/text.rs`; five words other features show too (cancel, remove, choose, reset to automatic, and a path field's automatic) are kept in both, and `tern-ui` no longer names `NoticeKind`. The settings page, the composer's notice, the status bar and the automatic switch's notices read the providers' words there. `tern-providers` has a `testing` feature (`testing::providers`, `testing::claude_accounts`), and `cargo run -p tern-providers-view --example providers` opens the settings on them. Four parts stay in the app, with their words in `l10n.rs`: the model picker (`workspace/model_picker.rs`), which reads and changes the composer's model, the thread's settings and the server's favorites through the workspace; the status bar itself, its usage details, the banked resets and their dialogs, which read the active server's providers and refresh their limits through the workspace; the MCP sign-in (`workspace/mcp_sign_in.rs`), which tells the thread view's MCP notices how it goes and uses `tern_core::mcp`, the conversation's logic (stage 13); and the Claude account store (`claude_accounts.rs`), which keeps credentials with `saved`'s token store (stage 10). They move when the workspace hands each feature its state. No allow-list line goes: `tern-ui` still names `tern-core` types for other features' words, and `tern-docker`'s `Elapsed`.

### 10. servers (done)

- **Scope:** `tern-servers` with `servers`, `pairing`, `local_server`, `folders`, `project`, `activity` from `crates/core/src` and `saved.rs` from the app; `tern-servers-view` with `local_server.rs`, `workspace/connect.rs`, `local.rs`, `folder_browser.rs`, `presence.rs`.
- **Done:** as for devices.
- **Result:** `servers`, `pairing`, `local_server`, `folders` and `project` moved from `crates/core/src/` to `crates/servers/src/` with their tests, and the recorded `t3` CLI output from `crates/core/tests/fixtures/t3-cli` to `crates/servers/tests/fixtures/t3-cli`. From the app, `saved.rs` moved to `tern_servers::saved`, and `local_server.rs`, which runs the `t3` CLI and supervises the server tern starts, to `tern_servers::cli`, as stages 6 and 7 moved the `git` and `docker` CLI runners to their logic crates. `activity` stays in `tern-core`: the backend's session loop reports the window's presence on each connection, raced against the session, and Core cannot use a feature crate. The Claude account store maps the token store's refusal by hand, since `AccountError` and `StoreError` now live in two other crates. `workspace/connect.rs`, `local.rs`, `folder_browser.rs` and `presence.rs` moved from `crates/app/src/workspace/` to `crates/servers-view/src/`. The connect form's and the local server's functions are generic over `host::Host`, which the workspace implements in `workspace/connect.rs`: the form's and the local server's state, whether it follows a server, its notice, and connecting, following and dropping a server. The form's fields, error and pairing state moved into `connect::ConnectForm`; `LocalState`, `Phase`, `LocalSupervisor`, `finish_local_server` and `choose_cli` (from the settings page) into `local.rs`. `folder_browser::open` takes the backend and hands the workspace the browser that takes the server's answers, and `presence::Watcher` is told where its owner keeps it. The server settings reach the views through a `prefs` global the app sets in `prefs::install`. The connect form's words with the pairing and session errors, the local server's words with the retry stage 7 kept for it, the `t3` CLI's choose prompt and the folder browser's words moved from `l10n.rs` to `crates/servers-view/src/text.rs`; five words other features show too (cancel, connecting, choose path, add project and its prompt) are kept in both, and `tern-ui` no longer names `PairingError`. The local server's settings rows and the `t3` CLI row stay on the settings page, which draws them with the `git` CLI row and shares their words. `tern-servers` has a `testing` feature (`testing::local_look`), and `cargo run -p tern-servers-view --example connect` opens the connect form beside it. No allow-list line goes: `tern-ui` still names `tern-core` types for other features' words.

### 11. sidebar

- **Scope:** `tern-sidebar` with `sidebar/`, `pin_order`, `snooze`, `visits`, `title`, `archive`, `selection`, `undo`, `search` and the sidebar's commands from `command.rs`; `tern-sidebar-view` with `workspace/sidebar.rs`, `archive_page.rs` and the sidebar's part of `threads.rs`; `tern-sidebar-interface` with the thread actions other features offer.
- **Done:** as for devices.

### 12. composer

- **Scope:** `tern-composer` with `composer_menu`, `composer_attachments`, `attachments`, `drafts`, `dispatch`, `modes`, `new_thread`, `relocate` and the composer's commands; `tern-composer-view` with `thread_view/composer.rs`, `composer_menu.rs`, `attach.rs`, `queue.rs`. `provider_status` moves from `tern-core` to `tern-providers-interface`, since `new_thread` was the reason it stayed in Core (stage 9).
- **Done:** as for devices.

### 13. conversation

- **Scope:** `tern-conversation` with `thread/`, `timeline`, `work_log`, `user_message`, `tool_output`, `mcp`, `markdown`, `rewind`, `questions`, `context`, `message_rail`, `image_viewer`, `file_links` and the conversation's commands; `tern-conversation-view` with the rest of `thread_view/` and `file_panel.rs`; `tern-conversation-interface` with opening a thread or a link and a thread's title.
- **Done:** as for devices.

### 14. search and notifications

- **Scope:** `tern-search` and `-view` with `palette`, `project_search`, `file_picker`, `search_panel.rs`, `workspace/palette.rs`, `project_search.rs`; `tern-notifications` with `notifications`, `mutes` and the macOS notification code (`notifications.rs`, `user_notifications.rs`).
- **Done:** as for devices.

### 15. Finish

- **Scope:** `tern-core` holds only the connection, shell and shared state; `tern-ui` holds no feature string or type; the app holds only composition. Update this page and `CLAUDE.md`'s Layout to the final graph.
- **Done:** `scripts/layers-allowed.txt` is empty.

## Timings

Measured on the `dev` profile on an M1 Mac (8 cores) with a warm target folder. The edit adds a public function to one file, so the crate's API changes and everything above it rebuilds. "Build" is `cargo build -p tern`; "test" is building and running the tests that cover the file. Each figure is the range of two runs, except stages 5 and 6's (see below).

| Edit in | Build before | Build after | Test before | Test after | Split |
| --- | --- | --- | --- | --- | --- |
| a devices file | 4.5 to 7.1 s | 3.6 to 4.6 s | 4.5 to 5.8 s (`tern-client`) | 1.1 to 1.4 s (`tern-devices`) | devices logic |
| a terminal file | 5.9 to 7.0 s | 4.8 to 5.0 s | 5.1 to 6.3 s (`tern-client`) | 2.8 to 3.2 s (`tern-terminal`) | terminal logic |
| a git file (`diff.rs`) | 4.3 s | 3.9 to 4.2 s | 4.6 s (`tern-client`) | 1.3 to 3.0 s (`tern-git`) | git logic |
| `look.rs` | 3.3 to 3.6 s | 4.0 to 4.3 s | 3.1 to 3.3 s (`tern`) | 3.5 to 4.0 s (`tern`) | `tern-ui` |
| `backend.rs` | 3.5 to 4.0 s | 4.2 to 4.6 s | 3.2 to 3.4 s (`tern`) | 1.9 to 2.0 s (`tern-backend`, no tests) | `tern-backend` |
| an app view (`device_panel.rs`) | | 3.3 s | | 3.3 s (`tern`) | before the view crates |
| `locale.rs` | 4.9 to 7.9 s | 5.3 to 8.1 s | 4.0 to 5.5 s (`tern-client`) | 0.8 to 0.9 s (`tern-text`) | `tern-text` |
| command output (`terminal/mod.rs`) | 3.9 to 4.6 s | 5.1 to 6.4 s | 1.5 to 1.7 s (`tern-terminal`) | 4.8 to 5.0 s (`tern-core`) | `tern-core` (stage 3) |
| `docker/src/lib.rs` | 3.4 to 3.5 s | 3.6 to 4.2 s | 1.1 to 1.6 s (`tern-docker`) | 1.3 s (`tern-docker`) | `tern-core` (stage 3) |
| `timestamps.rs` | 4.7 to 4.8 s | 5.4 to 5.9 s | 4.1 to 4.3 s (`tern-client`) | 4.7 to 5.1 s (`tern-core`) | `tern-core` (stage 3) |
| `git/src/pull_request.rs` | 3.6 to 3.8 s | 3.8 to 5.7 s | 1.3 to 1.4 s (`tern-git`) | 1.6 s (`tern-git`) | `tern-core` (stage 3) |
| `look.rs` | 3.6 s | 3.6 s | 2.6 to 2.9 s (`tern`) | 3.0 to 3.1 s (`tern`) | `tern-core` (stage 3) |
| `devices/src/device.rs` | 4.9 to 5.8 s | 4.7 to 5.1 s | 1.6 to 3.3 s (`tern-devices`) | 2.2 to 9.0 s (`tern-devices`) | devices (stage 4) |
| `device_panel.rs` | 3.7 to 10.3 s | 4.1 to 4.9 s | 3.2 to 3.4 s (`tern`) | 6.7 to 21.2 s (`tern-devices-view`, no tests, builds the example) | devices (stage 4) |
| `backend/src/lib.rs` | 6.9 to 7.0 s | 13.9 to 14.5 s | | | devices (stage 4) |
| `look.rs` | 4.3 s | 6.5 to 7.7 s | 3.9 to 4.2 s (`tern`) | 6.8 to 8.5 s (`tern`) | devices (stage 4) |
| `git/src/diff.rs` | 6.1 s (5.0 to 33.3 s) | 5.1 s (4.2 to 6.0 s) | 1.3 s (1.3 to 7.5 s) (`tern-git`) | 1.3 s (1.3 to 2.6 s) (`tern-git`) | git (stage 6) |
| `changes_panel.rs` | 3.1 s (2.9 to 5.6 s) | 4.0 s (3.8 to 4.6 s) | 3.7 s (3.1 to 4.9 s) (`tern`) | 3.6 s (3.2 to 10.1 s) (`tern-git-view`, no tests, builds the example) | git (stage 6) |
| a Git word (`l10n.rs`, then `git-view/src/text.rs`) | 4.9 s (4.4 to 7.9 s) | 3.6 s (3.6 to 5.9 s) | | | git (stage 6) |
| `look.rs` | 4.3 s (4.3 to 5.0 s) | 4.7 s (4.6 to 6.3 s) | | | git (stage 6) |
| command output (`terminal/mod.rs`, now `command-output/src/lib.rs`) | 14.0 s (9.2 to 21.9) | 5.1 s (5.1 to 5.5) | 6.3 s (5.5 to 7.3, `tern-core`) | 1.8 s (1.7 to 1.8, `tern-command-output`) | terminal (stage 5) |
| `terminal/src/sessions.rs` | 7.5 s (6.5 to 12.4) | 4.5 s (3.8 to 10.9) | 2.1 s (1.4 to 2.5, `tern-terminal`) | 1.6 s (1.5 to 2.9, `tern-terminal`) | terminal (stage 5) |
| `terminal_view.rs` | 3.2 s (3.1 to 9.2) | 3.7 s (3.6 to 3.8) | | | terminal (stage 5) |
| `backend/src/lib.rs` | 5.8 s (5.7 to 6.9) | 5.2 s (5.1 to 5.8) | | | terminal (stage 5) |
| `look.rs` | 12.3 s (5.7 to 17.1) | 4.6 s (4.5 to 4.7) | 3.7 s (2.9 to 5.3, `tern`) | 3.2 s (3.1 to 3.3, `tern`) | terminal (stage 5) |
| `scheduled_tasks.rs` (core, then `scheduled/src/schedule.rs`) | 8.2 s (6.1 to 20.4) | 3.9 s (3.7 to 13.9) | 5.4 s (4.9 to 5.7, `tern-core`) | 2.1 s (1.9 to 2.2, `tern-scheduled`) | scheduled (stage 8) |
| `scheduled_tasks.rs` (app, then `scheduled-view`) | 6.3 s (6.1 to 13.8) | 5.6 s (5.4 to 11.1) | | | scheduled (stage 8) |
| a scheduled word (`l10n.rs`, then `scheduled-view/src/text.rs`) | 4.5 s (4.4 to 6.0) | 3.7 s (3.6 to 4.0) | | | scheduled (stage 8) |
| `look.rs` | 4.4 s (4.3 to 4.4) | 5.4 s (5.4 to 5.8) | | | scheduled (stage 8) |
| `provider_settings.rs` (core, then `providers/src/provider_settings.rs`) | 7.5 s (6.2 to 20.1) | 3.8 s (3.7 to 4.0) | 4.1 s (3.9 to 4.4, `tern-core`) | 1.9 s (1.6 to 1.9, `tern-providers`) | providers (stage 9) |
| `provider_settings.rs` (app, then `providers-view`) | 2.9 s (2.9 to 3.5) | 4.5 s (4.3 to 5.6) | | | providers (stage 9) |
| a provider word (`l10n.rs`, then `providers-view/src/text.rs`) | 5.6 s (5.2 to 13.5) | 4.8 s (4.3 to 11.5) | | | providers (stage 9) |
| `look.rs` | 5.7 s (4.8 to 15.3) | 6.5 s (5.7 to 17.9) | | | providers (stage 9) |
| `servers.rs` (core, then `servers/src/servers.rs`) | 18.1 s (17.9 to 24.9) | 16.2 s (14.7 to 22.5) | 4.1 s (4.1 to 4.2, `tern-core`) | 1.5 s (1.5 to 1.6, `tern-servers`) | servers (stage 10) |
| `folder_browser.rs` (app, then `servers-view`) | 11.8 s (6.0 to 16.9) | 15.2 s (3.6 to 15.5) | | | servers (stage 10) |
| a servers word (`l10n.rs`, then `servers-view/src/text.rs`) | 15.0 s (9.1 to 15.8) | 10.7 s (9.9 to 12.6) | | | servers (stage 10) |
| `look.rs` | 18.6 s (13.7 to 23.3) | 15.7 s (5.9 to 17.1) | | | servers (stage 10) |
| `docker/src/lib.rs` | 11.7 s (4.4 to 15.6) | 6.9 s (4.0 to 11.2) | 1.2 s (1.2 to 1.3, `tern-docker`) | 1.3 s (1.2 to 1.5, `tern-docker`, now with the CLI runner) | docker (stage 7) |
| the CLI runner (`app/src/docker.rs`, then `docker/src/cli.rs`) | 2.9 s (2.8 to 3.6); 8.3 s (3.8 to 15.2) | 3.9 s (3.8 to 5.8) | | | docker (stage 7) |
| `docker_panel.rs` | 9.8 s (3.6 to 12.1) | 3.9 s (3.5 to 5.5) | | | docker (stage 7) |
| a Docker word (`l10n.rs`, then `docker-view/src/text.rs`) | 6.2 s (5.9 to 6.6) | 4.3 s (4.3 to 5.2) | | | docker (stage 7) |
| `look.rs` | 5.9 s (5.4 to 7.7) | 5.8 s (5.1 to 5.8) | | | docker (stage 7) |

An edit that reaches the app costs about 3.4 s whatever file it is in. Splitting shortens the logic's test loop most. Moving a module down into Core does the opposite for it: stage 3's command output now rebuilds everything above Core and its tests run with Core's, so only types that rarely change go down.

Stage 4's figures were taken with Spotlight indexing (load average about 6), alternating `main` and the branch in one target folder, so they run higher than the rows above and the first run of a pair is often an outlier. What they show is the chain: an edit to `tern-backend` now rebuilds `tern-devices`, `tern-devices-view` and `tern` one after another, and an edit to `tern-ui` rebuilds `tern-devices-view` before `tern`, so both cost more than before. An edit inside a device view stays where it was, as `tern` still rebuilds after it.

Stage 6's figures are the median of three runs with the range in brackets, `main` and the branch in their own worktrees sharing one target folder. Spotlight was indexing again: the load average stayed above 3 for ten minutes of waiting and was 4.2 to 8.7 during the runs, so the first run of a series is often an outlier. An edit to a Git word now rebuilds `tern-git-view` and `tern` in place of `tern-ui`, the device views and `tern`, about a second less. An edit inside the Changes tab costs about a second more, as `tern-git-view` and then `tern` rebuild where `tern` alone did. Git logic and `look.rs` cost about the same.

Stage 7's figures are the median of three runs with the range in brackets, `main` (`eda1541`) and the branch in their own worktrees sharing one target folder, each tree built warm again before its own runs. Each run waited for the 1-minute load average to fall under 3, for at most ten minutes, while stage 8 built beside it; every run but two started under 3, and those two (the CLI runner after the move, at 4.4 and 20.9) were taken again in a second pass, where all six started under 3. The CLI runner's row shows both passes for "before"; the "after" figure is the second pass. The clear result is the Docker word: it now rebuilds `tern-docker-view` and `tern` in place of `tern-ui`, every view crate and `tern`, about two seconds less. An edit to the CLI runner now rebuilds `tern-docker`, `tern-docker-view` and `tern` where `tern` alone did, about a second more on a quiet machine, and its tests now run with `tern-docker`'s in 1.3 s. The "before" columns of `docker/src/lib.rs` and `docker_panel.rs` are noisy (one run of each near 4 s, the others 10 to 16 s), so they show no change beyond the noise; `look.rs` costs the same.

Stage 5's figures are the median of three runs, with the range in brackets. Each run waited until the 1-minute load average was under 3, but other builds on the machine, stage 6's measurements among them, pushed it up during some "before" runs (one to 8), so the "before" column is noisy; a second "before" pass, taken after the "after" runs, ran higher still (`look.rs` 32 to 61 s) and is left out. "Before" is `e3bdfb5`, `main` before stage 6 merged. The clear result is command output: its tests went from `tern-core`'s 5.5 to 7.3 s to 1.7 to 1.8 s in its own crate, and its edit no longer rebuilds `tern-core`, `tern-backend` and every feature above them. An edit to a terminal view now rebuilds `tern-terminal-view` before `tern`, so it costs a little more than when the view was in the app (3.5 to 3.6 s in the second pass against 3.6 to 3.8 s).

Stage 8's figures are the median of three runs with the range in brackets, alternating `main` and the branch, each worktree with a target folder of its own: sharing one, as stage 6 did, makes each tree rebuild what the other just built, since cargo names a workspace crate's build by its path inside the workspace. The runs waited for a load average under 3 and ran at 2.7 to 4.9, while other threads built. A schedule edit now rebuilds `tern-scheduled`, `tern-scheduled-view` and `tern` in place of `tern-core` and everything above it, and its tests run alone. A scheduled word rebuilds `tern-scheduled-view` and `tern` in place of `tern-ui` and the views under it. `look.rs` costs about a second more, as one more view crate rebuilds under the app.

Stage 9's figures are the median of three runs with the range in brackets, alternating `main` (`0401481`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and ran at 2.4 to 3.0. The first run of a series is often an outlier, as the series before it left other crates' builds in the cache. A provider logic edit now rebuilds `tern-providers`, `tern-providers-view` and `tern` in place of `tern-core` and everything above it, and its tests run alone. A provider word rebuilds `tern-providers-view` and `tern` in place of `tern-ui` and the views under it. An edit inside the settings costs about a second and a half more, as `tern-providers-view` and then `tern` rebuild where `tern` alone did, and `look.rs` about a second more, as one more view crate rebuilds under the app.

Stage 10's figures are the median of three runs with the range in brackets, alternating `main` (`679a77e`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and started at 1.9 to 3.0, but other threads' builds pushed the load up during the runs (it was above 30 just before), so every build ran three to four times as long as in stage 9 and the build columns are noise: a series' last run often fell back to stage 9's figures (3.6 s for the folder browser, 5.9 s for `look.rs`). The clear result is the tests: the servers logic's tests went from `tern-core`'s 4.1 s to 1.5 s in `tern-servers`, and its edit no longer rebuilds `tern-core` and everything above it. A servers word rebuilds `tern-servers-view` and `tern` in place of `tern-ui` and the views under it.

### Link settings (stage 1)

`cargo build -p tern` after adding a public function to the file, and its logic tests, with each setting in its own target folder. The link alone is the linker command `rustc` prints with `--print link-args`, run three times.

| Edit in | Today | `line-tables-only` | `-no_deduplicate` | Both | Test today |
| --- | --- | --- | --- | --- | --- |
| `devices/src/device.rs` | 4.4 to 4.5 s | 4.0 to 4.1 s | 4.0 to 5.3 s | 3.9 to 4.2 s | 1.1 s (`tern-devices`) |
| `terminal/src/sessions.rs` | 4.5 s | 4.3 to 4.4 s | 4.2 to 4.6 s | 4.1 to 4.4 s | 1.6 s (`tern-terminal`) |
| `git/src/diff.rs` | 4.2 to 4.5 s | 4.0 to 4.1 s | 3.9 to 4.2 s | 3.9 s | 1.2 to 1.3 s (`tern-git`) |
| `ui/src/look.rs` | 3.7 to 3.8 s | 3.6 to 3.8 s | 3.5 to 3.6 s | 3.4 to 3.7 s | 3.0 to 3.1 s (`tern`) |
| The link alone | 1.0 s | 1.0 s | 1.1 s | | |

The settings differ by less than two runs of the same setting do: alternating today's profile and `line-tables-only` four times gave 4.35 and 4.39 s for `diff.rs` and 3.85 and 3.88 s for `look.rs`. Tests moved by 0.1 s at most. The rest of an edit's cost is compiling the `tern` crate itself, so build time has to come from moving views out of the app (stages 4 to 14), not from the linker.
