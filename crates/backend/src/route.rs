//! Where the backend dials a server: at its own address, or, for the server
//! on this Mac, at the `tern-server` tern started for it, with the session
//! that server gave tern.
//!
//! The route can change while the backend runs. The backend reads it before
//! each connection and moves the connection when it changes, so a server
//! tern starts again is dialed where it listens now.

use tern_core::Endpoint;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Not known yet, such as while tern's server starts.
    Deciding,
    /// At the server's own address.
    Direct,
    /// To tern's server at this WebSocket origin, which gave tern a session
    /// of its own.
    Own { origin: String, token: String },
    /// Nowhere for now: tern's server could not start or stopped. The
    /// backend waits until it runs again.
    Down,
}

impl Route {
    /// A route that never changes from [`Route::Direct`].
    pub fn direct() -> watch::Receiver<Self> {
        watch::channel(Self::Direct).1
    }

    /// The endpoint to dial for `endpoint`'s server, or `None` while there
    /// is nowhere to dial.
    pub fn dial(&self, endpoint: &Endpoint) -> Option<Endpoint> {
        match self {
            Self::Deciding | Self::Down => None,
            Self::Direct => Some(endpoint.clone()),
            Self::Own { origin, token } => Some(Endpoint {
                origin: origin.clone(),
                bearer_token: token.clone(),
            }),
        }
    }
}

/// The endpoint to dial, once the route leads somewhere. A route nothing
/// changes any more that leads nowhere never resolves.
pub async fn dial(route: &mut watch::Receiver<Route>, endpoint: &Endpoint) -> Endpoint {
    loop {
        if let Some(dial) = route.borrow_and_update().dial(endpoint) {
            return dial;
        }
        if route.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

/// Resolves once the route leads somewhere other than `dialed`. A route
/// that leads nowhere for now, or one nothing changes any more, never
/// resolves.
pub async fn moved(route: &mut watch::Receiver<Route>, endpoint: &Endpoint, dialed: &Endpoint) {
    loop {
        if route.changed().await.is_err() {
            return std::future::pending().await;
        }
        let dial = route.borrow_and_update().dial(endpoint);
        if dial.is_some_and(|dial| dial != *dialed) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn endpoint() -> Endpoint {
        Endpoint {
            origin: "ws://127.0.0.1:3773".into(),
            bearer_token: "saved".into(),
        }
    }

    fn own(port: u16, token: &str) -> Route {
        Route::Own {
            origin: format!("ws://127.0.0.1:{port}"),
            token: token.into(),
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
    fn tern_s_server_gets_its_own_session() {
        assert_eq!(
            own(54321, "own").dial(&endpoint()),
            Some(Endpoint {
                origin: "ws://127.0.0.1:54321".into(),
                bearer_token: "own".into(),
            })
        );
        assert_eq!(Route::Direct.dial(&endpoint()), Some(endpoint()));
        assert_eq!(Route::Deciding.dial(&endpoint()), None);
        assert_eq!(Route::Down.dial(&endpoint()), None);
    }

    #[test]
    fn dialing_waits_until_tern_s_server_runs() {
        block_on(async {
            let (decide, mut route) = watch::channel(Route::Deciding);
            let waiting = tokio::spawn(async move { dial(&mut route, &endpoint()).await });
            // tern's server may take a while to start, or fail to.
            tokio::time::sleep(Duration::from_secs(600)).await;
            decide.send(Route::Down).unwrap();
            tokio::time::sleep(Duration::from_secs(600)).await;
            assert!(!waiting.is_finished());
            decide.send(own(54321, "own")).unwrap();
            assert_eq!(waiting.await.unwrap().origin, "ws://127.0.0.1:54321");
        });
    }

    #[test]
    fn a_connection_moves_only_when_the_route_leads_elsewhere() {
        block_on(async {
            let (decide, mut route) = watch::channel(own(54321, "own"));
            let dialed = route.borrow().dial(&endpoint()).unwrap();
            let moving = tokio::spawn(async move { moved(&mut route, &endpoint(), &dialed).await });
            // The same server again, then down for now, keep it where it is.
            decide.send(own(54321, "own")).unwrap();
            decide.send(Route::Down).unwrap();
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert!(!moving.is_finished());
            // Started again, with a new session.
            decide.send(own(54321, "again")).unwrap();
            moving.await.unwrap();
        });
    }
}
