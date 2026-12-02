//! The providers' usage limits: reading them again, at a reset and when
//! the user asks, the thread panel's limits section, which shows the
//! agent the thread sends to, and the details of each agent, which open
//! from it. Right-clicking the details chooses which agents show.

use std::time::{Duration, Instant};

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::popover::Popover;

use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{ResetCredits, ResetOutcome, UsageLimits};
use tern_providers::usage_limits::{self, LimitsState};

use super::*;
use tern_providers_view::usage::{provider_icon, window_row};

impl Workspace {
    /// The providers of the active server that report limits and that the
    /// user did not hide, by instance id.
    pub(super) fn shown_limits(&self, cx: &App) -> Vec<String> {
        let Some(config) = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
        else {
            return Vec::new();
        };
        let choices = prefs::get(cx).usage_providers;
        usage_limits::providers(&config.providers)
            .iter()
            .filter(|item| choices.is_visible(item))
            .map(|item| item.instance_id.to_owned())
            .collect()
    }

    /// The limits section: the windows of the agent the thread sends to,
    /// one line each, and the busiest of them for the section's folded
    /// line. The other agents and each one's details open from the
    /// heading's "Show all".
    pub(super) fn render_limits(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let config = self.servers.active()?.config.as_ref()?;
        let items = usage_limits::providers(&config.providers);
        if items.is_empty() {
            return None;
        }
        let instance = self.composer_instance();
        let item = instance.as_deref().and_then(|instance| {
            items
                .iter()
                .find(|item| item.instance_id == instance || is_debug_stand_in(item, instance))
        });
        let locale = text::locale(cx);
        let t = t(cx);
        let muted = cx.theme().muted_foreground;
        let note = |text: String| {
            div()
                .px(px(10.))
                .py_1()
                .text_xs()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        let Some(item) = item else {
            return Some((note(t.limits_not_reported.into()), String::new()));
        };
        let summary = self.limits_summary(&[item.instance_id.to_owned()]);
        let lines = match &item.state {
            LimitsState::Windows(windows) => windows
                .iter()
                .map(|window| {
                    h_flex()
                        .min_h(px(26.))
                        .px(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(window_row(window, locale, cx)),
                        )
                        .into_any_element()
                })
                .collect(),
            LimitsState::NeedsAccess => vec![note(t.usage_needs_access.into())],
            LimitsState::Unavailable(message) => vec![note(
                message
                    .map(str::to_owned)
                    .unwrap_or_else(|| t.usage_unavailable.into()),
            )],
            LimitsState::Empty => vec![note(t.usage_not_checked.into())],
        };
        let name = SharedString::from(item.name.to_owned());
        let heading = super::thread_panel::row_with(
            div()
                .size_4()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(provider_icon(item.driver, 14., cx))
                .into_any_element(),
            name,
            cx,
        );
        let body = v_flex()
            .pb_1()
            .child(heading)
            .children(lines)
            .into_any_element();
        Some((body, summary))
    }

    /// The provider instance the composer sends to.
    fn composer_instance(&self) -> Option<String> {
        let target = self.settings_target()?;
        let (selection, _, _) = self.current_settings(&target)?;
        selection.0.get("instanceId")?.as_str().map(str::to_owned)
    }

    /// The limits heading's "Show all": every agent's details in a popover,
    /// with their resets, usage pages and accounts.
    pub(super) fn render_all_limits_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let workspace = cx.weak_entity();
        let changed = workspace.clone();
        let button = Button::new("all-limits-button")
            .ghost()
            .xsmall()
            .label(t.all_limits)
            .selected(self.all_limits_open);
        Popover::new("all-limits")
            .anchor(Anchor::TopRight)
            .open(self.all_limits_open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let _ = changed.update(cx, |this, cx| this.set_all_limits_open(open, cx));
            })
            .trigger(button)
            .p_0()
            .rounded(px(look::RADIUS_XL))
            .content(move |_, window, cx| {
                workspace
                    .update(cx, |this, cx| this.render_all_limits(window, cx))
                    .unwrap_or_else(|_| div().into_any_element())
            })
            .into_any_element()
    }

    pub(super) fn set_all_limits_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open && !self.all_limits_open {
            self.limits_shown();
        }
        self.all_limits_open = open;
        cx.notify();
    }

    /// Each shown agent's details, one under another. Right-clicking them
    /// chooses which agents show.
    fn render_all_limits(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.shown_limits(cx);
        let workspace = cx.weak_entity();
        let border = cx.theme().border;
        let cards = shown.iter().enumerate().map(|(index, instance)| {
            div()
                .id(ElementId::Name(format!("limits-{instance}").into()))
                .px_3()
                .py(px(10.))
                .when(index > 0, |this| this.border_t_1().border_color(border))
                .child(card(self, &workspace, instance, cx))
        });
        v_flex()
            .id("all-limits")
            .w(px(super::thread_panel::CARD_WIDTH))
            .max_h(px(f32::from(window.viewport_size().height) - 104.))
            .overflow_y_scroll()
            .children(cards.collect::<Vec<_>>())
            .context_menu(move |menu, _, cx| providers_menu(menu, &workspace, cx))
            .into_any_element()
    }

    /// The busiest window among `shown`, as "Claude 42%".
    fn limits_summary(&self, shown: &[String]) -> String {
        let Some(config) = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
        else {
            return String::new();
        };
        usage_limits::providers(&config.providers)
            .iter()
            .filter(|item| shown.iter().any(|id| id == item.instance_id))
            .filter_map(|item| match &item.state {
                LimitsState::Windows(windows) => windows
                    .iter()
                    .map(|window| usage_limits::percent(window.used_percent))
                    .max()
                    .map(|percent| (item.name.to_owned(), percent)),
                _ => None,
            })
            .max_by_key(|(_, percent)| *percent)
            .map(|(name, percent)| format!("{name} {percent}%"))
            .unwrap_or_default()
    }

    /// Whether a provider's limits were checked under a minute ago, while
    /// their details count the seconds since.
    pub(super) fn limits_checked_lately(&self) -> bool {
        let Some(config) = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
        else {
            return false;
        };
        let now = Timestamp::now().as_second();
        config
            .providers
            .iter()
            .filter_map(|provider| provider.usage_limits.as_ref())
            .filter_map(|limits| limits.checked_at.parse::<Timestamp>().ok())
            .any(|at| now - at.as_second() < 60)
    }

    /// Reads the limits again as their details come up, unless that was done
    /// a short while ago, as upstream's usage page does when it opens.
    pub(super) fn limits_shown(&mut self) {
        if let Some(server) = self.servers.active_mut()
            && server.status == ConnectionStatus::Connected
            && server.limits_refresh.start_automatic(Instant::now())
        {
            server.backend.refresh_limits();
        }
    }

    /// Takes in the providers a server sent: shows the windows whose reset
    /// time has passed as reset, since the numbers they carry are no longer
    /// true, and readies a refresh for the moment the next one resets.
    pub(super) fn limits_arrived(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        self.claude_limits_arrived(from, cx);
        let now = Timestamp::now();
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let Some(config) = &mut server.config else {
            return;
        };
        usage_limits::clear_passed_resets(&mut config.providers, now);
        let next = usage_limits::next_reset(&config.providers, now);
        if server.reset_at == next {
            return;
        }
        server.reset_at = next;
        server._reset_timer = next.map(|at| {
            let wait = Duration::try_from(at.duration_since(now)).unwrap_or_default()
                + usage_limits::AFTER_RESET;
            let key = from.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.window_reset(&key, cx));
            })
        });
    }

    /// A window of `from`'s limits reset: shows it so and reads the limits
    /// again, without waiting out the interval automatic refreshes keep.
    fn window_reset(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        server.reset_at = None;
        if server.status == ConnectionStatus::Connected && server.limits_refresh.start_at_reset() {
            server.backend.refresh_limits();
        }
        self.limits_arrived(from, cx);
        cx.notify();
    }

    /// The Claude Code CLI on this Mac signed in or out, or to another
    /// account: the servers on this Mac check their Claude providers again,
    /// past the sign-in they cached, which reads the limits too, instead of
    /// waiting for their own next check.
    fn claude_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        for (key, server) in self.servers.iter() {
            if !local_server::is_loopback(key.origin())
                || server.status != ConnectionStatus::Connected
            {
                continue;
            }
            let providers = server.config.iter().flat_map(|config| &config.providers);
            for provider in providers.filter(|provider| provider.driver.as_deref() == Some(CLAUDE))
            {
                server.backend.recheck_sign_in(provider.instance_id.clone());
            }
        }
        cx.notify();
    }

    /// Asks the active server to read every provider's limits again.
    pub(super) fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        if let Some(server) = self.servers.active_mut() {
            if server.limits_refresh.start() {
                server.backend.refresh_limits();
            }
            cx.notify();
        }
    }

    /// Whether the active server is reading its usage limits again because
    /// the user asked.
    pub(super) fn limits_refreshing(&self) -> bool {
        self.servers
            .active()
            .is_some_and(|server| server.limits_refresh.is_shown())
    }

    /// Takes in how a refresh of the limits ended. Only a failure of one the
    /// user asked for shows.
    pub(super) fn limits_refreshed(
        &mut self,
        result: Result<(), String>,
        asked: bool,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = result
            && asked
            && active
        {
            self.error = Some(error.into());
        }
        cx.notify();
    }

    /// Takes in what redeeming a reset credit did.
    pub(super) fn reset_credit_used(
        &mut self,
        result: Result<tern_protocol::usage_limits::ConsumeResetCreditResult, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(result) => {
                let t = t(cx);
                let outcome = match result.outcome {
                    ResetOutcome::Reset => t.reset_done,
                    ResetOutcome::NothingToReset => t.reset_nothing,
                    ResetOutcome::NoCredit => t.reset_no_credit,
                    ResetOutcome::AlreadyRedeemed => t.reset_already_used,
                    ResetOutcome::Other => t.reset_answered,
                };
                let notice = match result.warning {
                    Some(warning) => format!("{outcome} {warning}"),
                    None => outcome.to_owned(),
                };
                self.notice = Some(notice.into());
                // The windows it emptied show once read again.
                self.refresh_limits(cx);
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    /// The active server's provider `instance`, as it last reported.
    fn provider(&self, instance: &str) -> Option<&ServerProvider> {
        self.servers
            .active()?
            .config
            .as_ref()?
            .providers
            .iter()
            .find(|provider| provider.instance_id == instance)
    }
}

/// The menu that chooses which providers show in the limits section, from
/// a right click on it.
fn providers_menu(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(this) = workspace.upgrade() else {
        return menu;
    };
    let Some(config) = this
        .read(cx)
        .servers
        .active()
        .and_then(|server| server.config.as_ref())
    else {
        return menu;
    };
    let choices = prefs::get(cx).usage_providers;
    let entries: Vec<(String, Option<String>, String, bool)> =
        usage_limits::providers(&config.providers)
            .iter()
            .map(|item| {
                (
                    item.instance_id.to_owned(),
                    item.driver.map(str::to_owned),
                    item.name.to_owned(),
                    choices.is_visible(item),
                )
            })
            .collect();
    let t = t(cx);
    entries
        .into_iter()
        .fold(menu, |menu, (instance, driver, name, visible)| {
            let label = (t.usage_menu_item)(&name);
            menu.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .gap_2()
                        .child(provider_icon(driver.as_deref(), 14., cx))
                        .child(label.clone())
                })
                .checked(visible)
                .on_click(move |_, _, cx| prefs::set_usage_provider(&instance, !visible, cx)),
            )
        })
}

/// A provider's details, read from the workspace each time they draw, so a
/// refresh shows in them at once.
fn card(
    this: &Workspace,
    workspace: &WeakEntity<Workspace>,
    instance: &str,
    cx: &mut App,
) -> AnyElement {
    let Some(provider) = this.provider(instance) else {
        return div().into_any_element();
    };
    let Some(item) = usage_limits::providers(std::slice::from_ref(provider)).pop() else {
        return div().into_any_element();
    };
    let refreshing = this.limits_refreshing();
    let saved_instance = this
        .servers
        .active()
        .and_then(|server| server.config.as_ref())
        .and_then(|config| config.settings.provider_instances.get(instance))
        .cloned();
    let locale = text::locale(cx);
    let t = t(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let name = item.name.to_owned();
    let close = {
        let workspace = workspace.clone();
        move |cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| {
                this.set_all_limits_open(false, cx);
                this.close_thread_popover(cx);
            });
        }
    };

    let refresh = {
        let workspace = workspace.clone();
        Button::new("refresh-limits")
            .ghost()
            .xsmall()
            .icon(IconName::RefreshCw)
            .loading(refreshing)
            .tooltip(t.refresh_usage)
            .on_click(move |_, _, cx| {
                let _ = workspace.update(cx, |this, cx| this.refresh_limits(cx));
            })
    };
    let header = h_flex()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .gap(px(6.))
                .min_w_0()
                .child(provider_icon(item.driver, 14., cx))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_semibold()
                                .text_color(theme.foreground)
                                .child((t.usage_of)(&name)),
                        )
                        .children(
                            item.limits
                                .and_then(|limits| {
                                    usage_limits::checked_now(&limits.checked_at, locale)
                                })
                                .map(|checked| {
                                    div().text_size(px(11.)).text_color(muted).child(checked)
                                }),
                        ),
                ),
        )
        .child(refresh);

    let note = |text: String| div().text_color(muted).child(text);
    let body = match &item.state {
        LimitsState::Windows(windows) => v_flex()
            .gap(px(6.))
            .children(windows.iter().map(|window| window_row(window, locale, cx)))
            .into_any_element(),
        LimitsState::NeedsAccess => {
            let workspace = workspace.clone();
            let driver = item.driver.unwrap_or(instance).to_owned();
            let instance = instance.to_owned();
            let close = close.clone();
            v_flex()
                .gap_2()
                .child(note(t.usage_needs_access.into()))
                .child(
                    h_flex().child(
                        Button::new("allow-usage-access")
                            .xsmall()
                            .primary()
                            .label(t.allow_usage_access)
                            .on_click(move |_, window, cx| {
                                close(cx);
                                allow_access_dialog(
                                    workspace.clone(),
                                    instance.clone(),
                                    driver.clone(),
                                    name.clone(),
                                    saved_instance.clone(),
                                    window,
                                    cx,
                                );
                            }),
                    ),
                )
                .into_any_element()
        }
        LimitsState::Unavailable(message) => note(
            message
                .map(str::to_owned)
                .unwrap_or_else(|| t.usage_unavailable.into()),
        )
        .into_any_element(),
        LimitsState::Empty => note(t.usage_not_checked.into()).into_any_element(),
    };

    let credits = item
        .limits
        .and_then(|limits| limits.reset_credits.as_ref())
        .map(|credits| credit_rows(credits, workspace, instance, close.clone(), locale, cx));
    let external = item
        .limits
        .and_then(|limits: &UsageLimits| limits.external_usage.clone())
        .map(|external| {
            Button::new("external-usage")
                .ghost()
                .xsmall()
                .compact()
                .icon(IconName::ExternalLink)
                .label(t.usage_page)
                .on_click(move |_, _, cx| cx.open_url(&external.url))
        });

    // Claude's limits are the account's, so the card offers another one.
    let accounts = (item.driver == Some(accounts::CLAUDE)).then(|| {
        match tern_providers_view::switch::switch_control("usage-card", false, cx) {
            Some(control) => h_flex().child(control).into_any_element(),
            None => {
                note(tern_providers_view::text::t(cx).accounts.remote.into()).into_any_element()
            }
        }
    });
    v_flex()
        .gap_2()
        .text_xs()
        .child(header)
        .child(body)
        .children(credits.map(|credits| {
            v_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border)
                .child(credits)
        }))
        .children(external.map(|external| h_flex().child(external)))
        .children(accounts.map(|accounts| {
            v_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border)
                .child(accounts)
        }))
        .into_any_element()
}

/// The banked resets, each with a button that redeems one after the user
/// confirms.
fn credit_rows(
    credits: &ResetCredits,
    workspace: &WeakEntity<Workspace>,
    instance: &str,
    close: impl Fn(&mut App) + Clone + 'static,
    locale: tern_l10n::Locale,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let muted = cx.theme().muted_foreground;
    let expires = |at: Option<&String>| at.and_then(|at| usage_limits::until_now(at, locale));
    // A kind of reset per option, else the next one banked.
    let choices: Vec<(String, u64, Option<String>, String)> = match &credits.options {
        Some(options) if !options.is_empty() => options
            .iter()
            .map(|option| {
                (
                    (t.reset_option)(
                        &option.label,
                        option.available_count,
                        expires(option.expires_at.as_ref()).as_deref(),
                    ),
                    option.available_count,
                    Some(option.credit_id.clone()),
                    (t.use_reset_option_body)(&option.label, &option.description),
                )
            })
            .collect(),
        _ => vec![(
            (t.reset_credits)(
                credits.available_count,
                expires(credits.next_expires_at.as_ref()).as_deref(),
            ),
            credits.available_count,
            None,
            t.use_reset_body.to_owned(),
        )],
    };
    v_flex()
        .gap_2()
        .children(choices.into_iter().enumerate().map(
            |(index, (summary, count, credit_id, body))| {
                let workspace = workspace.clone();
                let instance = instance.to_owned();
                let close = close.clone();
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(muted)
                            .child(summary),
                    )
                    .when(count > 0, |this| {
                        this.child(
                            Button::new(("use-reset", index))
                                .flex_shrink_0()
                                .outline()
                                .xsmall()
                                .label(t.use_reset)
                                .on_click(move |_, window, cx| {
                                    close(cx);
                                    use_reset_dialog(
                                        workspace.clone(),
                                        instance.clone(),
                                        credit_id.clone(),
                                        body.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
            },
        ))
        .into_any_element()
}

/// Asks before redeeming a reset credit, which cannot be undone.
fn use_reset_dialog(
    workspace: WeakEntity<Workspace>,
    instance: String,
    credit_id: Option<String>,
    body: String,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let (workspace, instance, credit_id) =
            (workspace.clone(), instance.clone(), credit_id.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(t.use_reset_title)
            .description(body.clone())
            .ok_text(t.use_reset)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let _ = workspace.update(cx, |this, _| {
                    if let Some(backend) = this.backend() {
                        backend.consume_reset_credit(instance.clone(), credit_id.clone());
                    }
                });
                true
            })
    });
}

/// Asks before letting the server read a provider's sign-in.
fn allow_access_dialog(
    workspace: WeakEntity<Workspace>,
    instance: String,
    driver: String,
    name: String,
    saved: Option<serde_json::Value>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let (workspace, instance, driver, saved) = (
            workspace.clone(),
            instance.clone(),
            driver.clone(),
            saved.clone(),
        );
        tern_ui::surfaces::alert(alert, cx)
            .title(t.allow_usage_access_title)
            .description((t.allow_usage_access_body)(&name))
            .ok_text(t.allow)
            .cancel_text(t.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let _ = workspace.update(cx, |this, _| {
                    if let Some(backend) = this.backend() {
                        backend.allow_usage_access(&instance, &driver, saved.as_ref());
                    }
                });
                true
            })
    });
}

/// For `TERN_DEBUG_USAGE_RESET_IN`: when the made-up Codex session resets,
/// that many seconds after tern started.
#[cfg(debug_assertions)]
fn debug_reset() -> Option<String> {
    static AT: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
        let seconds: i64 = std::env::var("TERN_DEBUG_USAGE_RESET_IN")
            .ok()?
            .parse()
            .ok()?;
        let at = Timestamp::now().checked_add(jiff::SignedDuration::from_secs(seconds));
        at.ok().map(|at| at.to_string())
    });
    AT.clone()
}

/// The driver of Claude Code providers.
const CLAUDE: &str = "claudeAgent";

/// Looks every couple of seconds at the Claude Code CLI's account on this
/// Mac, off the UI thread, and tells the workspace when it changes.
pub(super) fn watch_claude_sign_in(cx: &mut Context<Workspace>) -> Task<()> {
    use tern_providers::claude_sign_in::{self, SignInWatch};
    cx.spawn(async move |this, cx| {
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            return;
        };
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        let path = claude_sign_in::config_path(&home, config_dir.as_deref());
        let mut watch = SignInWatch::default();
        loop {
            cx.background_executor().timer(claude_sign_in::POLL).await;
            let file = path.clone();
            let (back, changed) = cx
                .background_spawn(async move {
                    let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
                    let changed = watch.changed(modified, || {
                        let text = std::fs::read_to_string(&file).ok()?;
                        claude_sign_in::account(&text)
                    });
                    (watch, changed)
                })
                .await;
            watch = back;
            let signed_in = watch.signed_in().map(str::to_owned);
            let alive = this.update(cx, |this, cx| {
                this.claude_signed_in(signed_in, cx);
                if changed {
                    this.claude_sign_in_changed(cx);
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
}

/// Whether `item` holds the made-up limits `add_debug_limits` put in the
/// place of the provider `instance`, under an id of their own.
fn is_debug_stand_in(item: &usage_limits::ProviderLimits<'_>, instance: &str) -> bool {
    cfg!(debug_assertions)
        && item
            .instance_id
            .strip_prefix("debug-")
            .is_some_and(|stood_in| stood_in == instance)
}

/// For a debug build run with `TERN_DEBUG_USAGE_LIMITS` set: providers with
/// made-up limits, so the bar can be seen without reading a real account.
/// Each takes the place of the server's provider of its driver, if there is
/// one, so no provider shows twice. Their instance ids name nothing on the
/// server, so a refresh or a reset of them changes nothing there. With
/// `TERN_DEBUG_USAGE_RESET_IN` set to a number of seconds, Codex's session
/// resets that long after tern started, to see the bar refresh at a reset.
#[cfg(debug_assertions)]
pub(super) fn add_debug_limits(providers: &mut Vec<ServerProvider>) {
    if std::env::var_os("TERN_DEBUG_USAGE_LIMITS").is_none() {
        return;
    }
    let now = Timestamp::now();
    let at = |minutes: i64| {
        now.checked_add(jiff::SignedDuration::from_mins(minutes))
            .unwrap_or(now)
            .to_string()
    };
    let checked = at(-3);
    let base = |id: &str, name: &str, driver: &str| {
        serde_json::json!({
            "instanceId": id, "driver": driver, "displayName": name,
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" }, "models": [],
        })
    };
    let mut claude = base("debug-claude", "Claude", "claudeAgent");
    claude["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "seven_day_fable", "kind": "weekly", "label": "Weekly · Fable",
              "usedPercent": 12, "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 41,
              "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 28.4,
              "resetsAt": at(130), "windowDurationMins": 300 },
        ],
    });
    let mut codex = base("debug-codex", "Codex", "codex");
    codex["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "primary", "kind": "session", "label": "Session", "usedPercent": 95,
              "resetsAt": debug_reset().unwrap_or_else(|| at(42)), "windowDurationMins": 300 },
            { "id": "secondary", "kind": "weekly", "label": "Weekly", "usedPercent": 63,
              "resetsAt": at(9 * 24 * 60), "windowDurationMins": 10080 },
        ],
        "resetCredits": { "availableCount": 1, "nextExpiresAt": at(4 * 24 * 60 + 90) },
        "externalUsage": { "label": "Usage dashboard", "url": "https://example.com/usage" },
    });
    let mut cursor = base("debug-cursor", "Cursor", "cursor");
    cursor["usageLimits"] = serde_json::json!({
        "checkedAt": checked, "windows": [], "needsUsageAccess": true,
    });
    let mut grok = base("debug-grok", "Grok", "grok");
    grok["auth"] = serde_json::json!({ "status": "unauthenticated" });
    providers.retain(|provider| !provider.instance_id.starts_with("debug-"));
    for made_up in [claude, codex, cursor, grok]
        .into_iter()
        .filter_map(|provider| serde_json::from_value::<ServerProvider>(provider).ok())
    {
        match providers
            .iter()
            .position(|provider| provider.driver == made_up.driver)
        {
            Some(index) => providers[index] = made_up,
            None => providers.push(made_up),
        }
    }
}
