//! Which RPC methods Rust answers. A method not in [`METHODS`] goes upstream.
//!
//! To move a method to Rust, add a row with its handler and the scope upstream
//! requires for it (`RPC_REQUIRED_SCOPES` in
//! `upstream/apps/server/src/auth/RpcAuthorization.ts`). To send it back
//! upstream, set its route to [`Route::Forward`].

use crate::local::Handler;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Forward,
    Rust(Handler),
}

#[derive(Debug)]
pub struct Method {
    /// The RPC tag, such as `server.probe`.
    pub tag: &'static str,
    pub route: Route,
    /// The scope a session needs to call it. Without it, or when the proxy
    /// cannot tell, the request goes upstream, which answers or refuses it.
    pub scope: &'static str,
}

pub const METHODS: &[Method] = &[Method {
    tag: "server.probe",
    route: Route::Rust(Handler::ServerProbe),
    scope: "orchestration:read",
}];

/// The method and its handler when Rust answers `tag`.
pub fn rust_method(tag: &str) -> Option<(&'static Method, Handler)> {
    find(METHODS, tag)
}

fn find(table: &'static [Method], tag: &str) -> Option<(&'static Method, Handler)> {
    table
        .iter()
        .find(|method| method.tag == tag)
        .and_then(|method| match method.route {
            Route::Rust(handler) => Some((method, handler)),
            Route::Forward => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_server_probe_is_answered_in_rust() {
        let (method, handler) = rust_method("server.probe").unwrap();
        assert_eq!(handler, Handler::ServerProbe);
        assert_eq!(method.scope, "orchestration:read");
        for forwarded in [
            "server.getConfig",
            "orchestration.subscribeShell",
            "orchestration.dispatchCommand",
            "terminal.attach",
            "projects.searchEntries",
            "no.such.method",
            "",
        ] {
            assert!(rust_method(forwarded).is_none(), "{forwarded} is forwarded");
        }
    }

    #[test]
    fn a_forward_row_sends_its_method_upstream() {
        const FLIPPED: &[Method] = &[Method {
            tag: "server.probe",
            route: Route::Forward,
            scope: "orchestration:read",
        }];
        assert!(find(FLIPPED, "server.probe").is_none());
    }

    #[test]
    fn each_method_has_one_row() {
        for (index, method) in METHODS.iter().enumerate() {
            assert!(
                METHODS[index + 1..]
                    .iter()
                    .all(|other| other.tag != method.tag),
                "{} has more than one row",
                method.tag,
            );
        }
    }
}
