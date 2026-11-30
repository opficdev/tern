//! The bar along the bottom of the window, as Orca shows one: an item per
//! provider that reports usage limits, each opening a popover with its
//! windows, when they reset, and what can be done about them.

use gpui_kit::component::popover::Popover;
use tern_client::usage_limits::{self, LimitsState, ProviderLimits};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{ResetCredits, ResetOutcome, UsageLimits, UsageWindow};

use super::*;

/// The most windows an item shows in the bar. The popover shows them all.
const BAR_WINDOWS: usize = 3;

impl Workspace {
    /// The status bar, when it is on and a provider of the active server has
    /// limits to show.
    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !prefs::get(cx).status_bar {
            return None;
        }
        let providers = &self.servers.active()?.config.as_ref()?.providers;
        let items = usage_limits::providers(providers);
        if items.is_empty() {
            return None;
        }
        let locale = l10n::locale(cx);
        let workspace = cx.weak_entity();
        let theme = cx.theme();
        let bar = h_flex()
            .h(px(24.))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_xs()
            .children(items.iter().map(|item| {
                let id = SharedString::from(format!("usage-{}", item.instance_id));
                let instance = item.instance_id.to_owned();
                let workspace = workspace.clone();
                Popover::new(ElementId::Name(id.clone()))
                    .anchor(Anchor::BottomLeft)
                    .trigger(
                        Button::new(ElementId::Name(id))
                            .ghost()
                            .xsmall()
                            .tooltip((t(cx).usage_of)(item.name))
                            .child(bar_item(item, locale, cx)),
                    )
                    .content(move |_, _, cx| {
                        let popover = cx.entity();
                        let dismiss = move |window: &mut Window, cx: &mut App| {
                            popover.update(cx, |state, cx| state.dismiss(window, cx));
                        };
                        popover_content(&workspace, &instance, dismiss, cx)
                    })
            }));
        Some(bar.into_any_element())
    }

    /// Asks the active server to read every provider's limits again.
    fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        if let Some(backend) = self.backend() {
            backend.refresh_limits();
            self.limits_refreshing = true;
            cx.notify();
        }
    }

    /// Takes in how a refresh of the limits ended.
    pub(super) fn limits_refreshed(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.limits_refreshing = false;
        if let Err(error) = result {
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

/// A provider's item in the bar: its name, then each window's short name,
/// a small bar and the share used, or why there are none.
fn bar_item(item: &ProviderLimits, locale: tern_client::Locale, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let t = t(cx);
    let note = |text: &'static str| {
        div()
            .text_color(theme.muted_foreground)
            .child(text)
            .into_any_element()
    };
    let windows = match &item.state {
        LimitsState::Windows(windows) => windows
            .iter()
            .take(BAR_WINDOWS)
            .map(|window| {
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(usage_limits::short_label(window, locale)),
                    )
                    .child(meter(window.used_percent, px(28.), px(5.), cx))
                    .child(percent_text(window.used_percent, cx).text_size(px(11.)))
                    .into_any_element()
            })
            .collect(),
        LimitsState::SignedOut => vec![note(t.usage_sign_in_short)],
        LimitsState::NeedsAccess => vec![note(t.usage_set_up)],
        LimitsState::Unavailable(_) | LimitsState::Empty => vec![note("—")],
    };
    h_flex()
        .gap_2()
        .child(
            div()
                .text_color(theme.foreground)
                .font_medium()
                .child(SharedString::from(item.name.to_owned())),
        )
        .children(windows)
        .into_any_element()
}

/// How full a window is, filled in the warning color from
/// [`usage_limits::WARNING_PERCENT`].
fn meter(used_percent: f64, width: impl Into<Length> + Clone, height: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let fill = if usage_limits::status(used_percent) != usage_limits::Status::Ok {
        theme.warning
    } else {
        theme.muted_foreground
    };
    let share = f32::from(usage_limits::percent(used_percent)) / 100.;
    div()
        .w(width)
        .h(height)
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted_foreground.opacity(0.2))
        .child(div().h_full().w(relative(share)).bg(fill))
}

fn percent_text(used_percent: f64, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .when(
            usage_limits::status(used_percent) != usage_limits::Status::Ok,
            |this| this.text_color(theme.warning),
        )
        .child(format!("{}%", usage_limits::percent(used_percent)))
}

/// What a provider's popover shows, read from the workspace each time it
/// draws, so a refresh shows in it at once.
fn popover_content(
    workspace: &WeakEntity<Workspace>,
    instance: &str,
    dismiss: impl Fn(&mut Window, &mut App) + Clone + 'static,
    cx: &mut App,
) -> AnyElement {
    let Some(this) = workspace.upgrade() else {
        return div().into_any_element();
    };
    let this = this.read(cx);
    let Some(provider) = this.provider(instance) else {
        return div().into_any_element();
    };
    let Some(item) = usage_limits::providers(std::slice::from_ref(provider)).pop() else {
        return div().into_any_element();
    };
    let refreshing = this.limits_refreshing;
    let saved_instance = this
        .servers
        .active()
        .and_then(|server| server.config.as_ref())
        .and_then(|config| config.settings.provider_instances.get(instance))
        .cloned();
    let locale = l10n::locale(cx);
    let t = t(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let name = item.name.to_owned();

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
            v_flex()
                .child(div().text_sm().font_semibold().child((t.usage_of)(&name)))
                .children(
                    item.limits
                        .and_then(|limits| usage_limits::checked_now(&limits.checked_at, locale))
                        .map(|checked| div().text_xs().text_color(muted).child(checked)),
                ),
        )
        .child(refresh);

    let note = |text: String| div().text_sm().text_color(muted).child(text);
    let body = match &item.state {
        LimitsState::Windows(windows) => v_flex()
            .gap_3()
            .children(windows.iter().map(|window| window_row(window, locale, cx)))
            .into_any_element(),
        LimitsState::SignedOut => note(t.usage_sign_in.into()).into_any_element(),
        LimitsState::NeedsAccess => {
            let workspace = workspace.clone();
            let driver = item.driver.unwrap_or(instance).to_owned();
            let instance = instance.to_owned();
            let dismiss = dismiss.clone();
            v_flex()
                .gap_2()
                .child(note(t.usage_needs_access.into()))
                .child(
                    h_flex().child(
                        Button::new("allow-usage-access")
                            .small()
                            .primary()
                            .label(t.allow_usage_access)
                            .on_click(move |_, window, cx| {
                                dismiss(window, cx);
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
        LimitsState::Empty => note(t.usage_none.into()).into_any_element(),
    };

    let credits = item
        .limits
        .and_then(|limits| limits.reset_credits.as_ref())
        .filter(|_| !matches!(item.state, LimitsState::SignedOut))
        .map(|credits| credit_rows(credits, workspace, instance, dismiss.clone(), locale, cx));
    let external = item
        .limits
        .and_then(|limits: &UsageLimits| limits.external_usage.clone())
        .map(|external| {
            Button::new("external-usage")
                .ghost()
                .small()
                .compact()
                .icon(IconName::ExternalLink)
                .label(external.label)
                .on_click(move |_, _, cx| cx.open_url(&external.url))
        });

    v_flex()
        .w(px(300.))
        .gap_3()
        .child(header)
        .child(body)
        .children(credits.map(|credits| {
            v_flex()
                .pt_3()
                .border_t_1()
                .border_color(theme.border)
                .child(credits)
        }))
        .children(external.map(|external| h_flex().child(external)))
        .into_any_element()
}

/// A window in the popover: its name and share used, a bar, and when it
/// resets.
fn window_row(window: &UsageWindow, locale: tern_client::Locale, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .text_sm()
                .child(usage_limits::label(window, locale))
                .child(percent_text(window.used_percent, cx).font_medium()),
        )
        .child(meter(window.used_percent, relative(1.), px(6.), cx))
        .children(
            window
                .resets_at
                .as_deref()
                .and_then(|at| usage_limits::resets_now(at, locale))
                .map(|resets| div().text_xs().text_color(muted).child(resets)),
        )
        .into_any_element()
}

/// The banked resets, each with a button that redeems one after the user
/// confirms.
fn credit_rows(
    credits: &ResetCredits,
    workspace: &WeakEntity<Workspace>,
    instance: &str,
    dismiss: impl Fn(&mut Window, &mut App) + Clone + 'static,
    locale: tern_client::Locale,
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
                let dismiss = dismiss.clone();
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
                                    dismiss(window, cx);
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
        alert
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
        alert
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

/// For a debug build run with `TERN_DEBUG_USAGE_LIMITS` set: providers with
/// made-up limits beside the server's, so the bar can be seen without
/// reading a real account. Their instance ids name nothing on the server, so
/// a refresh or a reset of them changes nothing there.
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
              "resetsAt": at(42), "windowDurationMins": 300 },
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
    providers.extend(
        [claude, codex, cursor, grok]
            .into_iter()
            .filter_map(|provider| serde_json::from_value(provider).ok()),
    );
}
