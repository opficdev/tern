# CI

CI is tern's last line of defense. Whatever can break what a user installs is caught by CI, not by the person who installs a build, and not by a thread remembering to run something locally. A kind of break CI cannot catch is written down below, with who checks it instead.

`.github/workflows/ci.yml` runs on every pull request and on every push to `main`.

## The required check

`main` requires one status, `check`. It needs every other job but **harnesses** (see [Harnesses](#harnesses)), and it passes when each job the change needs passed and each job it does not need was skipped. A job that failed or was cancelled fails it. The ruleset names `check` only, so jobs can be added, split or renamed without touching the repository's settings.

## Jobs

Each job says what it guarantees once it passes.

- **changes** decides which jobs the change needs, from the paths it touches (`scripts/ci-changes.py`; see [When jobs run](#when-jobs-run)).
- **lint**: the code is formatted (`cargo fmt --check`), views take colors from the theme only (`scripts/check-colors.sh`, [ui](ui.md)), and crates depend on lower layers only (`scripts/check-layers.py`, [crates](crates.md)). Nothing compiles.
- **server**: `tern-server` and its `tern-server-*` crates pass clippy with `-D warnings` and every test on Linux (`cargo nextest`, then the doc tests). They do not use GPUI, so this job needs no system libraries.
- **client-clippy** and **client-test**: the other crates do the same on Linux, as two jobs side by side, with the system libraries GPUI's Linux backend links against (`scripts/ci-gpui-packages.sh`, which installs them while the cache restores).
- **macos-clippy**: the whole workspace passes clippy with `-D warnings` on macOS, which compiles every `cfg(target_os = "macos")` block.
- **macos-test**: the crates that have such code (`tern`, `tern-connections`, `tern-devices`, `tern-devices-view`, `tern-notifications-view`, `tern-ui`, `tern-server-files`) pass their tests on macOS, with `TERN_KEYCHAIN=off`.
- **upstream**, against upstream at `UPSTREAM_REF` installed with Node 26.13.1 and pnpm 12.14.0:
	- the provider bridge type checks with upstream's checker and compiler options (`scripts/check-bridge.sh`);
	- the bridge packs, and every module its chunks name beside themselves is in the pack (`scripts/bundle-bridge.sh`, which runs `bridge/scripts/check-pack.mjs`);
	- `tern-server --own` starts on a scratch base folder with the packed bridge, takes the app's session, and the bridge's provider registry answers `server.refreshProviders` (`scripts/smoke-server.mjs`).
- **harnesses**, not required yet: the differential harnesses in `crates/server/tests` (the `#[ignore]` tests that start a scratch upstream server) find no difference between own mode and upstream (`scripts/run-harnesses.sh`). They are split across ten Linux runners by how long each takes, two at a time on each, and the one that runs on macOS only has a macOS runner, see [Harnesses](#harnesses).
- **bundle**: `scripts/bundle-macos.sh` builds `tern.app` in release, as it ships, and the `tern-server` and bridge inside it start and answer (`scripts/smoke-server.mjs`).
- **check**: the required status above.

All Rust jobs build with `--locked`, and clippy runs with `-D warnings`.

## When jobs run

A push to `main` runs every job. A pull request runs the jobs its paths need (`scripts/ci-changes.py`):

| The change touches | Jobs |
| --- | --- |
| `docs/`, Markdown files, `LICENSE` | none; `check` passes at once |
| `crates/server`, `crates/server-*` | lint, server, macos-clippy, macos-test, upstream, harnesses |
| any other crate | lint, client-clippy, client-test, macos-clippy, macos-test |
| `bridge/`, `scripts/check-bridge.sh`, `scripts/run-harnesses.sh`, `scripts/smoke-server.mjs`, `scripts/fetch-upstream.sh` | upstream, harnesses |
| `bridge/pack.config.ts`, `bridge/scripts/`, `scripts/bundle-bridge.sh`, `UPSTREAM_REF` | upstream, harnesses, bundle |
| `scripts/bundle-macos.sh` | bundle |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.github/workflows/`, `scripts/ci-changes.py`, `scripts/ci-gpui-packages.sh` | every job |
| anything else | every job |

The heavy jobs run beside the others, not after them. **bundle** builds in release on macOS, which takes several minutes, so a pull request runs it only when it touches what packs the app or its dependencies; every push to `main` runs it. Install only a `main` commit whose CI passed.

## Harnesses

Each harness runs with only what it needs in its environment: `HOME`, `PATH`, `TMPDIR`, `LANG`, the time zone `Asia/Seoul`, and the harness's own variables. A runner's environment otherwise reaches upstream but not own mode's bridge, or the other way: GitHub's runners set `ANDROID_HOME`, which upstream's device support reads, and on Linux, Node names the UTC zone `UTC` where tern reads `Etc/UTC`. GitHub's Linux runners have no zsh, so a harness's scratch servers run bash there (`harness::login_shell`); with a login shell that does not exist, a terminal's first output depended on upstream's fallback and on timing.

**harnesses** is not in `check`'s `needs` yet: a required check that fails at random is not a last line of defense. A harness compares two servers that each run turns on their own clocks, and a busy runner shifts what lands first or makes a wait run out. Each such harness is to be fixed to wait on a condition or compare without the order, and **harnesses** joins `check` once none is left. Until then a failing harness shows on the pull request without blocking it, and a change to `crates/server` is read with its harness results.

A harness that fails runs once more, and one that passes then is reported as flaky, with a warning on the run and its first log. Seen on GitHub's Linux runners, to be fixed:

- `own_forks`, `own_requests`, `own_limit_stop`, `own_manual_continuation` and `own_imports` (which failed its retry too in two runs in a row): the same rows in both, at sequences that differ by which concurrent write came first, or own mode's snapshot taken before or after a write upstream's missed.
- `own_agent_threads`, `own_rollback` and `own_switch`: differences that a second run does not show.
- `own_mcp_sessions`: a run that does not settle within the harness's limit on a busy runner.

Two are skipped and run only when named (`scripts/run-harnesses.sh own_commands`); each comes back with its fix:

- `own_commands::differential`: own mode's `/compact` after a turn never ends since #284 (4bd4ef4a, provider-native subagents), and the harness waits five minutes for it.
- `own_steering::differential`: it steers a Replay turn before the agent's next frame, 250 ms later. On GitHub's runners, Linux and macOS, upstream takes longer than that to interrupt, so it stores one more frame of the turn every run, even with the runner to itself; it passes on a developer's Mac. It needs a Replay scenario that waits for the steer.

`own_workspace::terminals` runs on the macOS runner, not on Linux: on GitHub's Linux runners the terminal's shell starts and never prints, neither its prompt nor what is written to it, while the same test passes on macOS with zsh and with bash. It passed on the Linux runners for a while and then failed every run with the same code, so the cause is in the runner and not found yet. tern ships for macOS only.

## What stays manual

- **How the UI looks.** CI runs the views' logic, not their pixels. The coordinator compares light and dark screenshots with T3 Code before a UI pull request merges.
- **The harnesses' `measure` tests**, which time own mode and upstream in release builds and compare nothing, and runs with `TERN_RECORD`, which rewrite fixtures.
- **The two tests that write fixtures to `TERN_SEED_DIR`** (`crates/server-files/tests/reads.rs` and `refs.rs`), which record a seed rather than check one.
- **Real providers.** No job signs in to a provider or sends a paid model message; the harnesses run upstream's Replay agent and stand-ins.
- **Signing.** The bundle is signed ad hoc; signing with a certificate needs the developer's Keychain.

## Speed

A pull request's CI is the wall clock from its push to `check` passing. Jobs that do not depend on each other run on their own runners, so a change waits for its slowest job, not for the sum.

- Rust jobs restore a cache only `main` saves (`Swatinem/rust-cache`): each is hundreds of megabytes and the repository keeps 10 GB, so caches pull requests saved would push `main`'s out.
- The upstream checkout, installed, is cached by `UPSTREAM_REF` and saved by `main` too.
- Tests run with `cargo nextest`, which runs test binaries side by side.
- Clippy and the tests of the client and of macOS run as separate jobs, and the harnesses on eleven runners, so no job waits for another's build.
- The toolchain installs with the minimal profile (`rust-toolchain.toml`).

## Adding a check

When something broke that CI let through:

1. Find the cheapest check that fails on it: a test in the crate when it is logic, a script in `scripts/` when it is packing, shipping or a property of the repository.
2. Put it in the job whose inputs it needs, or in a new job when none fits; a new job goes in `check`'s `needs`.
3. Give the paths that can break it a rule in `scripts/ci-changes.py`, so pull requests that touch them run it.
4. Show it fails: push a commit that breaks it on the pull request, see the job fail, then drop the commit.
5. Say what it guarantees in [Jobs](#jobs) above.

A check that fails now and then is fixed or taken out the day it is seen: a last line of defense that cries wolf gets ignored.

