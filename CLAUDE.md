# tern

tern is an unofficial Rust + GPUI desktop client derived from the T3 Code source code. It targets macOS desktop only. Never use T3 Code's name, wordmark, logos or icons in the app or its assets (see the upstream TRADEMARK.md).

## Layout

- `crates/app`: the GPUI app (binary `tern`). UI comes from `gpui-kit`, which bundles a Zed GPUI snapshot and `gpui-component`.
- `crates/client`: the connection to a server and the state kept from it, ported from `upstream/packages/client-runtime`. It has no GPUI dependency, so its tests run without a window.
- `crates/protocol`: wire types shared by client and server, ported from `upstream/packages/contracts`.
- `crates/server`: the Rust port of `upstream/apps/server`.
- `UPSTREAM_REF`: the `opficdev/t3code` commit SHA that is the porting baseline.
- `upstream/`: gitignored shallow checkout of that commit. Fetch it with `./scripts/fetch-upstream.sh`. It is not a submodule, because upstream carries gitlinks without `.gitmodules` entries and a recursive submodule clone fails.

## Porting

- Treat `upstream/` as read-only reference. Never edit files in it.
- Until a server feature is ported, the client talks to the upstream Node server. Replace server features one at a time without breaking the client.
- Port a type or feature only when tern needs it. Do not mirror whole upstream packages up front.
- Never run an upstream server against `~/.t3/userdata`. It is the developer's live T3 Code database. Use a separate base dir for test data.
- To run the upstream server for a test, install once in `upstream/` with Node 26.13.1 and pnpm 12.14.0 (`pnpm install --frozen-lockfile`), then run `node apps/server/src/bin.ts serve --base-dir <scratch dir> --host 127.0.0.1 --port <port>`. Get a bearer token with `node apps/server/src/bin.ts auth session issue --base-dir <same dir> --token-only`.
- `TERN_SERVER=ws://127.0.0.1:<port> TERN_TOKEN=<token> cargo run -p tern-client --example shell` prints that server's projects and threads.
- Files under `crates/protocol/tests/fixtures` are frames recorded from a real upstream server. Record new ones instead of writing JSON by hand, and replace local paths before committing.
- Bump the baseline in its own commit: `./scripts/fetch-upstream.sh --bump`, then `chore(upstream): bump to <sha>`.

## Presenting UI

T3 Code shows some screens as overlays and others beside the sidebar, with no rule. tern follows the Orca app instead. Pick the kind by what the screen is for, and keep every screen of a kind the same.

- **Page:** a destination of its own, such as settings, the archive or usage. It replaces the main area and remembers the view it replaced. Esc or a Back control returns to that view. Settings also replaces the sidebar with its own section list and search.
- **Right panel:** about the thread on screen, such as a file, a diff, a device or a pull request. It opens beside the conversation and keeps it in view. There is one panel area, with a tab per open item.
- **Dialog:** a short task or a confirmation, such as renaming, deleting, adding a project or picking a folder. It is centered with a dimmed backdrop, and Esc or Cancel closes it.
- **Palette:** a quick picker, such as commands, files or threads. It opens near the top center, filters as you type, and Esc closes it.
- **Popover or menu:** a small choice anchored to the control that opened it, such as a model, a mode, a snooze or a context menu.

## Commands

- Run: `cargo run -p tern`. Without a saved server it shows a connect form: paste the pairing link `t3 pair` prints, or a server address and code. The session token is saved in `~/Library/Application Support/tern/server.json`. For development, `TERN_SERVER` (such as `ws://127.0.0.1:3773`) and `TERN_TOKEN` override it.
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
- There is no CD. `./scripts/bundle-macos.sh` builds `target/release/tern.app`, and `--install` copies it to `/Applications`.

## Git

- `main` takes changes through PRs only, merged by squash. The PR title becomes the commit title.
- Branches: `feat/...`, `fix/...`, `chore/...`.
- PR titles follow Conventional Commits with a crate scope, like upstream: `feat(app): ...`, `fix(protocol): ...`.
- Commit `Cargo.lock`. CI builds with `--locked`.
- Do not create remote repositories, push, or change repository settings unless explicitly asked.
