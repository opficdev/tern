//! The Claude accounts, as rows of Claude Code's card in the providers
//! settings: the account the CLI is signed in to, each account kept in the
//! user's order with its last known limits, a switch and a menu to move,
//! rename or remove it, then whether tern switches on a usage limit, how it
//! picks the account and whether it goes back to the first. "Add Account" signs the CLI in
//! to another account in a terminal on the server, then asks whether to
//! keep using it ([`tern_providers::claude_add`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_providers::claude_accounts::Account;
use tern_providers::claude_add::{Choice, Phase};
use tern_providers::claude_switch::{Move, Strategy};
use tern_providers::usage_limits;

use crate::claude_accounts::AccountError;
use crate::prefs::{self, Prefs};
use crate::workspace::{self, AccountsShown, AddShown, ClaudeAddShown, ProvidersShown};
use tern_ui::l10n::{AccountStrings, t};
use tern_ui::look::{self, Lucide};

fn at(cx: &App) -> &'static AccountStrings {
    t(cx).accounts
}

/// What an account step's failure says.
pub fn describe(error: &AccountError, cx: &App) -> String {
    let at = at(cx);
    match error {
        AccountError::SignedOut => at.error_signed_out.to_owned(),
        AccountError::Sealed => at.error_sealed.to_owned(),
        AccountError::Broken => at.error_broken.to_owned(),
        AccountError::Missing => at.error_missing.to_owned(),
        AccountError::AlreadyActive => at.error_already.to_owned(),
        AccountError::Unknown => at.error_unknown.to_owned(),
        AccountError::NotInTests => at.error_in_tests.to_owned(),
        AccountError::Failed(error) => (at.error_failed)(error),
    }
}

/// The accounts, as Claude Code's card shows them.
pub struct ClaudeAccountsView {
    /// The account being renamed, and the field its name is typed in.
    renaming: Option<(String, Entity<InputState>)>,
    /// Where the settings scroll to when the accounts are asked for.
    anchor: ScrollAnchor,
    _subscriptions: Vec<Subscription>,
}

impl ClaudeAccountsView {
    pub fn new(anchor: ScrollAnchor, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            renaming: None,
            anchor,
            _subscriptions: vec![
                cx.observe_global_in::<AccountsShown>(window, |_, _, cx| cx.notify()),
                cx.observe_global_in::<ClaudeAddShown>(window, |_, _, cx| cx.notify()),
                cx.observe_global_in::<Prefs>(window, |_, _, cx| cx.notify()),
            ],
        }
    }

    fn start_rename(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let id = account.id.clone();
        let name = account.label.clone().unwrap_or_default();
        let placeholder = account.email.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(name)
        });
        let editing =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.finish_rename(true, cx)
                    }
                    _ => {}
                },
            );
        input.update(cx, |input, cx| input.focus(window, cx));
        self._subscriptions.push(editing);
        self.renaming = Some((id, input));
        cx.notify();
    }

    fn finish_rename(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some((id, input)) = self.renaming.take() else {
            return;
        };
        if save {
            let label = input.read(cx).value().to_string();
            workspace::rename_claude_account(id, label, cx);
        }
        cx.notify();
    }

    /// The accounts and the account the CLI is signed in to, as one row of
    /// the card.
    fn render_accounts(
        &self,
        shown: &AccountsShown,
        accounts: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let at = at(cx);
        let theme = cx.theme();
        let kept = shown
            .signed_in
            .as_deref()
            .and_then(|id| shown.accounts.iter().find(|account| account.id == id));
        let current = match (&shown.signed_in, kept) {
            (None, _) => at.signed_out.to_owned(),
            (Some(_), Some(account)) => (at.current_help)(account.name()),
            (Some(_), None) => at.current_not_kept.to_owned(),
        };
        let error = shown.error.as_ref().map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(look::with_code(&describe(error, cx), cx))
        });
        let info = |text: String| {
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Info).size_3p5().flex_none())
                .child(text)
        };
        let remote = (!shown.local).then(|| info(at.remote.to_owned()));
        // Every account at its limit says when tern carries on; else a
        // switch may wait for the turns running.
        let waiting = match shown.all_limited {
            Some(wake) => {
                let locale = tern_ui::text::locale(cx);
                let when = wake.map(|at| tern_core::timestamps::ahead_now(at, locale));
                Some(info((at.all_limited)(when.as_deref())))
            }
            None => shown.waiting.then(|| info(at.waiting_for_turns.to_owned())),
        };
        let running = shown
            .running_notice
            .as_deref()
            .map(|name| info((at.switched_while_running)(name)));
        let list = if accounts.is_empty() {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(at.empty)
                .into_any_element()
        } else {
            v_flex()
                .rounded(px(look::RADIUS_XL))
                .border_1()
                .border_color(theme.border)
                .children(accounts)
                .into_any_element()
        };
        let help = v_flex()
            .gap_0p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(at.section_help)
            .child(current)
            .into_any_element();
        let adding = workspace::claude_add_shown(cx);
        let connected = cx
            .try_global::<ProvidersShown>()
            .and_then(|shown| shown.0.as_ref())
            .is_some_and(|state| state.connected);
        let add = Button::new("add-claude-account")
            .outline()
            .small()
            .icon(Lucide::UserPlus)
            .label(at.add)
            .tooltip(at.add_help)
            .loading(matches!(
                adding.as_ref().map(|adding| &adding.phase),
                Some(Phase::Keeping)
            ))
            .disabled(!shown.local || !connected || shown.busy || adding.is_some())
            .on_click(|_, _, cx| workspace::add_claude_account(cx));
        let under = v_flex()
            .gap_2()
            .children(error)
            .children(remote)
            .children(waiting)
            .children(running)
            .children(adding.map(|adding| render_adding(adding, cx)))
            .child(list)
            .into_any_element();
        super::row(at.section, help, add.into_any_element(), Some(under), cx)
    }

    /// One account: its place in the user's order, its name, whether it is
    /// in use, who it is and its limits, then a switch and its menu.
    fn render_account(
        &self,
        index: usize,
        count: usize,
        account: &Account,
        shown: &AccountsShown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let at = at(cx);
        let locale = tern_ui::text::locale(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let active = shown.signed_in.as_deref() == Some(account.id.as_str());
        let now = Timestamp::now();

        let renaming = self
            .renaming
            .as_ref()
            .filter(|(id, _)| *id == account.id)
            .map(|(_, input)| input.clone());
        let name = match renaming {
            Some(input) => Input::new(&input).small().w(px(240.)).into_any_element(),
            None => div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_medium()
                .child(account.name().to_owned())
                .into_any_element(),
        };
        let place = div()
            .flex_none()
            .min_w(px(12.))
            .text_sm()
            .text_color(muted)
            .child((index + 1).to_string());
        let badge = active.then(|| {
            div()
                .flex_none()
                .px_1p5()
                .rounded(px(4.))
                .bg(theme.success.opacity(0.12))
                .text_color(theme.success)
                .text_size(px(11.))
                .font_medium()
                .child(at.in_use)
        });
        // Who it is, when the name does not already say.
        let who: Vec<&str> = [
            account.label.as_ref().and(account.email.as_deref()),
            account.organization.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|who| *who != account.name())
        .collect();
        let limits = match &account.limits {
            Some(limits) if !limits.windows.is_empty() => {
                let windows: Vec<String> = limits
                    .windows
                    .iter()
                    .map(|known| {
                        let window = known.window();
                        let used = if known
                            .resets_at
                            .as_deref()
                            .and_then(|at| at.parse::<Timestamp>().ok())
                            .is_some_and(|at| at <= now)
                        {
                            0.
                        } else {
                            known.used_percent
                        };
                        format!(
                            "{} {}%",
                            usage_limits::short_label(&window, locale),
                            usage_limits::percent(used)
                        )
                    })
                    .collect();
                let fullest = limits
                    .windows
                    .iter()
                    .filter(|window| window.used_percent >= 100.)
                    .filter_map(|window| window.resets_at.as_deref())
                    .filter_map(|at| usage_limits::resets_now(at, locale))
                    .next();
                let checked = usage_limits::checked_now(&limits.checked_at, locale);
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().child(windows.join(", ")))
                    .children(fullest.map(|resets| div().text_color(theme.warning).child(resets)))
                    .children(checked.map(|checked| div().child(checked)))
                    .into_any_element()
            }
            _ => div().child(at.limits_unknown).into_any_element(),
        };

        let id = account.id.clone();
        let switch = (!active).then(|| {
            let id = id.clone();
            Button::new(("switch-account", index))
                .outline()
                .small()
                .label(at.switch)
                .tooltip((at.switch_to)(account.name()))
                .disabled(!shown.local || shown.busy)
                .on_click(move |_, _, cx| workspace::switch_claude_account(id.clone(), cx))
        });
        let view = cx.weak_entity();
        let menu_account = account.clone();
        let menu = Button::new(("account-menu", index))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(at.actions)
            .disabled(shown.busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let at = self::at(cx);
                let (view, account) = (view.clone(), menu_account.clone());
                let removed = menu_account.clone();
                let (up, down) = (menu_account.id.clone(), menu_account.id.clone());
                menu.item(
                    PopupMenuItem::new(at.move_up)
                        .icon(Lucide::ArrowUp)
                        .disabled(index == 0)
                        .on_click(move |_, _, cx| {
                            workspace::move_claude_account(up.clone(), Move::Up, cx)
                        }),
                )
                .item(
                    PopupMenuItem::new(at.move_down)
                        .icon(Lucide::ArrowDown)
                        .disabled(index + 1 >= count)
                        .on_click(move |_, _, cx| {
                            workspace::move_claude_account(down.clone(), Move::Down, cx)
                        }),
                )
                .separator()
                .item(PopupMenuItem::new(at.rename).icon(Lucide::Pencil).on_click(
                    move |_, window, cx| {
                        let _ = view.update(cx, |view, cx| view.start_rename(&account, window, cx));
                    },
                ))
                .item(
                    PopupMenuItem::new(at.remove)
                        .icon(Lucide::Trash)
                        .on_click(move |_, window, cx| remove_dialog(&removed, window, cx)),
                )
            });
        let _ = window;
        h_flex()
            .w_full()
            .gap_4()
            .px_4()
            .py_3()
            .when(index > 0, |this| {
                this.border_t_1().border_color(theme.border)
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(place)
                            .child(name)
                            .children(badge),
                    )
                    .when(!who.is_empty(), |this| {
                        this.child(div().text_xs().text_color(muted).child(who.join(", ")))
                    })
                    .child(div().text_xs().text_color(muted).child(limits)),
            )
            .child(h_flex().flex_none().gap_1().children(switch).child(menu))
            .into_any_element()
    }
}

/// Adding an account: what it waits for, with the sign-in's terminal, or
/// the question it ends with, as upstream's onboarding terminal sits in a
/// bordered box with a strip above it.
fn render_adding(adding: AddShown, cx: &App) -> AnyElement {
    let at = at(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let frame = || {
        v_flex()
            .w_full()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
    };
    match (&adding.phase, adding.terminal) {
        (Phase::Keeping, _) => div()
            .text_xs()
            .text_color(muted)
            .child(at.keeping)
            .into_any_element(),
        (Phase::SigningIn, terminal) => frame()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .child(div().text_color(theme.foreground).child(at.signing_in))
                            .child(div().text_color(muted).child(at.terminal_hint)),
                    )
                    .child(
                        Button::new("cancel-adding-claude")
                            .ghost()
                            .xsmall()
                            .label(t(cx).cancel)
                            .on_click(|_, _, cx| workspace::cancel_adding_claude(cx)),
                    ),
            )
            .child(
                div()
                    .h(px(256.))
                    .w_full()
                    .children(terminal.map(|terminal| terminal.into_any_element())),
            )
            .into_any_element(),
        (Phase::Finished { .. }, _) => {
            let Some(added) = adding.added else {
                return div()
                    .text_xs()
                    .text_color(muted)
                    .child(at.keeping_added)
                    .into_any_element();
            };
            let previous = adding.previous.filter(|_| adding.can_go_back);
            let buttons = h_flex()
                .gap_1p5()
                .flex_none()
                .when_some(previous.as_ref(), |this, _| {
                    this.child(
                        Button::new("adding-claude-go-back")
                            .outline()
                            .small()
                            .label(at.go_back)
                            .on_click(|_, _, cx| {
                                workspace::finish_adding_claude(Choice::GoBack, cx)
                            }),
                    )
                })
                .child(
                    Button::new("adding-claude-keep")
                        .primary()
                        .small()
                        .label(if previous.is_some() {
                            at.keep_new
                        } else {
                            at.done
                        })
                        .on_click(|_, _, cx| workspace::finish_adding_claude(Choice::KeepNew, cx)),
                );
            frame()
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .px_4()
                        .py_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_sm()
                                        .font_medium()
                                        .child(
                                            Icon::new(Lucide::UserCheck)
                                                .size_4()
                                                .text_color(theme.success),
                                        )
                                        .child((at.added)(&added)),
                                )
                                .children(previous.map(|previous| {
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child((at.finish_help)(&previous))
                                })),
                        )
                        .child(buttons),
                )
                .into_any_element()
        }
    }
}

/// Asks before forgetting an account.
fn remove_dialog(account: &Account, window: &mut Window, cx: &mut App) {
    let (id, name) = (account.id.clone(), account.name().to_owned());
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let at = at(cx);
        let id = id.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title((at.remove_title)(&name))
            .description(at.remove_body)
            .ok_text(at.remove)
            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
            .cancel_text(t(cx).cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                workspace::remove_claude_account(id.clone(), cx);
                true
            })
    });
}

impl Render for ClaudeAccountsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = workspace::accounts_shown(cx);
        let at = at(cx);
        let count = shown.accounts.len();
        let accounts: Vec<AnyElement> = shown
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| self.render_account(index, count, account, &shown, window, cx))
            .collect();
        let prefs = prefs::get(cx);
        let auto_switch = super::row(
            at.auto_switch,
            super::help_text(at.auto_switch_help, cx),
            Switch::new("auto-switch-claude")
                .checked(prefs.auto_switch_claude)
                .on_change(|on, _, cx| prefs::set_auto_switch_claude(*on, cx))
                .into_any_element(),
            None,
            cx,
        );
        // The order and the strategy apply to a switch the user makes from
        // a menu too, so they show whether or not tern switches by itself.
        let strategy = super::row(
            at.strategy,
            super::help_text(at.strategy_help, cx),
            crate::settings_page::choices(
                "claude-strategy",
                Strategy::ALL.map(|strategy| {
                    let label = match strategy {
                        Strategy::MostRoom => at.strategy_most_room,
                        Strategy::InOrder => at.strategy_in_order,
                    };
                    (strategy, label)
                }),
                prefs.claude_strategy,
                prefs::set_claude_strategy,
                cx,
            ),
            None,
            cx,
        );
        let return_to_first = super::row(
            at.return_to_first,
            super::help_text(at.return_to_first_help, cx),
            Switch::new("claude-return-to-first")
                .checked(prefs.claude_return_to_first)
                .disabled(!prefs.auto_switch_claude)
                .on_change(|on, _, cx| prefs::set_claude_return_to_first(*on, cx))
                .into_any_element(),
            None,
            cx,
        );
        v_flex()
            .id("claude-accounts")
            .w_full()
            .anchor_scroll(Some(self.anchor.clone()))
            .child(self.render_accounts(&shown, accounts, cx))
            .child(auto_switch)
            .child(strategy)
            .child(return_to_first)
    }
}
