# Crates

tern is split into feature crates, as large iOS apps split into micro features (Tuist's µFeatures, as Toss uses them). A change rebuilds and tests only the crate it touches and the crates above it, and a feature can be built and run on its own. This page holds the model, the crate graph, what blocks each split, and the order of the splits. Change it when the plan changes.

## The model

A µFeature has five parts:

- **Interface**: the feature's public types and traits only. It compiles fast and has few dependencies.
- **Implementation**: the logic and its GPUI views. It depends on other features' interfaces, never on their implementations.
- **Testing**: fakes and fixtures other features can use.
- **Tests**: the feature's own unit tests.
- **Example**: a small program in `examples/` that runs the feature on its own, with fakes or a scratch server.

The `tern` binary is the composition root. It wires each implementation into the interfaces other features use, so feature crates never depend on each other's implementations, and cycles are broken by design.

## Shapes in Rust

Each crate has a cost: its own metadata, its own link of every test binary and example, and a longer dependency graph for cargo to schedule. So tern does not give every feature five crates.

- **A leaf is one crate**, `tern-<feature>`. Its interface is its public API, its testing part is a `testing` cargo feature, its tests are `#[cfg(test)]` modules, and its examples are in `examples/`.
- **Views sit in their own crate**, `tern-<feature>-view`, above the logic crate. The logic crate stays GPUI-free, so `cargo test -p tern-<feature>` builds and links without GPUI. A `view` cargo feature on the logic crate would save a crate, but cargo refuses it as soon as a shared crate between the two uses the logic: `tern-ui` (its text names Git and Docker types) and `tern-backend` (it runs the device and terminal calls) both do. `command_output` sat behind such a feature in `tern-terminal` until the view crates existed.
- **An interface crate is split off only when another feature needs it** and the implementation behind it would drag in more than the caller needs. The first one is the server interface (below). Until a second feature needs one, a feature has no separate interface crate.
- **Fixtures recorded from a real server** stay in `crates/protocol/tests/fixtures`, where every crate can read them.

## The crate graph

The target. `→` means "depends on"; every crate also depends on `tern-protocol`.

| Crate | Holds | GPUI | Depends on |
| --- | --- | --- | --- |
| `tern` (binary) | `main`, the workspace window, the settings page, prefs, the key map | yes | every crate below |
| `tern-conversation`, `-view` | thread state, timeline, work log, Markdown, questions, rewind; `thread_view` | view crate | `tern-client`, `tern-ui` |
| `tern-composer`, `-view` | drafts, attachments, `@` `/` `$` menu, dispatch, modes, new thread | view crate | `tern-client`, `tern-ui` |
| `tern-sidebar`, `-view` | sidebar rows, pins, snooze, visits, titles, archive, selection, undo, thread search | view crate | `tern-client`, `tern-ui` |
| `tern-providers`, `-view` | models, model picker, provider status and settings, usage limits, MCP, Claude sign-in and accounts | view crate | `tern-client`, `tern-ui` |
| `tern-scheduled`, `-view` | scheduled tasks and their settings form | view crate | `tern-client`, `tern-ui` |
| `tern-docker`, `-view` | containers, the `docker` CLI runner; Docker tab | view crate | `tern-terminal`, `tern-git`; the view also `tern-ui` |
| `tern-git`, `-view` | branches, changes, diff, Git actions, stashes, pull requests, the `git` CLI runner; Changes and pull request tabs | view crate | `tern-client`; the view also `tern-ui` |
| `tern-devices`, `-view` | devices, simulator frames, mini player, Xcode, Mac app mirroring; device tab and setup | view crate | the view: `tern-ui`, `tern-backend` |
| `tern-terminal`, `-view` | command output, terminal emulator and sessions; terminal view | view crate | the view: `tern-ui`, `tern-backend` |
| `tern-backend` | the server runner off the UI thread, the device stream and its video decoder | no | `tern-client`, `tern-devices`, `tern-terminal` |
| `tern-ui` | look, theme, icons, surfaces, the `Strings` table and its lookup | yes | gpui-kit, `tern-client`, `tern-git`, `tern-docker` |
| `tern-client` | the server interface: connection, pairing, servers, shell, thread core, `Locale`, commands | no | `tern-protocol` |
| `tern-protocol` | wire types | no | |

## What blocks each split

From the module graph of `crates/client` and `crates/app` at the time of writing.

**Leaves with no inbound edges in `tern-client`.** `device`, `device_frame`, `devices`, `mini_player`, `xcode` and `mac_app` use no other client module and no other client module uses them. `terminal` and `terminals` use only each other; `docker` uses `terminal`. These split without changes.

**`tern-git` reads the core.** `changes` reads a `Thread`, `branches` reads the `Shell`. Both stay in `tern-client`, so `tern-git` depends on it. `docker` uses `pull_request::Tone`, so `tern-docker` depends on `tern-git` for that type. (`changes` reads a `Thread` only in its tests.)

**`Strings` names every feature's types.** `l10n.rs` is one table and imports client types (`attachments`, `docker`, `git_actions`, `pairing`, `provider_status`, `sidebar`, `undo`) to name their variants. A view crate cannot depend on the binary for its text. Done in stage 3a: the whole table moved to `tern-ui`, which depends on those logic crates, below every view crate. It read the chosen language from `Prefs`; now the binary keeps `l10n::ChosenLocale` in step with `Prefs` (`prefs::install`). Later: each feature crate owns its sub-table, as `DeviceStrings`, `ProviderStrings` and `ScheduledStrings` already are, so a change to one feature's text rebuilds only that feature.

**The backend is one enum of every feature's calls.** `backend.rs` holds `DeviceCall`, `SetupCall`, `ScheduledTaskCall` and terminal calls, and owns the device stream, while `device_stream` sends `backend::Event` back. `backend.rs` uses no GPUI and nothing else from the app. Done in stage 3b: the runner, the device stream and the video decoder moved together to `tern-backend`, below the view crates, which breaks the cycle without changing code. Later: the server interface in `tern-client` offers a generic call and subscribe; each feature defines its own calls on it and its own event type, which the runner's `Event` wraps.

**The look reaches into the workspace.** `surfaces` reads `workspace::TOP_BAR_HEIGHT`. Done in stage 3a: the constant moved to `tern_ui::look`.

**Views call back into the workspace.** `thread_view` calls `workspace::open_link`, `open_thread`, `thread_title` and `link_menu`; settings sections read workspace state. Fix: GPUI actions and small traits in the caller's interface, implemented by the binary.

**Prefs mix the settings store and what views read.** Views read `prefs::get(cx)` for sizes, appearance and feature switches (such as `device_frame`). Fix: a view reads its own setting through a global its crate defines, which the binary keeps in step with `Prefs`.

**CLI helpers live in the Docker runner.** `git_cli` and `local_server` use `docker::is_executable`, `CheckError` and `error_text`. Fix: they move to a shared GPUI-free crate, or to `tern-client`.

## Stages

One PR per stage, leaves first. Each stage moves code without changing behavior, adds the crates' `Cargo.toml` files with workspace dependencies, and records rebuild and test times before and after in its PR.

1. Done: `tern-devices` and `tern-terminal`, the GPUI-free logic from `crates/client`, and from `crates/app` the one view that needs neither `Strings` nor the look (`command_output`, behind `view`). `tern-client` depends on `tern-terminal` until `docker` leaves it in stage 2.
2. Done: `tern-git` and `tern-docker`, their GPUI-free logic from `crates/client`. `tern-client` no longer depends on `tern-terminal`. The app's `git` and `docker` CLI runners (`git_cli.rs`, `docker.rs`) stay in the app for now: the settings page and `local_server` use them and their shared CLI helpers, and those areas wait for the work in flight (stage 3).
3. The leaves' views, in three PRs:
   - 3a, done: `tern-ui` with `look`, `theme` (and `themes/tern.json`), `assets`, `surfaces` and `l10n`.
   - 3b, done: `tern-backend` with `backend` (its root), `device_stream` and `device_video`.
   - 3c: `tern-devices-view`, `tern-terminal-view` (with `command_output`), `tern-git-view` and `tern-docker-view`, each view reading its settings through a global the binary keeps in step with `Prefs`; the `git` and `docker` CLI runners join their logic crates, and the shared CLI helpers move to `tern-client`.
4. `tern-scheduled`, `tern-providers`, `tern-sidebar`, `tern-composer`, `tern-conversation`, each with its views, after the backend and workspace fixes above.

## Timings

Measured on the `dev` profile on an M1 Mac (8 cores) with a warm target folder. The edit adds a public function to one file, so the crate's API changes and everything above it rebuilds. "Build" is `cargo build -p tern` after the edit; "test" is building and running the tests that cover the file. Each figure is the range of two runs.

| Edit in | Build before | Build after | Test before | Test after | Stage |
| --- | --- | --- | --- | --- | --- |
| a devices file | 4.5 to 7.1 s | 3.6 to 4.6 s | 4.5 to 5.8 s (`tern-client`) | 1.1 to 1.4 s (`tern-devices`) | 1 |
| a terminal file | 5.9 to 7.0 s | 4.8 to 5.0 s | 5.1 to 6.3 s (`tern-client`) | 2.8 to 3.2 s (`tern-terminal`) | 1 |
| a git file (`diff.rs`) | 4.3 s | 3.9 to 4.2 s | 4.6 s (`tern-client`) | 1.3 to 3.0 s (`tern-git`) | 2 |
| a docker file | | 4.3 to 4.4 s | | 1.3 to 2.2 s (`tern-docker`) | 2 |
| a client file (`snooze.rs`, not split) | | 4.7 to 4.8 s | | 4.3 to 5.1 s (`tern-client`) | after 2 |
| `look.rs` | 3.3 to 3.6 s | 4.0 to 4.3 s | 3.1 to 3.3 s (`tern`) | 3.5 to 4.0 s (`tern`) | 3a |
| `l10n.rs` | 3.4 s | 4.0 to 4.1 s | 3.1 to 3.2 s (`tern`) | 3.5 to 3.7 s (`tern`) | 3a |
| an app view (`device_list.rs`) | 3.5 to 3.6 s | 3.3 to 3.4 s | 2.7 to 3.3 s (`tern`) | 3.1 to 3.4 s (`tern`) | 3a |
| `backend.rs` | 3.5 to 4.0 s | 4.2 to 4.6 s | 3.2 to 3.4 s (`tern`) | 1.9 to 2.0 s (`tern-backend`, no tests yet) | 3b |
| `device_stream.rs` | 3.7 s | 4.4 to 4.7 s | 3.1 to 3.6 s (`tern`) | 2.0 to 2.1 s (`tern-backend`, no tests yet) | 3b |

Other builds ran on the Mac during the stage 1 runs (load average 16 to 26 on 8 cores), so expect noise. "Before" is the file in `crates/client`, tested with `cargo test -p tern-client`; docker was not measured before its split, so the client rows stand in for it.

Incremental compilation already keeps one edit short. An edit in the app costs about 3.4 s whatever file it is in, and most of that is linking the binary, which every edit that reaches the app pays. So splitting views shortens builds little, and moving a file the app reads into a crate below it (as `tern-ui` in 3a) adds about half a second for the extra crate. What a split does buy: the logic's test loop shrinks to the feature's own tests (stages 1 and 2), the crate graph has no cycles, and a feature can be built and run on its own. Each stage records the same table after it.
