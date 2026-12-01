//! The bar along the bottom of the window, as Orca shows one: a compact item
//! per provider that reports usage limits, with its icon, how full its
//! busiest window is and the share used. Resting the pointer on an item shows
//! its details, a click keeps them open, and right-clicking the bar chooses
//! which providers show.

use std::time::{Duration, Instant};

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::popover::Popover;
use tern_client::usage_limits::{self, LimitsState, ProviderLimits, Status};
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::{ResetCredits, ResetOutcome, UsageLimits, UsageWindow};

use super::*;

/// How long the pointer rests on an item before its details show, and how
/// long they stay once it leaves, as Orca has them.
const OPEN_DELAY: Duration = Duration::from_millis(150);
const CLOSE_DELAY: Duration = Duration::from_millis(80);
/// About how wide an item is with its reset time. When the bar cannot fit
/// every item that wide, the times are left out.
const ITEM_WITH_RESET: f32 = 170.;
const ICON_SIZE: f32 = 13.;

/// Which provider's details show over the bar.
#[derive(Default)]
pub(super) struct UsageCard {
    /// The provider instance whose details show, and whether a click keeps
    /// them open.
    open: Option<(String, bool)>,
    /// The item the pointer is on.
    over_item: Option<String>,
    /// Whether the pointer is on the details.
    over_card: bool,
    /// Shows or hides the details once the pointer has rested.
    _timer: Option<Task<()>>,
}

impl UsageCard {
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

impl Workspace {
    /// The status bar, when it is on and a provider of the active server can
    /// report limits. It shows those the user chose, or else those set up.
    pub(super) fn render_status_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prefs = prefs::get(cx);
        if !prefs.status_bar {
            return None;
        }
        let providers = &self.servers.active()?.config.as_ref()?.providers;
        let items = usage_limits::providers(providers);
        if items.is_empty() {
            return None;
        }
        let shown: Vec<&ProviderLimits> = items
            .iter()
            .filter(|item| prefs.usage_providers.is_visible(item))
            .collect();
        let room = f32::from(window.viewport_size().width) - 16.;
        let resets = shown.len() as f32 * ITEM_WITH_RESET <= room;
        let locale = l10n::locale(cx);
        let workspace = cx.weak_entity();
        let focused = window.focused(cx);
        let theme = cx.theme();
        let bar = h_flex()
            .id("status-bar")
            // Orca's: 24px, its items 11px text, a little room between.
            .h(px(24.))
            .flex_shrink_0()
            .px_2()
            .gap_3()
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .children(shown.into_iter().map(|item| {
                let instance = item.instance_id.to_owned();
                let open = self.usage_card.open.as_ref();
                let showing = open.is_some_and(|(open, _)| *open == instance);
                let pinned = open.is_some_and(|(open, pinned)| *open == instance && *pinned);
                let on_hover = {
                    let (workspace, instance) = (workspace.clone(), instance.clone());
                    move |hovered: &bool, _: &mut Window, cx: &mut App| {
                        let _ = workspace.update(cx, |this, cx| {
                            this.hover_usage_item(&instance, *hovered, cx)
                        });
                    }
                };
                let on_open_change = {
                    let (workspace, instance) = (workspace.clone(), instance.clone());
                    move |open: &bool, _: &mut Window, cx: &mut App| {
                        let _ = workspace
                            .update(cx, |this, cx| this.click_usage_item(&instance, *open, cx));
                    }
                };
                let workspace = workspace.clone();
                Popover::new(ElementId::Name(format!("usage-{instance}").into()))
                    .anchor(Anchor::BottomLeft)
                    .w(px(260.))
                    .p(px(10.))
                    .open(showing)
                    // Shown on hover, the details leave focus where it is, so
                    // typing goes on. A click moves it in, for Escape.
                    .when_some(focused.as_ref().filter(|_| !pinned), |this, focused| {
                        this.track_focus(focused)
                    })
                    .on_open_change(on_open_change)
                    .trigger(UsageItem {
                        id: ElementId::Name(format!("usage-item-{instance}").into()),
                        open: showing,
                        on_hover: Box::new(on_hover),
                        children: bar_item(item, resets, locale, cx),
                    })
                    .content(move |_, _, cx| card(&workspace, &instance, cx))
            }))
            .context_menu({
                let workspace = workspace.clone();
                move |menu, _, cx| providers_menu(menu, &workspace, cx)
            });
        Some(bar.into_any_element())
    }

    /// Notes the pointer coming onto or leaving the item of `instance`, to
    /// show its details once it rests there or hide them once it left.
    fn hover_usage_item(&mut self, instance: &str, hovered: bool, cx: &mut Context<Self>) {
        let card = &mut self.usage_card;
        if hovered {
            card.over_item = Some(instance.to_owned());
            match &card.open {
                Some((open, _)) if open == instance => card._timer = None,
                // Details a click kept open stay until closed.
                Some((_, true)) => {}
                _ => self.settle_usage_card_after(OPEN_DELAY, cx),
            }
        } else {
            if card.over_item.as_deref() == Some(instance) {
                card.over_item = None;
            }
            self.settle_usage_card_after(CLOSE_DELAY, cx);
        }
    }

    /// Notes the pointer coming onto or leaving the details, which stay
    /// while it is on them.
    fn hover_usage_card(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.usage_card.over_card = hovered;
        if hovered {
            self.usage_card._timer = None;
        } else {
            self.settle_usage_card_after(CLOSE_DELAY, cx);
        }
    }

    fn settle_usage_card_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.usage_card._timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| this.settle_usage_card(cx));
        }));
    }

    /// Shows the details of the item the pointer rests on, or none, unless
    /// a click keeps some open or the pointer is on them.
    fn settle_usage_card(&mut self, cx: &mut Context<Self>) {
        let card = &mut self.usage_card;
        if card.over_card || matches!(card.open, Some((_, true))) {
            return;
        }
        let next = card.over_item.clone().map(|instance| (instance, false));
        if card.open != next {
            card.open = next;
            self.usage_card_shown(cx);
            cx.notify();
        }
    }

    /// Reads the limits again as their details come up, unless that was done
    /// a short while ago, as upstream's usage page does when it opens.
    fn usage_card_shown(&mut self, _: &mut Context<Self>) {
        if !self.usage_card.is_open() {
            return;
        }
        if let Some(server) = self.servers.active_mut()
            && server.status == ConnectionStatus::Connected
            && server.limits_refresh.start_automatic(Instant::now())
        {
            server.backend.refresh_limits();
        }
    }

    /// Takes in a click on the item of `instance`, or a dismissal of its
    /// details: a click keeps them open, and a second one or a click
    /// elsewhere closes them.
    fn click_usage_item(&mut self, instance: &str, open: bool, cx: &mut Context<Self>) {
        let card = &mut self.usage_card;
        card._timer = None;
        let hovered = card.over_item.as_deref() == Some(instance);
        let showing = match &card.open {
            Some((shown, pinned)) if shown == instance => Some(*pinned),
            _ => None,
        };
        card.open = match showing {
            // Details that came up on hover stay once the item is clicked.
            Some(false) if hovered => Some((instance.to_owned(), true)),
            Some(_) => None,
            None if open => Some((instance.to_owned(), true)),
            None => card.open.take(),
        };
        self.usage_card_shown(cx);
        cx.notify();
    }

    /// Hides the details over the bar, as an action in them starts.
    fn close_usage_card(&mut self, cx: &mut Context<Self>) {
        self.usage_card.open = None;
        self.usage_card._timer = None;
        cx.notify();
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

type HoverHandler = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// An item in the bar, which lights up while its details show.
#[derive(IntoElement)]
struct UsageItem {
    id: ElementId,
    open: bool,
    on_hover: HoverHandler,
    children: Vec<AnyElement>,
}

impl Selectable for UsageItem {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for UsageItem {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let highlight = cx.theme().accent.opacity(0.7);
        h_flex()
            .id(self.id)
            .flex_shrink_0()
            .gap(px(6.))
            .px_1()
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .when(self.open, |this| this.bg(highlight))
            .hover(move |style| style.bg(highlight))
            .on_hover(self.on_hover)
            .children(self.children)
    }
}

/// A provider's mark: the logo upstream's web app shows for it, else a
/// neutral glyph.
pub fn provider_icon(driver: Option<&str>, size: f32, cx: &App) -> Icon {
    let theme = cx.theme();
    let (svg, color): (&[u8], Hsla) = match driver {
        Some("codex") => (
            include_bytes!("../../assets/providers/openai.svg"),
            theme.foreground,
        ),
        Some("claudeAgent") => (
            include_bytes!("../../assets/providers/claude.svg"),
            tern_ui::theme::claude_mark(),
        ),
        Some("antigravity") => (
            include_bytes!("../../assets/providers/google.svg"),
            tern_ui::theme::google_mark(),
        ),
        Some("cursor") => (
            include_bytes!("../../assets/providers/cursor.svg"),
            theme.foreground,
        ),
        _ => {
            return Icon::new(IconName::Bot)
                .size(px(size))
                .text_color(theme.muted_foreground);
        }
    };
    Icon::default().data(svg).size(px(size)).text_color(color)
}

/// What a provider's item holds: its icon, then, for its busiest window,
/// when it resets or an urgent window for some models, a small bar and the
/// share used. A provider without windows shows its icon alone, dimmed.
fn bar_item(
    item: &ProviderLimits,
    resets: bool,
    locale: tern_client::Locale,
    cx: &App,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    let icon = provider_icon(item.driver, ICON_SIZE, cx);
    let muted = |text: String| {
        div()
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .whitespace_nowrap()
            .child(text)
            .into_any_element()
    };
    let windows = match &item.state {
        LimitsState::Windows(windows) => windows,
        LimitsState::NeedsAccess => {
            return vec![div().opacity(0.5).child(icon).into_any_element()];
        }
        LimitsState::Unavailable(_) | LimitsState::Empty => {
            return vec![
                div().opacity(0.5).child(icon).into_any_element(),
                muted("--".into()),
            ];
        }
    };
    let Some(headline) = usage_limits::headline(windows) else {
        return vec![icon.into_any_element()];
    };
    let beside = match usage_limits::scoped_alert(windows) {
        Some(alert) => Some(format!(
            "{} {}%",
            usage_limits::short_label(alert, locale),
            usage_limits::percent(alert.used_percent)
        )),
        None if resets && usage_limits::status(headline.used_percent) != Status::Urgent => headline
            .resets_at
            .as_deref()
            .and_then(|at| usage_limits::until_now(at, locale)),
        None => None,
    };
    let mut children = vec![icon.into_any_element()];
    children.extend(beside.map(muted));
    children.push(meter(headline.used_percent, px(28.), cx).into_any_element());
    // The bar's text is 11px, as Orca's, smaller than the card's.
    children.push(
        percent_text(headline.used_percent, cx)
            .w(px(34.))
            .text_size(px(11.))
            .into_any_element(),
    );
    children
}

/// The color a window's bar and share take.
fn status_color(used_percent: f64, cx: &App) -> Hsla {
    let theme = cx.theme();
    match usage_limits::status(used_percent) {
        Status::Ok => theme.success,
        Status::Warning => theme.warning,
        Status::Urgent => theme.danger,
    }
}

/// How full a window is, as a short bar in its status color.
fn meter(used_percent: f64, width: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let share = f32::from(usage_limits::percent(used_percent)) / 100.;
    div()
        .w(width)
        .h(px(5.))
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted_foreground.opacity(0.2))
        .child(
            div()
                .h_full()
                .w(relative(share))
                .bg(status_color(used_percent, cx)),
        )
}

/// The share used, in a fixed width so items line up, colored once it
/// warns.
fn percent_text(used_percent: f64, cx: &App) -> Div {
    let color = match usage_limits::status(used_percent) {
        Status::Ok => cx.theme().foreground,
        _ => status_color(used_percent, cx),
    };
    div()
        .w(px(36.))
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_right()
        .text_size(px(12.))
        .font_medium()
        .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .text_color(color)
        .child(format!("{}%", usage_limits::percent(used_percent)))
}

/// The menu that chooses which providers show in the bar, from a right
/// click on it.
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
fn card(workspace: &WeakEntity<Workspace>, instance: &str, cx: &mut App) -> AnyElement {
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
    let refreshing = this.limits_refreshing();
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
    let close = {
        let workspace = workspace.clone();
        move |cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| this.close_usage_card(cx));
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
                .label(external.label)
                .on_click(move |_, _, cx| cx.open_url(&external.url))
        });

    // Claude's limits are the account's, so the card offers another one.
    let accounts =
        (item.driver == Some(accounts::CLAUDE)).then(|| {
            match accounts::switch_control("usage-card", false, cx) {
                Some(control) => h_flex().child(control).into_any_element(),
                None => note(t.accounts.remote.into()).into_any_element(),
            }
        });
    let workspace = workspace.clone();
    v_flex()
        .id("usage-card")
        .gap_2()
        .text_xs()
        .on_hover(move |hovered, _, cx| {
            let _ = workspace.update(cx, |this, cx| this.hover_usage_card(*hovered, cx));
        })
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

/// A window in the details: its name, when it resets, a small bar and the
/// share used.
fn window_row(window: &UsageWindow, locale: tern_client::Locale, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(muted)
                .child(usage_limits::label(window, locale)),
        )
        .children(
            window
                .resets_at
                .as_deref()
                .and_then(|at| usage_limits::until_now(at, locale))
                .map(|resets| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(muted)
                        .child(resets)
                }),
        )
        .child(meter(window.used_percent, px(30.), cx))
        .child(percent_text(window.used_percent, cx))
        .into_any_element()
}

/// The banked resets, each with a button that redeems one after the user
/// confirms.
fn credit_rows(
    credits: &ResetCredits,
    workspace: &WeakEntity<Workspace>,
    instance: &str,
    close: impl Fn(&mut App) + Clone + 'static,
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
    use tern_client::claude_sign_in::{self, SignInWatch};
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
