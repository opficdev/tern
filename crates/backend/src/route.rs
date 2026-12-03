//! Where the backend dials a server: at its own address, or through a proxy
//! in front of it, such as `tern-server` in front of this Mac's server.
//!
//! The route can change while the backend runs. The backend reads it before
//! each connection and moves the connection when it changes, so a proxy that
//! stops leaves the server reachable at its own address.

use std::time::Duration;

use tern_core::Endpoint;
use tokio::sync::watch;

/// How long the backend waits for a route that is still being decided
/// before it dials the server directly.
pub const DECIDE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Not known yet, such as while the proxy starts.
    Deciding,
    /// At the server's own address.
    Direct,
    /// Through the proxy at this WebSocket origin, such as
    /// `ws://127.0.0.1:54321`.
    Via(String),
    /// To tern's own server at this WebSocket origin, which serves a copy of
    /// the server's data and gave tern a session of its own.
    Own { origin: String, token: String },
}

impl Route {
    /// A route that never changes from [`Route::Direct`].
    pub fn direct() -> watch::Receiver<Self> {
        watch::channel(Self::Direct).1
    }

    /// The endpoint to dial for `endpoint`'s server, or `None` while the
    /// route is being decided. The token is the server's, which a proxy
    /// passes through, but for tern's own server, which issued its own.
    pub fn dial(&self, endpoint: &Endpoint) -> Option<Endpoint> {
        match self {
            Self::Deciding => None,
            Self::Direct => Some(endpoint.clone()),
            Self::Own { origin, token } => Some(Endpoint {
                origin: origin.clone(),
                bearer_token: token.clone(),
            }),
            Self::Via(origin) => Some(Endpoint {
                origin: origin.clone(),
                bearer_token: endpoint.bearer_token.clone(),
            }),
        }
    }
}

/// The endpoint to dial now: once the route is decided, or directly after
/// [`DECIDE_TIMEOUT`] or when nothing will decide it.
pub async fn dial(route: &mut watch::Receiver<Route>, endpoint: &Endpoint) -> Endpoint {
    let decided = tokio::time::timeout(DECIDE_TIMEOUT, async {
        loop {
            if let Some(dial) = route.borrow_and_update().dial(endpoint) {
                return dial;
            }
            if route.changed().await.is_err() {
                return endpoint.clone();
            }
        }
    });
    decided.await.unwrap_or_else(|_| endpoint.clone())
}

/// Resolves once the route leads somewhere other than `dialed`. A route
/// being decided again, or one nothing changes any more, never resolves.
pub async fn moved(route: &mut watch::Receiver<Route>, endpoint: &Endpoint, dialed: &Endpoint) {
    loop {
        if route.changed().await.is_err() {
            return std::future::pending().await;
        }
        let dial = route.borrow_and_update().dial(endpoint);
        if dial.is_some_and(|dial| dial.origin != dialed.origin) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint() -> Endpoint {
        Endpoint {
            origin: "ws://127.0.0.1:3773".into(),
            bearer_token: "secret".into(),
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn tern_s_own_server_gets_its_own_session() {
        let own = Route::Own {
            origin: "ws://127.0.0.1:54321".into(),
            token: "own".into(),
        }
        .dial(&endpoint());
        assert_eq!(
            own,
            Some(Endpoint {
                origin: "ws://127.0.0.1:54321".into(),
                bearer_token: "own".into(),
            })
        );
    }

    #[test]
    fn a_proxy_gets_the_servers_token() {
        let via = Route::Via("ws://127.0.0.1:54321".into()).dial(&endpoint());
        assert_eq!(
            via,
            Some(Endpoint {
                origin: "ws://127.0.0.1:54321".into(),
                bearer_token: "secret".into(),
            })
        );
        assert_eq!(Route::Direct.dial(&endpoint()), Some(endpoint()));
        assert_eq!(Route::Deciding.dial(&endpoint()), None);
    }

    #[test]
    fn dialing_waits_for_the_route_to_be_decided() {
        block_on(async {
            let (decide, mut route) = watch::channel(Route::Deciding);
            let waiting = tokio::spawn(async move { dial(&mut route, &endpoint()).await });
            tokio::time::sleep(Duration::from_millis(100)).await;
            decide
                .send(Route::Via("ws://127.0.0.1:54321".into()))
                .unwrap();
            assert_eq!(waiting.await.unwrap().origin, "ws://127.0.0.1:54321");
        });
    }

    #[test]
    fn dialing_goes_direct_when_nothing_decides() {
        block_on(async {
            let (decide, mut route) = watch::channel(Route::Deciding);
            // It takes too long.
            assert_eq!(dial(&mut route, &endpoint()).await, endpoint());
            // Nothing is left to decide it.
            drop(decide);
            assert_eq!(dial(&mut route, &endpoint()).await, endpoint());
        });
    }

    #[test]
    fn a_connection_moves_only_when_the_route_leads_elsewhere() {
        block_on(async {
            let via = Route::Via("ws://127.0.0.1:54321".into());
            let (decide, mut route) = watch::channel(via.clone());
            let dialed = route.borrow().dial(&endpoint()).unwrap();
            let moving = tokio::spawn(async move { moved(&mut route, &endpoint(), &dialed).await });
            // The same proxy again, then deciding again, keep it where it is.
            decide.send(via).unwrap();
            decide.send(Route::Deciding).unwrap();
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert!(!moving.is_finished());
            // The proxy stopped.
            decide.send(Route::Direct).unwrap();
            moving.await.unwrap();
        });
    }
}
