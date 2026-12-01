# Claude accounts

tern keeps several Claude accounts and switches the Claude Code CLI on this Mac between them. When one hits its usage limit, the user can switch to another and carry on in the same sessions, as signing out and back in with the CLI does. The logic is in `crates/core/src/claude_accounts.rs` and, for adding an account from the app, `crates/providers/src/claude_add.rs`; the file and Keychain work is in `crates/app/src/claude_accounts.rs`.

## Where Claude Code keeps its sign-in on macOS

Read from Claude Code 2.1.332 (`/opt/homebrew/Caskroom/claude-code@latest/<version>/claude`) and confirmed by Orca's `keychain` chunk.

- **The credential** is a generic password in the login Keychain:
  - service `Claude Code-credentials`, or `Claude Code-credentials-<hash>` when `CLAUDE_CONFIG_DIR` is set, where `<hash>` is the first 8 hex digits of the SHA-256 of that folder (NFC). `CLAUDE_SECURESTORAGE_CONFIG_DIR`, when set, takes the folder's place, and empty means no suffix.
  - account `$USER`, or `claude-code-user` when the name has characters other than letters, digits, `.`, `_` and `-`.
  - The CLI reads and writes it with `/usr/bin/security` (`find-generic-password -w`, and `add-generic-password -U -X <hex>` through `security -i`), so the item trusts `security`. tern uses the same tool, so neither the CLI nor tern triggers a Keychain prompt. Reading the item through the Security framework from tern would ask the user.
- **What the credential holds** is JSON with sections. The ones `claude auth logout` removes belong to the account: `claudeAiOauth` (the sign-in), `organizationUuid`, the `designOauth`, `chatHistoryOauth` and `cloudSessionsOauth` grants, the trusted device token, `enterpriseGateway` and the hybrid gateway entries. The rest stays with the config folder: MCP sign-ins (`mcpOAuth`), plugin secrets and the like.
- **Overflow.** A credential too long for `security -i` moves sections into encrypted items `<service>-overflow-a` or `-b`, with the key in the main item under `keychainOverflow`. The CLI only merges a section back when it was sealed for the sign-in the main item holds now, so swapping the sign-in in the main item leaves the folder's sections working and drops the old account's. When the sign-in itself was sealed (an empty `organizationUuid`), tern does not read it and asks the user to sign in again with the CLI.
- **The identity** is `oauthAccount` in `.claude.json`: `~/.claude.json`, or `$CLAUDE_CONFIG_DIR/.claude.json`. It names the account (`accountUuid`, `emailAddress`) and its organization (`organizationUuid`, `organizationName`), and the CLI shows it as the account signed in. The credential is what authenticates.

## How Orca does it

`orca account add/list/select/remove` manage accounts (`out/cli/accounts/*.js` in `/Applications/Orca.app/Contents/Resources/app.asar.unpacked`; the service is in `out/main/main-runtime.js` inside `app.asar`).

- Orca keeps **one config folder per account**. Adding one runs `claude auth login` with `CLAUDE_CONFIG_DIR` set to a new managed folder, and selecting an account launches new agents with that folder (`provenance: profile:<id>`). `system` means the CLI's own folder.
- Selecting applies to agents launched after it. Sessions live in each folder, so a session started under one account is not in another's folder.
- `usageLimitActions` offers "Switch account" when there are other accounts and "Add account…" (which opens the accounts settings) when there are none.

tern swaps **within one config folder** instead, because the user wants the same sessions to go on: `~/.claude` and its `projects/` stay, and only the sign-in changes, as when they sign out and in with the CLI.

## How upstream reads Claude's sign-in and limits

- `ClaudeProvider.ts` probes the CLI through the Agent SDK: `initializationResult()` gives the account and subscription, and the `get_usage` control request gives the limits (`claudeUsageLimits.ts` turns `five_hour` and `seven_day` into session and weekly windows, and model-scoped ones into windows for some models).
- `ClaudeDriver.ts` keeps the probe for 5 minutes (`CAPABILITIES_PROBE_TTL`) unless a refresh asks for `refreshModels`. tern asks for that after a switch, the path #134 added for a sign-in the CLI changed.
- The limits tern shows still come from the server. tern only remembers the last limits the server reported for each account while it was signed in.

## Does a running session pick up the new credential?

The CLI caches what it read from the Keychain for 30 seconds, then reads the item again on its next request. So a session that is running picks up the new account on a request after that, never in the middle of one. A turn a usage limit stopped has ended, so the next turn runs on whatever account is signed in by then. tern resumes a stopped turn 35 seconds after switching (`RESUME_AFTER`), so the session has dropped the old credential.

## What tern does

- **Accounts.** tern keeps the account the CLI is signed in to on its own: when the sign-in watch sees an `oauthAccount` it does not keep yet, it captures the account's sections of the credential and its `oauthAccount`, so signing in with `claude auth login` adds the account with no button. The list names it by the user's name for it, or else its email, organization or id. An account the user removes while the CLI is still signed in to it is not kept again until the CLI leaves it, by signing out or in to another account, and signs in to it again (`Accounts::should_keep` in `crates/client`). The sections go in tern's own Keychain items (service `tern-claude-accounts`, account the account id), and the list, with names and last known limits, in `claude-accounts.json` in tern's folder. With `TERN_KEYCHAIN=off` the sections go in `claude-credentials.json` there instead, as tokens do.
- **Adding an account from the app.** "계정 추가" in Claude Code's card (`tern_providers::claude_add`):
  1. Keep the account the CLI is signed in to now, as a switch does. If it cannot be kept (a sealed or broken sign-in), the sign-in does not start, since it would replace it.
  2. Open a terminal on the server with Claude Code's environment (`terminal.attach` with `providerInstanceId`, under upstream's onboarding thread `onboarding-agent-setup`) and type `claude auth login`, with the binary the user set. Upstream's server has no provider sign-in flow for Claude; its onboarding signs Claude in this way. The CLI opens the browser, and the user picks the other account there.
  3. When the sign-in watch sees the CLI on an account other than before, the terminal closes and tern keeps the new account 2 seconds later, once the CLI has written its credential as well as `.claude.json`. Signing out on the way is not an end. An account the user removed before is kept again, since adding it asked for it.
  4. tern asks whether to keep using it or switch back to the account before, which is a switch.
  - Cancelling, or the shell ending first, closes the terminal and reads the CLI's account itself half a second later. When the CLI has left the account it had, tern switches back to it, keeping the account it was on.
  - Automatic keeping waits while an account is being added, so the new account is kept once, whole.
- **Switching.**
  1. Capture the active account's credential back into tern's store, since the CLI refreshes and rotates its tokens while it is in use and tern's copy goes stale. An account signed in with the CLI that tern does not keep yet is kept, so a switch never loses a sign-in.
  2. Write the target's sections into the CLI's item, keeping the folder's sections.
  3. Write its `oauthAccount` into `.claude.json`, keeping the rest of the file. If that fails, the old credential goes back.
  4. Ask each connected server on this Mac to check its Claude providers again past its cache (`refreshModels`).
- **Automatic switching** is off by default. When a Claude window for every model reaches 100%, or a Claude turn fails with `usage_limit`, tern picks the account most likely to have room: one whose known windows have reset or with the lowest known use, then one it has not seen limits for. It switches, then resumes each stopped turn with upstream's Resume (`manualContinuationOfRunId`, which sends "Continue where you left off."), the way the user would by sending a message after switching. It waits a minute before switching again on its own. When no account has room, it says when the soonest one resets.
- **Manual switching.** The status bar's Claude card and the "Usage limit reached" row of a Claude run still stopped offer "계정 전환", a menu of the other accounts with the one most likely to have room first, or "계정 추가…" when there are none, which opens the settings' providers tab at Claude Code's accounts. They show whether or not the setting is on, so the user can pick an account themselves. A switch tern makes on its own says so in the sidebar notice, and so does a limit no account has room for.
- **Only for a server on this Mac.** The credential is on the computer the server runs on. For a remote server, tern says so instead of offering a switch.

## Testing

Never touch the real credential or `~/.claude.json`. Point `HOME` and `CLAUDE_CONFIG_DIR` at scratch folders, so the CLI's service gets a hash suffix that differs from the real one, and in a debug build set `TERN_CLAUDE_KEYCHAIN` to a scratch keychain file made with `security create-keychain`, so nothing reaches the login Keychain. Run tern with `TERN_KEYCHAIN=off`.

To test adding an account, run the scratch server with the same `HOME` and `CLAUDE_CONFIG_DIR`, and put a stub `open` (and a `claude` wrapper that puts it first on `PATH`) in a folder that the scratch `HOME`'s `.zshrc` puts first on `PATH`, since the terminal's login shell runs `path_helper` and `claude auth login` opens the browser with `open`. The real sign-in cannot finish in a test: write a fake credential into the scratch keychain and an `oauthAccount` into the scratch `.claude.json` to stand for it. A debug build with `TERN_NO_BROWSER` set prints the pages it would open, such as Codex's ChatGPT sign-in, instead of opening them.
