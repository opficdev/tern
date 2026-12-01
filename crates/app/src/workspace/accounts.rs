//! The Claude accounts tern keeps, as the settings, the status bar and a
//! usage limit notice reach them, and switching on a limit by itself. What
//! to switch to and when is decided in `tern_providers::claude_accounts` and
//! `tern_providers::claude_switch`.

use tern_protocol::ids::RunId;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::UsageLimits;
use tern_providers::claude_accounts::{self as logic, Account, Accounts, AutoSwitch, Offer};
use tern_providers::claude_add::{self as add, AddClaude, Choice, Kept, Phase};
use tern_providers::claude_switch::{
    self as switching, Move, Next, Pending, ReturnToFirst, Situation, Strategy,
};
use tern_providers::provider_settings::{self, Service};

use super::*;
use crate::claude_accounts::{self as store, AccountError, Cli};
use tern_terminal_view::{TerminalEvent, TerminalView};

/// How long tern waits after the CLI names the new account before keeping
/// it, so the CLI has written its credential as well as `.claude.json`.
const KEEP_ADDED_AFTER: std::time::Duration = std::time::Duration::from_secs(2);
/// How long tern waits after ending the sign-in before reading which
/// account the CLI is on, so a sign-in that was finishing has finished.
const SETTLE_AFTER_CANCEL: std::time::Duration = std::time::Duration::from_millis(500);

/// The driver of Claude Code providers.
pub(super) const CLAUDE: &str = "claudeAgent";

/// What the workspace keeps of the accounts.
#[derive(Default)]
pub(super) struct ClaudeAccounts {
    /// The accounts kept, once read.
    list: Option<Accounts>,
    /// The account the CLI is signed in to, as the sign-in watch last saw.
    signed_in: Option<String>,
    /// Whether the watch looked yet.
    watched: bool,
    /// The sign-in tern last tried to keep on its own, so a failure is told
    /// once.
    kept_tried: Option<String>,
    /// A step on its way, which the controls wait for.
    busy: bool,
    error: Option<AccountError>,
    auto: AutoSwitch,
    /// A switch away from a limit that waits for the Claude turns running
    /// to end, with the runs to resume after it.
    pending: Pending<(ServerKey, ThreadId, RunId)>,
    /// Going back to the first account once its limit resets.
    back: ReturnToFirst,
    /// The account the user switched to while Claude turns ran, which they
    /// pick up from their next request, until those turns end.
    running_notice: Option<String>,
    /// When tern last said it carries on with every account at its limit,
    /// so it says it once.
    told_all_limited: Option<Option<Timestamp>>,
    /// Since when every account was at its limit when tern last closed, as
    /// the accounts were saved, until the wait is taken back or over.
    restored: Option<Timestamp>,
    /// The servers on this Mac whose first look at their threads came, whose
    /// runs a limit stopped wait again when tern closed waiting.
    to_restore: Vec<ServerKey>,
    /// Looking again when the soonest account resets, with every account at
    /// its limit.
    _wake: Option<(Timestamp, Task<()>)>,
    /// Out of App Nap while every account is at its limit.
    _awake: Option<crate::app_nap::Awake>,
    _resume: Option<Task<()>>,
    /// Adding an account from the app, while it lasts.
    adding: Option<Adding>,
    /// Keeping the account a sign-in added, which outlives the adding.
    _keep_added: Option<Task<()>>,
}

/// Adding a Claude account from the app: the decisions, and the terminal
/// on the server that runs `claude auth login`.
struct Adding {
    flow: AddClaude,
    terminal: Option<AddTerminal>,
}

struct AddTerminal {
    server: ServerKey,
    id: String,
    view: Entity<TerminalView>,
    _events: Subscription,
}

/// Adding a Claude account, where Claude Code's card reads it.
#[derive(Clone, Default)]
pub struct ClaudeAddShown(pub Option<AddShown>);

impl Global for ClaudeAddShown {}

#[derive(Clone)]
pub struct AddShown {
    pub phase: Phase,
    pub terminal: Option<Entity<TerminalView>>,
    /// The name of the account signed in before.
    pub previous: Option<String>,
    /// The name of the account added, once tern keeps it.
    pub added: Option<String>,
    pub can_go_back: bool,
}

/// The accounts, where the settings, the status bar and the thread read
/// them.
#[derive(Debug, Clone, Default)]
pub struct AccountsShown {
    pub accounts: Vec<Account>,
    /// The account the CLI is signed in to.
    pub signed_in: Option<String>,
    /// Whether the active server runs on this Mac.
    pub local: bool,
    pub busy: bool,
    pub error: Option<AccountError>,
    /// The active server's Claude runs a usage limit stopped, whose notices
    /// offer a switch.
    pub limited_runs: std::collections::HashSet<RunId>,
    /// Whether a switch away from a limit waits for Claude turns to end.
    pub waiting: bool,
    /// Every account is at its limit, with when tern carries on if an
    /// account says when it resets.
    pub all_limited: Option<Option<Timestamp>>,
    /// The account the user switched to while Claude turns ran, until they
    /// end.
    pub running_notice: Option<String>,
}

impl Global for AccountsShown {}

impl AccountsShown {
    /// What to offer about a Claude limit on the active server.
    pub fn offer(&self) -> Offer {
        let accounts = Accounts {
            accounts: self.accounts.clone(),
            ..Accounts::default()
        };
        logic::offer(self.local, &accounts, self.signed_in.as_deref())
    }

    /// The accounts other than the one signed in, the one `strategy` picks
    /// first, then the user's order.
    pub fn others(&self, strategy: Strategy) -> Vec<&Account> {
        switching::others(
            &self.accounts,
            self.signed_in.as_deref(),
            Timestamp::now(),
            strategy,
        )
    }
}

/// What [`Workspace::run_auto_switch`] decided.
enum Decided {
    /// Switch to the account, resume the runs, and whether it goes back to
    /// the first account.
    Switch(String, Vec<(ServerKey, ThreadId, RunId)>, bool),
    /// Resume the runs on the account in use.
    Resume(Vec<(ServerKey, ThreadId, RunId)>),
    /// Every account is at its limit, with when tern looks again.
    Wait(Option<Timestamp>),
}

/// Why tern switches accounts, which says what the notice tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The user picked the account.
    Hand,
    /// The account in use hit its limit.
    Limit,
    /// The first account's limit reset.
    Back,
}

/// Whether `thread` runs on a Claude provider of `config`.
fn is_claude(thread: &ThreadShell, config: Option<&ServerConfig>) -> bool {
    let instance = thread
        .provider_instance_id
        .as_deref()
        .or_else(|| thread.model_selection.0.get("instanceId")?.as_str());
    let Some(instance) = instance else {
        return false;
    };
    config.is_some_and(|config| {
        config.providers.iter().any(|provider| {
            provider.instance_id == instance && provider.driver.as_deref() == Some(CLAUDE)
        })
    })
}

/// The Claude providers of `config` that sent limits.
fn claude_limits(config: &ServerConfig) -> impl Iterator<Item = &ServerProvider> {
    config.providers.iter().filter(|provider| {
        provider.driver.as_deref() == Some(CLAUDE) && provider.usage_limits.is_some()
    })
}

impl Workspace {
    /// Reads the accounts kept, off the UI thread.
    pub(super) fn load_claude_accounts(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx.background_spawn(async move { store::load() }).await;
            let _ = this.update(cx, |this, cx| {
                this.claude.back = ReturnToFirst::loaded(&list.accounts);
                // Read before limits come in over the saved ones.
                this.claude.restored = switching::waiting_when_saved(&list.accounts);
                this.claude.list = Some(list);
                this.restore_claude_wait(cx);
                this.record_shown_limits(cx);
                this.show_accounts(cx);
                this.keep_claude_sign_in(cx);
            });
        })
        .detach();
    }

    /// Shows the accounts where the settings, the status bar and the
    /// thread read them.
    pub(super) fn show_accounts(&mut self, cx: &mut Context<Self>) {
        // With no server yet, the sign-in is still this Mac's.
        let local = self
            .servers
            .active_key()
            .is_none_or(|key| local_server::is_loopback(key.origin()));
        let limited_runs = self
            .servers
            .active()
            .map(|server| server.limited_runs.runs().cloned().collect())
            .unwrap_or_default();
        let claude = &self.claude;
        let name = |id: &str| {
            claude
                .list
                .as_ref()
                .and_then(|list| list.get(id))
                .map(|account| account.name().to_owned())
        };
        let adding = claude.adding.as_ref().map(|adding| {
            let phase = adding.flow.phase().clone();
            AddShown {
                added: match &phase {
                    Phase::Finished { added } => name(added),
                    _ => None,
                },
                previous: adding.flow.previous().and_then(name),
                can_go_back: adding.flow.can_go_back(),
                terminal: adding
                    .terminal
                    .as_ref()
                    .map(|terminal| terminal.view.clone()),
                phase,
            }
        });
        cx.set_global(ClaudeAddShown(adding));
        cx.set_global(AccountsShown {
            accounts: claude
                .list
                .as_ref()
                .map(|list| list.accounts.clone())
                .unwrap_or_default(),
            signed_in: claude.signed_in.clone(),
            local,
            busy: claude.busy,
            error: claude.error.clone(),
            limited_runs,
            waiting: claude.pending.is_limited(),
            all_limited: claude.pending.all_limited(),
            running_notice: claude.running_notice.clone(),
        });
        cx.notify();
    }

    /// Takes in the account the sign-in watch found. A change after the
    /// first look counts as a switch, made here or with the CLI, so limits
    /// read before it are not taken as the new account's.
    pub(super) fn claude_signed_in(&mut self, account: Option<String>, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        if !claude.watched || claude.signed_in != account {
            if claude.watched {
                claude.auto.switched(Timestamp::now());
                claude.told_all_limited = None;
                // A limit owed was the account left's.
                claude.pending.clear();
                claude.restored = None;
            }
            claude.watched = true;
            claude.signed_in = account;
            claude.kept_tried = None;
            self.record_shown_limits(cx);
            self.show_accounts(cx);
        }
        self.claude_add_signed_in(cx);
        self.keep_claude_sign_in(cx);
        // The watch looks every few seconds, which also catches the first
        // account's reset.
        self.run_auto_switch(cx);
    }

    /// Keeps the account the CLI is signed in to when tern does not keep it
    /// yet, so signing in with the CLI adds it. An account the user removed
    /// waits for the CLI to sign in to it again
    /// ([`Accounts::should_keep`]).
    fn keep_claude_sign_in(&mut self, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        // Adding an account keeps both accounts itself, once the CLI has
        // written the new one whole.
        if claude.busy || !claude.watched || claude.adding.is_some() {
            return;
        }
        let Some(list) = claude.list.as_mut() else {
            return;
        };
        let declined = list.declined.clone();
        if list.should_keep(claude.signed_in.as_deref()) {
            if claude.kept_tried != claude.signed_in {
                claude.kept_tried = claude.signed_in.clone();
                self.add_claude_account(cx);
            }
        } else if list.declined != declined {
            // The CLI left the account the user removed.
            self.account_step(|_, list| store::save(list), |_, (), _| {}, cx);
        }
    }

    /// Takes in the limits the servers show now, as when they arrive: the
    /// accounts or the sign-in may come after them.
    fn record_shown_limits(&mut self, cx: &mut Context<Self>) {
        let servers: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for key in servers {
            self.claude_limits_arrived(&key, cx);
        }
    }

    /// Runs `step` on the accounts off the UI thread, then shows them.
    fn account_step<R: Send + 'static>(
        &mut self,
        step: impl FnOnce(&Cli, &mut Accounts) -> Result<R, AccountError> + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.claude.busy {
            return;
        }
        let Some(mut list) = self.claude.list.clone() else {
            return;
        };
        self.claude.busy = true;
        self.claude.error = None;
        self.show_accounts(cx);
        cx.spawn(async move |this, cx| {
            let (list, result) = cx
                .background_spawn(async move {
                    let result = match Cli::here() {
                        Some(cli) => step(&cli, &mut list),
                        None => Err(AccountError::Failed("HOME is not set".to_owned())),
                    };
                    (list, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude.busy = false;
                this.claude.list = Some(list);
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(error) => this.claude.error = Some(error),
                }
                this.show_accounts(cx);
            });
        })
        .detach();
    }

    fn add_claude_account(&mut self, cx: &mut Context<Self>) {
        self.account_step(
            store::add_current,
            |this, identity, cx| {
                // The watch may not have looked yet.
                if this.claude.signed_in.is_none() {
                    this.claude.signed_in = Some(identity.id);
                }
                this.record_shown_limits(cx);
            },
            cx,
        );
    }

    /// Adds a Claude account from the app: keeps the account signed in
    /// now, then runs `claude auth login` in a terminal on the server.
    fn add_claude_in_app(&mut self, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        if claude.adding.is_some() || claude.busy || claude.list.is_none() {
            return;
        }
        let flow = AddClaude::start(claude.signed_in.as_deref());
        let keeping = *flow.phase() == Phase::Keeping;
        claude.adding = Some(Adding {
            flow,
            terminal: None,
        });
        if !keeping {
            self.open_add_terminal(cx);
            return;
        }
        self.account_step(
            |cli, list| {
                Ok(match store::add_current(cli, list) {
                    Ok(identity) => (Kept::Kept(identity.id), None),
                    Err(AccountError::SignedOut) => (Kept::SignedOut, None),
                    Err(error) => (Kept::Failed, Some(error)),
                })
            },
            |this, (kept, error), cx| {
                this.claude.error = error;
                let go = this
                    .claude
                    .adding
                    .as_mut()
                    .is_some_and(|adding| adding.flow.kept(kept));
                if go {
                    this.open_add_terminal(cx);
                } else {
                    this.claude.adding = None;
                }
            },
            cx,
        );
    }

    /// Opens the terminal that signs the CLI in, on the active server, with
    /// Claude Code's environment and the binary the user set.
    fn open_add_terminal(&mut self, cx: &mut Context<Self>) {
        let opened = (|| {
            let key = self.servers.active_key()?.clone();
            let server = self.servers.active()?;
            let config = server.config.as_ref();
            let instance = Service::Claude.default_instance();
            let saved = config.and_then(|config| config.settings.provider_instances.get(instance));
            let binary = provider_settings::binary_path(saved);
            let command = provider_settings::login_command(Service::Claude, binary.as_deref())?;
            let cwd = config
                .and_then(|config| config.cwd.clone())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".to_owned());
            let backend = server.backend.clone();
            let id = format!("claude-login-{}", Timestamp::now().as_millisecond());
            let thread = ThreadId(add::TERMINAL_THREAD.to_owned());
            let terminal_id = id.clone();
            let view = cx.new(|cx| {
                TerminalView::new(thread, terminal_id, cwd, None, backend, cx)
                    .run_for_provider(instance.to_owned(), format!("{command}\r"))
            });
            let events = cx.subscribe(&view, |this, _, event, cx| match event {
                TerminalEvent::Exited => this.add_terminal_exited(cx),
            });
            Some(AddTerminal {
                server: key,
                id,
                view,
                _events: events,
            })
        })();
        match (opened, self.claude.adding.as_mut()) {
            (Some(terminal), Some(adding)) => adding.terminal = Some(terminal),
            _ => self.claude.adding = None,
        }
        self.show_accounts(cx);
    }

    /// The view of the sign-in terminal `terminal` of `thread` on `from`,
    /// which takes that terminal's stream.
    pub(super) fn claude_add_terminal(
        &self,
        from: &ServerKey,
        thread: &ThreadId,
        terminal: &str,
    ) -> Option<Entity<TerminalView>> {
        let open = self.claude.adding.as_ref()?.terminal.as_ref()?;
        (thread.as_str() == add::TERMINAL_THREAD && open.server == *from && open.id == terminal)
            .then(|| open.view.clone())
    }

    /// Ends the sign-in's shell on its server.
    fn close_add_terminal(&mut self, terminal: Option<AddTerminal>) {
        let Some(terminal) = terminal else {
            return;
        };
        if let Some(server) = self.servers.get(&terminal.server) {
            tern_terminal::server::close(
                &server.backend,
                ThreadId(add::TERMINAL_THREAD.to_owned()),
                terminal.id,
            );
        }
    }

    /// The shell ended before the sign-in did, as when the user typed
    /// `exit`: the adding ends as if cancelled.
    fn add_terminal_exited(&mut self, cx: &mut Context<Self>) {
        let signing_in = self
            .claude
            .adding
            .as_ref()
            .is_some_and(|adding| *adding.flow.phase() == Phase::SigningIn);
        if signing_in {
            self.cancel_adding_claude(cx);
        }
    }

    /// Takes in the account the sign-in watch sees, for the adding: once
    /// the CLI is on another account, the terminal goes and tern keeps
    /// the account, after the CLI has written it whole.
    fn claude_add_signed_in(&mut self, cx: &mut Context<Self>) {
        let now = self.claude.signed_in.clone();
        let Some(adding) = self.claude.adding.as_mut() else {
            return;
        };
        let Some(added) = adding.flow.signed_in(now.as_deref()) else {
            return;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        self.claude._keep_added = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_ADDED_AFTER).await;
            loop {
                let started = this
                    .update(cx, |this, cx| this.keep_added(added.clone(), cx))
                    .unwrap_or(true);
                if started {
                    break;
                }
                // Another step is on its way; try again after it.
                cx.background_executor().timer(SETTLE_AFTER_CANCEL).await;
            }
        }));
        self.show_accounts(cx);
    }

    /// Keeps the account the sign-in added, even one the user removed
    /// before, since adding it again asks for it. Returns false when
    /// another step is on its way.
    fn keep_added(&mut self, added: String, cx: &mut Context<Self>) -> bool {
        if self.claude.busy {
            return false;
        }
        self.account_step(
            move |cli, list| {
                if list.declined.as_deref() == Some(added.as_str()) {
                    list.declined = None;
                }
                store::add_current(cli, list)
            },
            |this, _, cx| this.record_shown_limits(cx),
            cx,
        );
        true
    }

    /// Stops adding: the sign-in's shell ends, and the CLI goes back to the
    /// account it had when it left it.
    fn cancel_adding_claude(&mut self, cx: &mut Context<Self>) {
        let Some(mut adding) = self.claude.adding.take() else {
            return;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        self.show_accounts(cx);
        let flow = adding.flow;
        if flow.previous().is_none() {
            return;
        }
        // Read the CLI's account itself: the watch looks only every few
        // seconds, and the sign-in may have finished just now.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE_AFTER_CANCEL).await;
            let now = cx
                .background_spawn(async move {
                    Cli::here()
                        .and_then(|cli| cli.identity().ok().flatten())
                        .map(|identity| identity.id)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(previous) = flow.cancel(now.as_deref()) {
                    this.switch_claude_account(previous, Vec::new(), Why::Hand, cx);
                }
            });
        })
        .detach();
    }

    /// Ends adding with the user's answer.
    fn finish_adding_claude(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(mut adding) = self.claude.adding.take() else {
            return;
        };
        let terminal = adding.terminal.take();
        self.close_add_terminal(terminal);
        if let Some(target) = adding.flow.choose(choice, self.claude.signed_in.as_deref()) {
            self.switch_claude_account(target, Vec::new(), Why::Hand, cx);
        }
        self.show_accounts(cx);
    }

    /// Signs the CLI in to account `id`, and resumes `resume` once the
    /// sessions use it. The servers on this Mac check Claude again when the
    /// sign-in watch sees the change.
    fn switch_claude_account(
        &mut self,
        id: String,
        resume: Vec<(ServerKey, ThreadId, RunId)>,
        why: Why,
        cx: &mut Context<Self>,
    ) {
        let target = id.clone();
        self.account_step(
            move |cli, list| store::switch(cli, list, &target),
            move |this, (), cx| {
                this.claude.auto.switched(Timestamp::now());
                this.claude.told_all_limited = None;
                this.claude.pending.clear();
                this.claude.restored = None;
                this.claude.signed_in = Some(id.clone());
                let name = this
                    .claude
                    .list
                    .as_ref()
                    .and_then(|list| list.get(&id))
                    .map(|account| account.name().to_owned())
                    .unwrap_or(id);
                let at = &t(cx).accounts;
                this.claude.running_notice = None;
                let notice = if !resume.is_empty() {
                    Some((at.switched_resuming)(&name))
                } else {
                    match why {
                        Why::Limit => Some((at.switched)(&name)),
                        Why::Back => Some((at.went_back)(&name)),
                        // A turn under way keeps the credential it read
                        // for up to 30 seconds.
                        Why::Hand if this.claude_turn_running() => {
                            this.claude.running_notice = Some(name.clone());
                            Some((at.switched_while_running)(&name))
                        }
                        Why::Hand => None,
                    }
                };
                if let Some(notice) = notice {
                    this.notice = Some(notice.into());
                }
                this.resume_after_switch(resume, cx);
            },
            cx,
        );
    }

    /// Resumes each run of `resume` still stopped by its limit, once the
    /// sessions have dropped the old credential.
    fn resume_after_switch(
        &mut self,
        resume: Vec<(ServerKey, ThreadId, RunId)>,
        cx: &mut Context<Self>,
    ) {
        if resume.is_empty() {
            return;
        }
        self.claude._resume = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(logic::RESUME_AFTER).await;
            let _ = this.update(cx, |this, _| this.resume_claude_runs(resume));
        }));
    }

    /// Resumes each run of `resume` still stopped by its limit.
    fn resume_claude_runs(&self, resume: Vec<(ServerKey, ThreadId, RunId)>) {
        for (key, thread, run) in resume {
            if let Some(server) = self.servers.get(&key)
                && server.status == ConnectionStatus::Connected
                && server.limited_runs.still_limited(&thread, &run)
            {
                server.backend.dispatch(command::continue_run(thread, run));
            }
        }
    }

    /// Takes back the wait tern was in when it closed, with every account
    /// at its limit: the runs a limit stopped on each server on this Mac,
    /// as its first look found them, wait for an account to reset again.
    fn restore_claude_wait(&mut self, cx: &mut Context<Self>) {
        if self.claude.list.is_none() {
            return;
        }
        let servers = std::mem::take(&mut self.claude.to_restore);
        let Some(since) = self.claude.restored else {
            return;
        };
        if !prefs::get(cx).auto_switch_claude {
            return;
        }
        for key in servers {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            let stopped: Vec<_> = server
                .limited_runs
                .stopped()
                .map(|(thread, run)| (key.clone(), thread.clone(), run.clone()))
                .collect();
            self.claude.pending.restore(since, stopped);
        }
    }

    fn rename_claude_account(&mut self, id: String, label: String, cx: &mut Context<Self>) {
        self.account_step(
            move |_, list| store::rename(list, &id, &label),
            |_, (), _| {},
            cx,
        );
    }

    fn remove_claude_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.account_step(
            move |cli, list| store::remove(cli, list, &id),
            |_, (), _| {},
            cx,
        );
    }

    /// Moves account `id` one place in the user's order. The order applies
    /// from the next switch; moving never switches.
    fn move_claude_account(&mut self, id: String, by: Move, cx: &mut Context<Self>) {
        self.account_step(
            move |_, list| {
                if switching::move_account(&mut list.accounts, &id, by) {
                    store::save(list)
                } else {
                    Ok(())
                }
            },
            |this, (), _| {
                if let Some(list) = &this.claude.list {
                    this.claude.back.reordered(&list.accounts, Timestamp::now());
                }
            },
            cx,
        );
    }

    /// Whether a Claude turn is under way on a server on this Mac, which
    /// holds an automatic switch back. A server still connecting, or whose
    /// threads have not all arrived, may be running one, so it counts.
    fn claude_turn_running(&self) -> bool {
        self.servers.iter().any(|(key, server)| {
            local_server::is_loopback(key.origin())
                && match server.status {
                    ConnectionStatus::Connecting => true,
                    ConnectionStatus::Connected => {
                        !server.shell.synchronized
                            || switching::turn_running(&server.shell.threads, |thread| {
                                is_claude(thread, server.config.as_ref())
                            })
                    }
                    _ => false,
                }
        })
    }

    /// Whether tern may owe a switch away from a limit: the setting is on,
    /// the server runs on this Mac and nothing else is on its way.
    fn may_switch_alone(&self, from: &ServerKey, cx: &App) -> bool {
        prefs::get(cx).auto_switch_claude
            && local_server::is_loopback(from.origin())
            && !self.claude.busy
            && self.claude.list.is_some()
            && self.claude.auto.due(Timestamp::now())
    }

    /// Takes in the limits a server sent: notes them as the signed-in
    /// account's, and switches when Claude is at its limit and the setting
    /// says to.
    pub(super) fn claude_limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        if !local_server::is_loopback(from.origin()) {
            return;
        }
        let Some(config) = self
            .servers
            .get(from)
            .and_then(|server| server.config.as_ref())
        else {
            return;
        };
        let now = Timestamp::now();
        let fresh: Vec<UsageLimits> = claude_limits(config)
            .filter_map(|provider| provider.usage_limits.clone())
            .filter(|limits| self.claude.auto.fresh(&limits.checked_at))
            .collect();
        if fresh.is_empty() {
            return;
        }
        if let (Some(id), Some(list)) = (self.claude.signed_in.clone(), self.claude.list.as_mut())
            && list.get(&id).is_some()
        {
            let mut changed = false;
            for limits in &fresh {
                changed |= list.record(&id, limits);
            }
            if changed {
                let copy = list.clone();
                cx.background_spawn(async move {
                    let _ = store::save(&copy);
                })
                .detach();
                self.show_accounts(cx);
            }
        }
        let limited = fresh.iter().any(|limits| logic::at_limit(limits, now));
        if limited && self.may_switch_alone(from, cx) {
            self.claude.pending.limit_hit([]);
        }
        self.run_auto_switch(cx);
    }

    /// Takes in a server's threads: notes the Claude runs a usage limit
    /// stopped, and switches and resumes them when the setting says to.
    pub(super) fn claude_runs_changed(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let config = server.config.as_ref();
        let first_look = !server.limited_runs.primed();
        let before = server.limited_runs.runs().count();
        let stopped = server
            .limited_runs
            .observe(&server.shell.threads, |thread| is_claude(thread, config));
        let after = server.limited_runs.runs().count();
        if self.servers.is_active(from) && (before != after || !stopped.is_empty()) {
            self.show_accounts(cx);
        }
        if !stopped.is_empty() && self.may_switch_alone(from, cx) {
            let resume = stopped
                .into_iter()
                .map(|(thread, run)| (from.clone(), thread, run));
            self.claude.pending.limit_hit(resume);
        }
        if first_look && local_server::is_loopback(from.origin()) {
            self.claude.to_restore.push(from.clone());
            self.restore_claude_wait(cx);
        }
        self.run_auto_switch(cx);
    }

    /// Makes the automatic switch tern owes, once no Claude turn runs on a
    /// server on this Mac: away from a limit by the user's strategy, or back
    /// to the first account once its limit resets. When no account has
    /// room, the stopped runs wait for the soonest account to reset, and it
    /// says when they carry on.
    fn run_auto_switch(&mut self, cx: &mut Context<Self>) {
        let prefs = prefs::get(cx);
        let (on, strategy) = (prefs.auto_switch_claude, prefs.claude_strategy);
        let return_to_first = on && prefs.claude_return_to_first;
        let running = self.claude_turn_running();
        let shown = (
            self.claude.pending.is_limited(),
            self.claude.pending.all_limited(),
            self.claude.running_notice.is_some(),
        );
        if !running {
            self.claude.running_notice = None;
        }
        if !on {
            self.claude.pending.clear();
        }
        let now = Timestamp::now();
        let claude = &mut self.claude;
        let decided = match claude.list.as_ref() {
            Some(list) => {
                let active = claude.signed_in.as_deref();
                // Followed whether or not the setting is on, so turning it
                // on knows which account to go back to.
                let back_to = claude
                    .back
                    .observe(&list.accounts, active, now)
                    .filter(|_| return_to_first && claude.auto.due(now));
                // Until the sign-in watch looks, the account in use is
                // unknown and could be picked as another.
                if claude.busy || !claude.watched {
                    None
                } else {
                    match claude.pending.next(Situation {
                        accounts: &list.accounts,
                        active,
                        now,
                        strategy,
                        back_to,
                        turn_running: running,
                    }) {
                        Next::Switch { to, resume, back } => {
                            Some(Decided::Switch(to.id.clone(), resume, back))
                        }
                        Next::Resume(resume) => Some(Decided::Resume(resume)),
                        Next::AllLimited(wake) => Some(Decided::Wait(wake)),
                        Next::Nothing | Next::Wait => None,
                    }
                }
            }
            None => None,
        };
        match decided {
            Some(Decided::Switch(id, resume, back)) => {
                let why = if back { Why::Back } else { Why::Limit };
                self.switch_claude_account(id, resume, why, cx);
            }
            // The account in use reset first: its credential stays, so the
            // runs carry on at once.
            Some(Decided::Resume(resume)) => {
                self.claude.told_all_limited = None;
                self.claude.restored = None;
                self.notice = Some((t(cx).accounts.limit_reset)(!resume.is_empty()).into());
                self.resume_claude_runs(resume);
                cx.notify();
            }
            // Said once for the same time.
            Some(Decided::Wait(wake)) if self.claude.told_all_limited != Some(wake) => {
                self.claude.told_all_limited = Some(wake);
                let when = wake.map(|at| tern_core::timestamps::ahead_now(at, text::locale(cx)));
                self.notice = Some((t(cx).accounts.all_limited)(when.as_deref()).into());
                cx.notify();
            }
            Some(Decided::Wait(_)) | None => {}
        }
        self.wake_claude_on_reset(cx);
        let now_shown = (
            self.claude.pending.is_limited(),
            self.claude.pending.all_limited(),
            self.claude.running_notice.is_some(),
        );
        if now_shown != shown {
            self.show_accounts(cx);
        }
    }

    /// With every account at its limit, looks again when the soonest one
    /// resets, and keeps tern out of App Nap until then, so the wait holds
    /// with tern in the background. With no reset known, the limits the
    /// servers read again bring the next look.
    fn wake_claude_on_reset(&mut self, cx: &mut Context<Self>) {
        let all_limited = self.claude.pending.all_limited();
        match (all_limited.is_some(), self.claude._awake.is_some()) {
            (true, false) => {
                self.claude._awake = Some(crate::app_nap::Awake::begin(
                    "Waiting for a Claude usage limit to reset",
                ));
            }
            (false, true) => self.claude._awake = None,
            _ => {}
        }
        let wake = all_limited.flatten();
        if self.claude._wake.as_ref().map(|(at, _)| *at) == wake {
            return;
        }
        self.claude._wake = wake.map(|at| {
            let wait = std::time::Duration::try_from(at.duration_since(Timestamp::now()))
                .unwrap_or_default();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.run_auto_switch(cx));
            });
            (at, task)
        });
    }

    /// Shows the Claude accounts in the settings.
    pub fn open_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((page, _)) = &self.settings {
            page.update(cx, |page, cx| page.show_claude_accounts(window, cx));
        }
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Signs the Claude Code CLI in to account `id`.
pub fn switch_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| {
            this.switch_claude_account(id, Vec::new(), Why::Hand, cx)
        });
    }
}

/// Adds a Claude account from the app.
pub fn add_claude_account(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.add_claude_in_app(cx));
    }
}

/// Stops adding a Claude account.
pub fn cancel_adding_claude(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.cancel_adding_claude(cx));
    }
}

/// Ends adding a Claude account with the user's answer.
pub fn finish_adding_claude(choice: Choice, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.finish_adding_claude(choice, cx));
    }
}

/// Adding a Claude account, as the workspace last showed it.
pub fn claude_add_shown(cx: &App) -> Option<AddShown> {
    cx.try_global::<ClaudeAddShown>()
        .and_then(|shown| shown.0.clone())
}

/// Moves account `id` one place in the user's order.
pub fn move_claude_account(id: String, by: Move, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.move_claude_account(id, by, cx));
    }
}

/// Names account `id`.
pub fn rename_claude_account(id: String, label: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.rename_claude_account(id, label, cx));
    }
}

/// Forgets account `id`.
pub fn remove_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.remove_claude_account(id, cx));
    }
}

/// Shows the Claude accounts in the settings.
pub fn open_claude_accounts(window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.open_claude_accounts(window, cx));
    }
}

/// The accounts, as the workspace last showed them.
pub fn accounts_shown(cx: &App) -> AccountsShown {
    cx.try_global::<AccountsShown>()
        .cloned()
        .unwrap_or_default()
}

/// The menu a switch opens: the other accounts, the one most likely to have
/// room first, each with its known use, then the way to the settings.
fn switch_menu(menu: PopupMenu, cx: &App) -> PopupMenu {
    let shown = accounts_shown(cx);
    let at = &t(cx).accounts;
    let now = Timestamp::now();
    let strategy = prefs::get(cx).claude_strategy;
    let menu = shown
        .others(strategy)
        .into_iter()
        .fold(menu, |menu, account| {
            let label = match account.used(now) {
                Some(used) => format!("{} ({}%)", account.name(), usage_limits::percent(used)),
                None => account.name().to_owned(),
            };
            let id = account.id.clone();
            menu.item(
                PopupMenuItem::new(label)
                    .disabled(shown.busy)
                    .on_click(move |_, _, cx| switch_claude_account(id.clone(), cx)),
            )
        });
    menu.separator().item(
        PopupMenuItem::new(at.manage).on_click(|_, window, cx| open_claude_accounts(window, cx)),
    )
}

/// What a Claude limit offers about accounts: "Switch Account", a menu of
/// the others, or "Add Account…" when there are none, as Orca's
/// `usageLimitActions`. `None` for a server on another computer. `row` draws
/// it as a button in a conversation row, else as a small ghost button.
pub fn switch_control(id: &str, row: bool, cx: &App) -> Option<AnyElement> {
    let shown = accounts_shown(cx);
    let at = &t(cx).accounts;
    let id = SharedString::from(format!("switch-account-{id}"));
    let button = |icon: Lucide, label: &'static str| {
        if row {
            look::row_button(id.clone(), icon, label)
        } else {
            Button::new(id.clone())
                .ghost()
                .xsmall()
                .icon(icon)
                .label(label)
        }
    };
    match shown.offer() {
        Offer::Remote => None,
        Offer::Add => Some(
            button(Lucide::UserPlus, at.add_account)
                .on_click(|_, window, cx| {
                    cx.stop_propagation();
                    open_claude_accounts(window, cx);
                })
                .into_any_element(),
        ),
        Offer::Switch => Some(
            button(Lucide::ArrowLeftRight, at.switch_account)
                .loading(shown.busy)
                .dropdown_caret(true)
                // Over the status bar, the menu opens upward.
                .dropdown_menu_with_anchor(
                    if row {
                        Anchor::TopLeft
                    } else {
                        Anchor::BottomLeft
                    },
                    |menu, _, cx| switch_menu(menu, cx),
                )
                .into_any_element(),
        ),
    }
}
