//! The Claude accounts tern keeps, as the settings, the status bar and a
//! usage limit notice reach them, and switching on a limit by itself. What
//! to switch to and when is decided in `tern_client::claude_accounts`.

use tern_client::claude_accounts::{self as logic, Account, Accounts, AutoSwitch, Offer, Pick};
use tern_protocol::ids::RunId;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::UsageLimits;

use super::*;
use crate::claude_accounts::{self as store, AccountError, Cli};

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
    /// The soonest reset tern last said, so it says it once.
    told_all_limited: Option<Option<Timestamp>>,
    _resume: Option<Task<()>>,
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
    pub loaded: bool,
    pub busy: bool,
    pub error: Option<AccountError>,
    /// The active server's Claude runs a usage limit stopped, whose notices
    /// offer a switch.
    pub limited_runs: std::collections::HashSet<RunId>,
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

    /// The accounts other than the one signed in, the one most likely to
    /// have room first.
    pub fn others(&self) -> Vec<&Account> {
        let now = Timestamp::now();
        let mut others: Vec<&Account> = self
            .accounts
            .iter()
            .filter(|account| Some(account.id.as_str()) != self.signed_in.as_deref())
            .collect();
        if let Pick::Switch(best) = logic::pick(&self.accounts, self.signed_in.as_deref(), now)
            && let Some(at) = others.iter().position(|account| account.id == best.id)
        {
            let best = others.remove(at);
            others.insert(0, best);
        }
        others
    }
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
                this.claude.list = Some(list);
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
        cx.set_global(AccountsShown {
            accounts: claude
                .list
                .as_ref()
                .map(|list| list.accounts.clone())
                .unwrap_or_default(),
            signed_in: claude.signed_in.clone(),
            local,
            loaded: claude.list.is_some(),
            busy: claude.busy,
            error: claude.error.clone(),
            limited_runs,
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
            }
            claude.watched = true;
            claude.signed_in = account;
            claude.kept_tried = None;
            self.record_shown_limits(cx);
            self.show_accounts(cx);
        }
        self.keep_claude_sign_in(cx);
    }

    /// Keeps the account the CLI is signed in to when tern does not keep it
    /// yet, so signing in with the CLI adds it. An account the user removed
    /// waits for the CLI to sign in to it again
    /// ([`Accounts::should_keep`]).
    fn keep_claude_sign_in(&mut self, cx: &mut Context<Self>) {
        let claude = &mut self.claude;
        if claude.busy || !claude.watched {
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

    /// Signs the CLI in to account `id`, and resumes `resume` once the
    /// sessions use it. The servers on this Mac check Claude again when the
    /// sign-in watch sees the change.
    fn switch_claude_account(
        &mut self,
        id: String,
        resume: Vec<(ServerKey, ThreadId, RunId)>,
        automatic: bool,
        cx: &mut Context<Self>,
    ) {
        let target = id.clone();
        self.account_step(
            move |cli, list| store::switch(cli, list, &target),
            move |this, (), cx| {
                this.claude.auto.switched(Timestamp::now());
                this.claude.told_all_limited = None;
                this.claude.signed_in = Some(id.clone());
                let name = this
                    .claude
                    .list
                    .as_ref()
                    .and_then(|list| list.get(&id))
                    .map(|account| account.name().to_owned())
                    .unwrap_or(id);
                let at = &t(cx).accounts;
                if automatic || !resume.is_empty() {
                    this.notice = Some(
                        if resume.is_empty() {
                            (at.switched)(&name)
                        } else {
                            (at.switched_resuming)(&name)
                        }
                        .into(),
                    );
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
            let _ = this.update(cx, |this, _| {
                for (key, thread, run) in resume {
                    if let Some(server) = this.servers.get(&key)
                        && server.status == ConnectionStatus::Connected
                        && server.limited_runs.still_limited(&thread, &run)
                    {
                        server.backend.dispatch(command::continue_run(thread, run));
                    }
                }
            });
        }));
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

    /// Whether tern switches by itself now: the setting is on, the server
    /// runs on this Mac and nothing else is on its way.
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
            self.switch_alone(Vec::new(), cx);
        }
    }

    /// Takes in a server's threads: notes the Claude runs a usage limit
    /// stopped, and switches and resumes them when the setting says to.
    pub(super) fn claude_runs_changed(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let config = server.config.as_ref();
        let before = server.limited_runs.runs().count();
        let stopped = server
            .limited_runs
            .observe(&server.shell.threads, |thread| is_claude(thread, config));
        let after = server.limited_runs.runs().count();
        if self.servers.is_active(from) && (before != after || !stopped.is_empty()) {
            self.show_accounts(cx);
        }
        if stopped.is_empty() || !self.may_switch_alone(from, cx) {
            return;
        }
        let resume = stopped
            .into_iter()
            .map(|(thread, run)| (from.clone(), thread, run))
            .collect();
        self.switch_alone(resume, cx);
    }

    /// Switches to the account most likely to have room, or says when the
    /// soonest one resets when none has.
    fn switch_alone(&mut self, resume: Vec<(ServerKey, ThreadId, RunId)>, cx: &mut Context<Self>) {
        let Some(list) = &self.claude.list else {
            return;
        };
        match list.pick(self.claude.signed_in.as_deref(), Timestamp::now()) {
            Pick::Switch(account) => {
                let id = account.id.clone();
                self.switch_claude_account(id, resume, true, cx);
            }
            Pick::AllLimited(soonest) => {
                if self.claude.told_all_limited == Some(soonest) {
                    return;
                }
                self.claude.told_all_limited = Some(soonest);
                let locale = text::locale(cx);
                let resets =
                    soonest.and_then(|at| usage_limits::resets_now(&at.to_string(), locale));
                self.notice = Some((t(cx).accounts.all_limited)(resets.as_deref()).into());
                cx.notify();
            }
            Pick::NoOther => {}
        }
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

/// Keeps the account the Claude Code CLI is signed in to.
pub fn add_claude_account(cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| this.add_claude_account(cx));
    }
}

/// Signs the Claude Code CLI in to account `id`.
pub fn switch_claude_account(id: String, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |this, cx| {
            this.switch_claude_account(id, Vec::new(), false, cx)
        });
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
    let menu = shown.others().into_iter().fold(menu, |menu, account| {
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
