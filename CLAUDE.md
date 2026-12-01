# tern

tern is an unofficial Rust + GPUI desktop client derived from the T3 Code source code. It targets macOS desktop only. Never use T3 Code's name, wordmark, logos or icons in the app or its assets (see the upstream TRADEMARK.md).

## Layout

- `crates/app`: the GPUI app (binary `tern`). UI comes from `gpui-kit`, which bundles a Zed GPUI snapshot and `gpui-component`.
- `crates/core` (`tern-core`): the connection to a server and the state kept from it, ported from `upstream/packages/client-runtime`, and the small types several features share (`tone`, `cli`). It has no GPUI dependency, so its tests run without a window. What no feature crate has taken yet is still here.
- `crates/command-output` (`tern-command-output`): command output, which the conversation and the Docker tab both show: the ANSI parsing and the styled lines, in Core but in a crate of its own so an edit to it rebuilds only the crates that show it. Its GPUI highlights sit behind the `view` feature.
- `crates/protocol`: wire types shared by client and server, ported from `upstream/packages/contracts`.
- `crates/devices` (`tern-devices`): device hub state, simulator frames, the floating player, Xcode lookup, Mac app mirroring, the device calls, and the device stream with its video decoder. GPUI-free; fakes behind the `testing` feature.
- `crates/devices-view` (`tern-devices-view`): the device tab, its setup, the device's screen, the Xcode setting, the Mac app tab, the pop-out window, and the device text (`text.rs`). `cargo run -p tern-devices-view --example device_list` shows the list on fakes.
- `crates/terminal` (`tern-terminal`): the thread's terminals, the emulator, and the terminal streams and calls (`server.rs`). GPUI-free; fakes behind the `testing` feature.
- `crates/terminal-view` (`tern-terminal-view`): a terminal's screen, the drawer's height and edge, the terminal commands and key context, and the terminal text (`text.rs`). `cargo run -p tern-terminal-view --example terminal` shows a terminal on a fake shell.
- `crates/git` (`tern-git`): the Git logic and the `git` CLI runner the stashes use. GPUI-free; a thread's recorded changes behind the `testing` feature.
- `crates/git-view` (`tern-git-view`): the Changes and Pull Request tabs, the Git action and stash dialogs, checking a pull request out, and the Git text (`text.rs`). `cargo run -p tern-git-view --example changes` shows the Changes tab on recorded changes.
- `crates/docker` (`tern-docker`): the Docker logic and the `docker` CLI runner (`cli.rs`). GPUI-free; a fake runtime with recorded containers behind the `testing` feature.
- `crates/docker-view` (`tern-docker-view`): the Docker tab, the docker CLI setting it reads, and the Docker text (`text.rs`). `cargo run -p tern-docker-view --example containers` shows the tab on recorded containers.
- `crates/scheduled` (`tern-scheduled`): scheduled tasks' schedules in words, their next runs, and the calls that change a task. GPUI-free; fake tasks behind the `testing` feature.
- `crates/scheduled-view` (`tern-scheduled-view`): the scheduled tasks settings section, its form, and their text (`text.rs`). `cargo run -p tern-scheduled-view --example scheduled_tasks` shows the section on fakes.
- `crates/providers` (`tern-providers`): the providers feature's logic: the models and the model picker's lists, the AI services settings, usage limits, the Claude Code CLI's sign-in and the Claude accounts, adding an account to an agent, and choosing the Claude account to switch to. GPUI-free; fake providers and accounts behind the `testing` feature.
- `crates/providers-view` (`tern-providers-view`): the AI services settings with the Claude accounts card, the account switch a usage limit offers, the status bar's usage items, and the providers' text (`text.rs`). `cargo run -p tern-providers-view --example providers` shows the settings on fakes.
- `crates/providers-interface` (`tern-providers-interface`): what other features use of the providers: `ModelChoice` and `modes`, which the scheduled tasks and the composer offer, and `provider_status`, which the composer checks.
- `crates/composer` (`tern-composer`): the composer's logic: drafts, attachments, the `@` `/` `$` menu, how a message goes to a run under way (`dispatch`), starting a new thread, moving a thread to another project (`relocate`), and the commands the composer sends (`command`). GPUI-free.
- `crates/composer-view` (`tern-composer-view`): what the composer takes in to attach (`intake`), the chips in its text, its menu's catalog, and the composer's text (`text.rs`). The card, its menu, its attachment strip and the queue still draw in the app's thread view. `cargo run -p tern-composer-view --example chips` shows the chips.
- `crates/conversation` (`tern-conversation`): the conversation's logic: the open thread's state as its stream builds it (`Thread`), the timeline and work log, messages, tool output, MCP notices and sign-ins, Markdown, rewinds, questions, the context meter, the message rail, the image viewer's zoom, links to files with their menu, and the commands the conversation sends (`command`). GPUI-free.
- `crates/conversation-view` (`tern-conversation-view`): the images the conversation shows and their menu, the image viewer, code blocks, the file panel, and the conversation's text (`text.rs`). They reach the thread view through `images::ImageHost`. The thread view itself, with its rows, approvals, questions and the composer's card, stays in the app's `thread_view/`. `cargo run -p tern-conversation-view --example images` shows images, a code block and the file panel.
- `crates/conversation-interface` (`tern-conversation-interface`): what other features use of the conversation: a message waiting for the run under way (`QueuedMessage`) and the attachments a message carries, which the composer's commands take.
- `crates/servers` (`tern-servers`): the servers feature's logic: the servers tern follows, pairing, the server on this Mac and the `t3` CLI that runs it (`cli`), a server's folders, the project changes, and the saved servers with their tokens in the Keychain (`saved`). GPUI-free; a server found on this Mac behind the `testing` feature.
- `crates/servers-view` (`tern-servers-view`): the connect form, what it says about the server on this Mac and starting one, the folder browser, the window's presence, and the servers' text (`text.rs`). The workspace hands them its state through `host::Host`. `cargo run -p tern-servers-view --example connect` shows the form beside a fake server.
- `crates/sidebar` (`tern-sidebar`): the sidebar's list, its groups and order, pins, snoozes, settles and their undo, the archive, the picked threads, title regeneration, visits, the message search and the commands the sidebar sends. GPUI-free; a fake server's threads behind the `testing` feature.
- `crates/sidebar-view` (`tern-sidebar-view`): a thread's card in the sidebar, its project badge and status, the shelf headings, and the sidebar's text (`text.rs`). `cargo run -p tern-sidebar-view --example cards` shows the list on fakes.
- `crates/sidebar-interface` (`tern-sidebar-interface`): what other features use of the sidebar: the actions that open the threads it lists first, whose shortcuts the command palette shows.
- `crates/search` (`tern-search`): the command palette's ranking of commands, threads and projects, and the text search of a thread's folder. GPUI-free; a fake project's files behind the `testing` feature. The file picker's matching stays in `tern_core::file_picker`, which the composer's `@` menu uses too.
- `crates/search-view` (`tern-search-view`): the command palette and the file picker, which open over a `palette::Host` the workspace implements, the Search tab, and search's text (`text.rs`). `cargo run -p tern-search-view --example search` shows them on fakes.
- `crates/notifications` (`tern-notifications`): which thread changes notify, and the muted threads' file. GPUI-free.
- `crates/notifications-view` (`tern-notifications-view`): the macOS notifications, the muted threads the window reads and changes, the setting the app keeps in step, and the notifications' text (`text.rs`).
- `crates/backend` (`tern-backend`): runs the server connection off the UI thread, with a generic call and subscribe a feature sends its own calls and streams through, and work on the connection at its start (`on_connect`) or at once (`with_connection`). GPUI-free.
- `crates/text` (`tern-text`): the languages tern speaks (`Locale`) and picking a table of text by them. GPUI-free.
- `crates/ui` (`tern-ui`): the look shared by every view: theme, controls, icons, surfaces, the language a window shows (`text.rs`), and the English and Korean text no feature crate has taken yet (`l10n.rs`).
- Crates follow four layers (App, Feature, Core, Foundation) as µFeatures. The rules, the target graph and the remaining stages are in `docs/crates.md`.
- `crates/server`: the Rust port of `upstream/apps/server`. It starts as a proxy in front of the upstream server and takes features over one at a time; the plan is in `docs/server.md`.
- `UPSTREAM_REF`: the `opficdev/t3code` commit SHA that is the porting baseline.
- `upstream/`: gitignored shallow checkout of that commit. Fetch it with `./scripts/fetch-upstream.sh`. It is not a submodule, because upstream carries gitlinks without `.gitmodules` entries and a recursive submodule clone fails.

## Porting

- Treat `upstream/` as read-only reference. Never edit files in it.
- Until a server feature is ported, the client talks to the upstream Node server. Replace server features one at a time without breaking the client.
- Port a type or feature only when tern needs it. Do not mirror whole upstream packages up front.
- Never run an upstream server against `~/.t3/userdata`. It is the developer's live T3 Code database. Use a separate base dir for test data.
- To run the upstream server for a test, install once in `upstream/` with Node 26.13.1 and pnpm 12.14.0 (`pnpm install --frozen-lockfile`), then run `node apps/server/src/bin.ts serve --base-dir <scratch dir> --host 127.0.0.1 --port <port>`. Get a bearer token with `node apps/server/src/bin.ts auth session issue --base-dir <same dir> --token-only`.
- `TERN_SERVER=ws://127.0.0.1:<port> TERN_TOKEN=<token> cargo run -p tern-core --example shell` prints that server's projects and threads.
- Files under `crates/protocol/tests/fixtures` are frames recorded from a real upstream server. Record new ones instead of writing JSON by hand, and replace local paths before committing.
- Bump the baseline in its own commit: `./scripts/fetch-upstream.sh --bump`, then `chore(upstream): bump to <sha>`.

## UI

- Build the UI as T3 Code does. Follow the Orca app only where `docs/ui.md` says the user asked for it.
- External tools and SDKs are found automatically, and the user can always set their path. See `docs/integrations.md`.
- Claude accounts and switching between them are in `docs/accounts.md`. Never touch the real Claude credential while testing.
- Korean text reads as a Korean app would say it, not as a translation. The rules are in `docs/l10n.md`.

## Commands

- Run: `cargo run -p tern`. It pairs on its own with the T3 server running on this Mac, found in `T3CODE_HOME` or `~/.t3`, and can start one with the `t3` CLI. Otherwise it shows a connect form: paste the pairing link `t3 pair` prints, or a server address and code. To test it, point `HOME` or `T3CODE_HOME` at a scratch folder, never the live one, and set `TERN_KEYCHAIN=off` so it keeps tokens in that folder instead of the login Keychain. The session token is saved in `~/Library/Application Support/tern/server.json`. For development, `TERN_SERVER` (such as `ws://127.0.0.1:3773`) and `TERN_TOKEN` override it.
- Check before pushing: `cargo fmt --all` and `cargo clippy --workspace --all-targets --locked -- -D warnings`, then `cargo test --workspace --locked`.
- There are no git hooks, on purpose. Do not add any.

## CI

- CI runs on `ubuntu-latest` (fmt, clippy with `-D warnings`, test).
- Linux CI does not compile `cfg(target_os = "macos")` code. Build and run such changes locally on macOS.
- If CI needs another system library for GPUI's Linux backend, add it to the apt step in `.github/workflows/ci.yml`.
- Dependabot opens grouped monthly PRs for cargo and GitHub Actions. `gpui-kit` gets its own group because its API can change between releases.

## Versions and releases

- Versions are `0.YYYYMMDD.N`: the release date, then the release count for that day starting at 0. Tags add a `v` prefix (`v0.20261130.0`).
- Bump with `./scripts/bump-version.sh`. It updates `Cargo.toml` and `Cargo.lock`. Do not edit the version by hand.
- There is no CD. `./scripts/bundle-macos.sh` builds `tern.app` in the release folder of cargo's target directory, and `--install` copies it to `/Applications`.

## Git

- `main` takes changes through PRs only, merged by squash. The PR title becomes the commit title.
- Split a PR's commits into logical steps. See `docs/git.md`.
- Branches: `feat/...`, `fix/...`, `chore/...`.
- PR titles follow Conventional Commits with a crate scope, like upstream: `feat(app): ...`, `fix(protocol): ...`.
- Commit `Cargo.lock`. CI builds with `--locked`.
- Do not create remote repositories, push, or change repository settings unless explicitly asked.
