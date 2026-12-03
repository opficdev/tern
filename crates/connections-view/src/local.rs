//! The server on this Mac: pairing with it on launch, starting one when
//! none runs, and what the connect form says about it.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections::cli::{self as local, Look, PairError, ServerEvent, Supervisor};
use tern_connections::local_server::{self as decide, Found, Local, Offer, Plan, Situation};
use tern_connections::saved;
use tern_connections::servers::ServerKey;
use tern_core::Endpoint;
use tern_ui::look::{Lucide, Spinner};

use crate::host::Host;
use crate::prefs;
use crate::text::t;

/// How long a server tern started may take before it answers.
const START_TIMEOUT: Duration = Duration::from_secs(120);
/// How often tern looks for the server it started.
const START_POLL: Duration = Duration::from_millis(500);

/// What tern is doing about this Mac's server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Looking,
    Pairing,
    Starting,
    /// What went wrong, as the connect form says it.
    Failed(SharedString),
}

/// What tern knows of this Mac's server.
#[derive(Default)]
pub struct LocalState {
    pub phase: Phase,
    /// What tern found the last time it looked.
    look: Option<Look>,
    /// The settings that lead to looking again when they change.
    settings: Option<(Option<String>, bool)>,
    /// The window the workspace is in.
    window: Option<AnyWindowHandle>,
    _task: Option<Task<()>>,
    _events: Option<Task<()>>,
}

impl LocalState {
    /// What tern knows after finding `look`, as if it had just looked.
    pub fn found(look: Look) -> Self {
        Self {
            look: Some(look),
            ..Self::default()
        }
    }
}

/// The server tern runs, kept app-wide so it stops as tern quits.
#[derive(Default)]
pub struct LocalSupervisor(pub Option<Supervisor>);

impl Global for LocalSupervisor {}

/// Ends the server tern runs as tern quits, unless the user chose to keep
/// it running.
pub fn finish_local_server(cx: &mut App) {
    let keep = prefs::get(cx).local_keep_running;
    let supervisor = cx
        .try_global::<LocalSupervisor>()
        .is_some()
        .then(|| cx.global_mut::<LocalSupervisor>().0.take())
        .flatten();
    if let Some(supervisor) = supervisor {
        supervisor.finish(keep);
    }
}

/// Lets the user pick the `t3` CLI, and keeps their choice.
pub fn choose_cli(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).t3_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_t3_cli(Some(path), cx));
        }
    })
    .detach();
}

/// Looks for this Mac's server and the `t3` CLI. With `act`, does what
/// the settings say about what it finds: pair, start one, or ask.
pub fn look_for_local<H: Host>(this: &mut H, act: bool, window: &mut Window, cx: &mut Context<H>) {
    if matches!(this.local().phase, Phase::Pairing | Phase::Starting) {
        return;
    }
    let prefs = prefs::get(cx);
    let local = this.local_mut();
    local.window = Some(window.window_handle());
    local.settings = Some((prefs.t3_cli.clone(), prefs.local_auto_connect));
    local.phase = Phase::Looking;
    cx.notify();
    let chosen = prefs.t3_cli;
    let looked = cx
        .background_executor()
        .spawn(async move { local::look(chosen.as_deref()) });
    this.local_mut()._task = Some(cx.spawn_in(window, async move |this, cx| {
        let look = looked.await;
        let _ = this.update_in(cx, |this, window, cx| {
            this.local_mut().phase = Phase::Idle;
            offer_address(this, &look, window, cx);
            this.local_mut().look = Some(look);
            if act {
                act_on_look(this, window, cx);
            }
            cx.notify();
        });
    }));
}

/// Looks for this Mac's server again from where no window is at hand,
/// such as after it refused its session.
pub fn relook_local<H: Host>(this: &mut H, cx: &mut Context<H>) {
    let Some(window) = this.local().window else {
        return;
    };
    let workspace = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| look_for_local(this, true, window, cx))
        });
    });
}

/// Looks again when a setting that changes what tern finds or does
/// changed, such as the CLI's path.
pub fn local_settings_changed<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let prefs = prefs::get(cx);
    let settings = (prefs.t3_cli.clone(), prefs.local_auto_connect);
    if this.local().settings.as_ref() == Some(&settings) {
        return;
    }
    look_for_local(this, true, window, cx);
}

/// With no server to show and none found on the T3 home, puts the
/// address of a server answering on the default port in the connect
/// form, so only its code is left to paste.
fn offer_address<H: Host>(this: &mut H, look: &Look, window: &mut Window, cx: &mut Context<H>) {
    let Some(address) = &look.default_address else {
        return;
    };
    let server = &this.connect_form().server;
    if !this.following_any() && server.read(cx).value().trim().is_empty() {
        let address = address.clone();
        server.update(cx, |input, cx| input.set_value(address, window, cx));
    }
}

/// What tern knows of the server it found, against the servers it
/// follows.
fn local_server<H: Host>(this: &H, cx: &App) -> Local {
    let Some(found) = this
        .local()
        .look
        .as_ref()
        .and_then(|look| look.found.as_ref())
    else {
        return Local::Stopped;
    };
    let origin = found.ws_origin();
    Local::Running {
        followed: this.follows(&ServerKey(origin.clone())),
        dismissed: prefs::get(cx).dismissed_local.contains(&origin),
    }
}

fn act_on_look<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let prefs = prefs::get(cx);
    let situation = Situation {
        auto_connect: prefs.local_auto_connect,
        auto_start: prefs.local_auto_start,
        own_server: prefs.own_server,
        following_any: this.following_any(),
        local: local_server(this, cx),
        elsewhere: this
            .local()
            .look
            .as_ref()
            .is_some_and(|look| look.default_address.is_some()),
        cli: this
            .local()
            .look
            .as_ref()
            .is_some_and(|look| look.cli.is_some()),
    };
    match decide::plan(&situation) {
        Plan::Stay => {}
        Plan::Pair => pair_local(this, window, cx),
        Plan::Start => start_local(this, window, cx),
        Plan::Ask => ask_to_start(window, cx),
    }
}

/// Pairs with the server found on this Mac and connects. Beside other
/// servers it joins the sidebar, leaving the one on screen.
pub fn pair_local<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let Some(Look {
        cli: Some(cli),
        t3_home: Some(t3_home),
        found: Some(found),
        ..
    }) = this.local().look.clone()
    else {
        return;
    };
    this.local_mut().phase = Phase::Pairing;
    cx.notify();
    let paired = cx
        .background_executor()
        .spawn(async move { local::pair(&cli, &t3_home, &found) });
    this.local_mut()._task = Some(cx.spawn_in(window, async move |this, cx| {
        let result = paired.await;
        let _ = this.update_in(cx, |this, window, cx| {
            match result {
                Ok(endpoint) => {
                    this.local_mut().phase = Phase::Idle;
                    // Paired from the dialog that adds a server, which it ends.
                    if std::mem::take(&mut this.connect_form_mut().adding_server)
                        && window.has_active_dialog(cx)
                    {
                        window.close_dialog(cx);
                    }
                    paired_local(this, endpoint, cx);
                }
                Err(error) => {
                    let reason = match &error {
                        PairError::Cli(reason) => reason.clone(),
                        PairError::Pairing(error) => (t(cx).pairing_error)(error),
                    };
                    this.local_mut().phase =
                        Phase::Failed((t(cx).local_pair_failed)(&reason).into());
                }
            }
            cx.notify();
        });
    }));
}

fn paired_local<H: Host>(this: &mut H, endpoint: Endpoint, cx: &mut Context<H>) {
    let beside = this.following_any();
    let saved = if beside {
        saved::add_beside(&endpoint)
    } else {
        saved::add(&endpoint)
    };
    if let Err(error) = saved {
        this.show_notice((t(cx).connected_but_unsaved)(&error.to_string()).into());
    }
    prefs::set_local_dismissed(&endpoint.origin, false, cx);
    if beside {
        this.follow(endpoint, cx);
    } else {
        this.connect(endpoint, cx);
    }
}

/// Starts a server on this Mac that tern supervises, and pairs with it
/// once it answers.
pub fn start_local<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let Some(Look {
        cli: Some(cli),
        t3_home: Some(t3_home),
        ..
    }) = this.local().look.clone()
    else {
        return;
    };
    let Some(log) = local::log_path() else {
        return;
    };
    this.local_mut().phase = Phase::Starting;
    cx.notify();
    if cx
        .try_global::<LocalSupervisor>()
        .is_none_or(|supervisor| supervisor.0.is_none())
    {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let port = decide::serve_port(prefs::get(cx).local_port, local::is_port_free);
        let supervisor = Supervisor::start(cli, t3_home.clone(), port, log, events);
        cx.set_global(LocalSupervisor(Some(supervisor)));
        this.local_mut()._events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = received.recv().await {
                let alive = this.update(cx, |this, cx| local_server_event(this, event, cx));
                if alive.is_err() {
                    break;
                }
            }
        }));
    }
    this.local_mut()._task = Some(cx.spawn_in(window, async move |this, cx| {
        let found = wait_for_server(t3_home, cx).await;
        let _ = this.update_in(cx, |this, window, cx| {
            if this.local().phase != Phase::Starting {
                // It failed meanwhile, and said so.
                return;
            }
            match found {
                Some(found) => {
                    // A restart, and the next launch, take the same port,
                    // so the saved server stays at its address.
                    if let Some(LocalSupervisor(Some(supervisor))) =
                        cx.try_global::<LocalSupervisor>()
                    {
                        supervisor.pin_port(found.port);
                    }
                    prefs::set_local_port(found.port, cx);
                    if let Some(look) = this.local_mut().look.as_mut() {
                        look.found = Some(found);
                    }
                    this.local_mut().phase = Phase::Idle;
                    if matches!(
                        local_server(this, cx),
                        Local::Running { followed: true, .. }
                    ) {
                        return;
                    }
                    pair_local(this, window, cx);
                }
                None => this.local_mut().phase = Phase::Failed(t(cx).local_start_timeout.into()),
            }
            cx.notify();
        });
    }));
}

fn local_server_event<H: Host>(this: &mut H, event: ServerEvent, cx: &mut Context<H>) {
    let ServerEvent::Failed(reason) = event else {
        return;
    };
    cx.update_global::<LocalSupervisor, _>(|supervisor, _| supervisor.0 = None);
    let message: SharedString = (t(cx).local_start_failed)(&reason).into();
    if this.local().phase == Phase::Starting || !this.following_any() {
        this.local_mut().phase = Phase::Failed(message);
    } else {
        this.show_notice(message);
    }
    cx.notify();
}

/// Asks whether to start a server on this Mac, and remembers the answer.
fn ask_to_start<H: Host>(window: &mut Window, cx: &mut Context<H>) {
    let workspace = cx.weak_entity();
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let (decline, accept) = (workspace.clone(), workspace.clone());
        tern_ui::surfaces::dialog(dialog, cx)
            .title(t.local_ask_title)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tern_ui::look::with_code(t.local_ask_body, cx)),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("local-not-now")
                            .outline()
                            .label(t.not_now)
                            .on_click(move |_, window, cx| {
                                prefs::set_local_auto_start(false, cx);
                                let _ = decline.update(cx, |_, cx| cx.notify());
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("local-start")
                            .primary()
                            .label(t.start_server)
                            .on_click(move |_, window, cx| {
                                prefs::set_local_auto_start(true, cx);
                                window.close_dialog(cx);
                                let _ = accept.update(cx, |this, cx| start_local(this, window, cx));
                            }),
                    ),
            )
    });
}

/// What the connect form says about this Mac's server, above the
/// fields to pair by hand.
pub fn render_local<H: Host>(this: &H, workspace: WeakEntity<H>, cx: &App) -> Option<AnyElement> {
    let (theme, t) = (cx.theme(), t(cx));
    let busy = |text: &'static str| {
        h_flex()
            .gap_2()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(Spinner::new().small())
            .child(text)
            .into_any_element()
    };
    // The icon carries the state's color; the text stays readable.
    let card = |icon: Lucide, tone: Hsla, text: SharedString, button: Option<Button>| {
        h_flex()
            .gap_2p5()
            .px_3()
            .py_2p5()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(Icon::new(icon).size_4().flex_none().text_color(tone))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(tern_ui::look::with_code(&text, cx)),
            )
            .children(button)
            .into_any_element()
    };
    let action = move |id: &'static str,
                       label: &'static str,
                       run: fn(&mut H, &mut Window, &mut Context<H>)| {
        let workspace = workspace.clone();
        Button::new(id)
            .outline()
            .small()
            .label(label)
            .on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| run(this, window, cx));
            })
    };
    match &this.local().phase {
        Phase::Looking => return Some(busy(t.local_looking)),
        Phase::Pairing => return Some(busy(t.local_pairing)),
        Phase::Starting => return Some(busy(t.local_starting)),
        Phase::Failed(error) => {
            let retry = action("local-retry", t.retry, |this, window, cx| {
                look_for_local(this, false, window, cx)
            });
            return Some(card(
                Lucide::CircleAlert,
                theme.danger,
                error.clone(),
                Some(retry),
            ));
        }
        Phase::Idle => {}
    }
    let look = this.local().look.as_ref()?;
    match decide::offer(look.cli.is_some(), local_server(this, cx)) {
        Offer::Nothing => None,
        Offer::ChooseCli => {
            let choose = Button::new("local-choose-cli")
                .outline()
                .small()
                .label(t.choose_path_ellipsis)
                .on_click(|_, _, cx| choose_cli(cx));
            Some(card(
                Lucide::TriangleAlert,
                theme.warning,
                t.local_no_cli.into(),
                Some(choose),
            ))
        }
        Offer::Pair => {
            let connect = action("local-pair", t.connect, pair_local::<H>);
            Some(card(
                Lucide::Laptop,
                theme.success,
                t.local_running.into(),
                Some(connect),
            ))
        }
        Offer::Start => {
            let start = action("local-start", t.local_start, start_local::<H>);
            let text: SharedString = match &look.default_address {
                Some(address) => (t.local_elsewhere)(address).into(),
                None => t.local_stopped.into(),
            };
            Some(card(
                Lucide::Laptop,
                theme.muted_foreground,
                text,
                Some(start),
            ))
        }
    }
}

/// Waits for the server tern started on `t3_home` to answer, for at most
/// [`START_TIMEOUT`].
async fn wait_for_server(t3_home: PathBuf, cx: &mut AsyncWindowContext) -> Option<Found> {
    let deadline = std::time::Instant::now() + START_TIMEOUT;
    while std::time::Instant::now() < deadline {
        let home = t3_home.clone();
        let found = cx
            .background_executor()
            .spawn(async move { decide::find(&home) })
            .await;
        if found.is_some() {
            return found;
        }
        cx.background_executor().timer(START_POLL).await;
    }
    None
}
