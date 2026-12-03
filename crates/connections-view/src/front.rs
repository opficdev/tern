//! `tern-server` in front of the server on this Mac, or in its place: the
//! route each followed server's backend dials, the proxies and the own server
//! tern runs, the settings that choose them, and saying once that tern fell
//! back. What to do is decided in `tern_connections::front`.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::*;
use tern_backend::Route;
use tern_connections::cli as local;
use tern_connections::front::{
    self as decide, Fallback, Front, Fronts, Happened, Own, Plan, Situation, Via,
};
use tokio::sync::{oneshot, watch};

use crate::host::Host;
use crate::prefs;
use crate::text::t;

/// The proxies tern runs, one per server origin it follows through one.
#[derive(Default)]
pub struct FrontState {
    fronts: Fronts,
    /// The settings as tern last acted on them.
    enabled: Option<Choice>,
    entries: HashMap<String, Entry>,
}

impl Global for FrontState {}

/// The settings that choose how tern reaches this Mac's server.
#[derive(Clone, PartialEq, Eq)]
struct Choice {
    via_tern_server: bool,
    own_server: bool,
    node_path: Option<String>,
}

fn choice(cx: &App) -> Choice {
    let prefs = prefs::get(cx);
    Choice {
        via_tern_server: prefs.via_tern_server,
        own_server: prefs.own_server,
        node_path: prefs.node_path,
    }
}

struct Entry {
    route: watch::Sender<Route>,
    front: Option<Front>,
    /// Starts the proxy, then waits for it to exit. Dropped, it stops
    /// waiting.
    _task: Option<Task<()>>,
}

/// The route the backend of the server at `origin` dials: through
/// `tern-server` for the server on this Mac's T3 home while the setting is
/// on, otherwise directly. It is decided off the UI thread, and changes when
/// the proxy stops or the setting changes.
pub fn route<H: Host>(origin: &str, cx: &mut Context<H>) -> watch::Receiver<Route> {
    if !cx.has_global::<FrontState>() {
        cx.set_global(FrontState::default());
    }
    let enabled = choice(cx);
    let state = cx.global_mut::<FrontState>();
    state.enabled.get_or_insert(enabled);
    if let Some(entry) = state.entries.get(origin) {
        return entry.route.subscribe();
    }
    let (route, receiver) = watch::channel(Route::Deciding);
    state.entries.insert(
        origin.to_owned(),
        Entry {
            route,
            front: None,
            _task: None,
        },
    );
    decide_route(origin.to_owned(), cx);
    receiver
}

/// Starts the proxy in front of the server at `origin` when the plan says
/// so, and routes its backend.
fn decide_route<H: Host>(origin: String, cx: &mut Context<H>) {
    let prefs = prefs::get(cx);
    let remembered = prefs.local_port;
    let enabled = prefs.via_tern_server;
    let own = prefs.own_server;
    let node_path = prefs.node_path;
    let key = origin.clone();
    let kept = origin.clone();
    let task = cx.spawn(async move |this, cx| {
        let looked = cx.background_executor().spawn(async move {
            let t3_home = local::t3_home();
            let running = t3_home.as_deref().and_then(decide::running_port);
            let plan = decide::plan(&Situation {
                enabled,
                own,
                overridden: std::env::var_os("TERN_SERVER").is_some(),
                origin: &origin,
                home_port: decide::home_port(running, remembered),
            });
            (plan, t3_home)
        });
        let (plan, t3_home) = looked.await;
        let upstream = match plan {
            Plan::Front { upstream } => upstream,
            Plan::Own { upstream } => {
                let (exits, exited) = oneshot::channel();
                let home = t3_home.clone();
                let no_node = this
                    .update(cx, |_, cx| t(cx).own_no_node)
                    .unwrap_or_default();
                let started = cx
                    .background_executor()
                    .spawn(async move { start_own(home, node_path, no_node, exits) });
                let result = started.await;
                let ready = this.update(cx, |this, cx| match result {
                    Ok((front, via, token)) => {
                        let state = cx.global_mut::<FrontState>();
                        if let Some(entry) = state.entries.get_mut(&key) {
                            entry.front = Some(front);
                        }
                        happened(this, &key, Happened::Owned(via, token), cx);
                        true
                    }
                    Err(reason) => {
                        let notice = (t(cx).own_not_started)(&reason);
                        this.show_notice(notice.into());
                        false
                    }
                });
                match ready {
                    Ok(true) => {
                        if let Ok(status) = exited.await {
                            let _ = this.update(cx, |this, cx| {
                                if let Some(entry) =
                                    cx.global_mut::<FrontState>().entries.get_mut(&key)
                                {
                                    entry.front = None;
                                }
                                happened(this, &key, Happened::Exited(status), cx);
                            });
                        }
                        return;
                    }
                    // Own mode would not start: T3 Code's server, through the
                    // proxy when that is on.
                    Ok(false) if enabled => upstream,
                    _ => {
                        let _ =
                            this.update(cx, |this, cx| happened(this, &key, Happened::Stopped, cx));
                        return;
                    }
                }
            }
            Plan::Direct => {
                let _ = this.update(cx, |this, cx| happened(this, &key, Happened::Stopped, cx));
                return;
            }
        };
        let (exits, exited) = oneshot::channel();
        let started = cx.background_executor().spawn(async move {
            let binary = std::env::current_exe()
                .ok()
                .and_then(|exe| decide::binary_beside(&exe))
                .ok_or_else(|| "tern's own path is unknown".to_owned())?;
            let log = decide::log_path().unwrap_or_else(|| PathBuf::from("/dev/null"));
            let t3_home = t3_home.ok_or_else(|| "the T3 home is unknown".to_owned())?;
            Front::start(&binary, &upstream, &t3_home, &log, move |status| {
                let _ = exits.send(status);
            })
        });
        let result = started.await;
        let ready = this.update(cx, |this, cx| match result {
            Ok((front, via)) => {
                let state = cx.global_mut::<FrontState>();
                if let Some(entry) = state.entries.get_mut(&key) {
                    entry.front = Some(front);
                }
                happened(this, &key, Happened::Ready(via), cx);
                true
            }
            Err(reason) => {
                happened(this, &key, Happened::Failed(reason), cx);
                false
            }
        });
        if !matches!(ready, Ok(true)) {
            return;
        }
        // Dropped with the task when tern stops the proxy itself.
        if let Ok(status) = exited.await {
            let _ = this.update(cx, |this, cx| {
                if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&key) {
                    entry.front = None;
                }
                happened(this, &key, Happened::Exited(status), cx);
            });
        }
    });
    if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&kept) {
        entry._task = Some(task);
    }
}

/// Routes the backend after `what` happened to the proxy in front of
/// `origin`, and tells the user once when tern falls back.
fn happened<H: Host>(this: &mut H, origin: &str, what: Happened, cx: &mut Context<H>) {
    let state = cx.global_mut::<FrontState>();
    let (via, fallback) = state.fronts.after(what);
    if let Some(entry) = state.entries.get(origin) {
        entry.route.send_replace(match via {
            None => Route::Direct,
            Some(Via::Proxy(origin)) => Route::Via(origin),
            Some(Via::Own { origin, token }) => Route::Own { origin, token },
        });
    }
    let Some(fallback) = fallback else {
        return;
    };
    let notice = match fallback {
        Fallback::NotStarted(reason) => (t(cx).front_not_started)(&reason),
        Fallback::Stopped => t(cx).front_stopped.to_owned(),
    };
    this.show_notice(notice.into());
    cx.notify();
}

/// Starts own mode in tern's folder, taking a copy of the T3 home the first
/// time, with the Node the user chose or the one found. Blocks.
fn start_own(
    t3_home: Option<PathBuf>,
    node_path: Option<String>,
    no_node: &str,
    exits: oneshot::Sender<String>,
) -> Result<(Front, String, String), String> {
    let exe = std::env::current_exe().map_err(|_| "tern's own path is unknown".to_owned())?;
    let binary =
        decide::binary_beside(&exe).ok_or_else(|| "tern's own path is unknown".to_owned())?;
    let node = match node_path.as_deref() {
        Some(chosen) => tern_connections::node::chosen_path(chosen),
        None => tern_connections::node::locate(None),
    }
    .filter(|node| tern_connections::node::check(node).is_ok())
    .ok_or_else(|| no_node.to_owned())?;
    let own = Own {
        base_dir: decide::own_dir().ok_or_else(|| "the home folder is unknown".to_owned())?,
        t3_home: t3_home.ok_or_else(|| "the T3 home is unknown".to_owned())?,
        node,
        bridge: decide::bridge_beside(&exe),
    };
    let log = decide::log_path().unwrap_or_else(|| PathBuf::from("/dev/null"));
    Front::start_own(&binary, &own, &log, move |status| {
        let _ = exits.send(status);
    })
}

/// Starts or stops the proxies and the own server when the settings changed.
pub fn front_settings_changed<H: Host>(this: &mut H, cx: &mut Context<H>) {
    let enabled = choice(cx);
    let Some(state) = cx.try_global::<FrontState>() else {
        return;
    };
    if state.enabled.as_ref() == Some(&enabled) {
        return;
    }
    let origins: Vec<String> = state.entries.keys().cloned().collect();
    cx.global_mut::<FrontState>().enabled = Some(enabled);
    let mut fronts = Vec::new();
    for origin in &origins {
        fronts.extend(stop(origin, cx));
        happened(this, origin, Happened::Stopped, cx);
    }
    // Own mode holds its folder's owner lock until it has stopped, so the
    // next one starts after.
    let stopped = cx
        .background_executor()
        .spawn(async move { fronts.into_iter().for_each(Front::stop) });
    cx.spawn(async move |this, cx| {
        stopped.await;
        let _ = this.update(cx, |_, cx| {
            for origin in origins {
                decide_route(origin, cx);
            }
        });
    })
    .detach();
}

/// Takes the proxy in front of `origin` out of its entry, to stop.
fn stop(origin: &str, cx: &mut App) -> Option<Front> {
    let entry = cx.global_mut::<FrontState>().entries.get_mut(origin)?;
    entry._task = None;
    entry.front.take()
}

/// Stops every proxy as tern quits.
pub fn finish_fronts(cx: &mut App) {
    let Some(state) = cx.try_global::<FrontState>() else {
        return;
    };
    let origins: Vec<String> = state.entries.keys().cloned().collect();
    for origin in origins {
        if let Some(front) = stop(&origin, cx) {
            front.stop();
        }
    }
}
