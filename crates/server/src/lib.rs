//! tern's server.
//!
//! It starts as a front proxy: it forwards every HTTP request and WebSocket
//! message to an upstream Node server, and features move from upstream to
//! Rust one at a time without breaking the client. `docs/server.md` has the
//! plan.

pub mod auth;
pub mod bridge;
pub mod envelope;
pub mod local;
pub mod own;
mod pending;
pub mod proxy;
pub mod reads;
pub mod routes;
mod rpc;
pub mod scopes;
pub mod shadow;
pub mod store;

/// Time since `started` in milliseconds, to a tenth, for logs.
fn millis(started: tokio::time::Instant) -> String {
    format!("{:.1}", started.elapsed().as_secs_f64() * 1000.0)
}
