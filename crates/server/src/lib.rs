//! tern's server: the Rust port of upstream's server. It serves its own base
//! folder and database (`own`), with the provider bridge (`bridge`) hosting
//! upstream's provider adapters. `docs/server.md` has the plan.

pub mod auth;
pub mod bridge;
pub mod envelope;
pub mod orchestration;
pub mod own;
pub mod reads;
pub mod store;

/// Time since `started` in milliseconds, to a tenth, for logs.
fn millis(started: tokio::time::Instant) -> String {
    format!("{:.1}", started.elapsed().as_secs_f64() * 1000.0)
}
