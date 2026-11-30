//! Connection to a tern or upstream server.
//!
//! Ported from the parts of `upstream/packages/client-runtime` tern needs. The
//! crate knows nothing about the UI, so it runs in tests without GPUI.

mod connection;
mod shell;

pub use connection::{ConnectError, Connection, Endpoint, RpcError, Subscription};
pub use shell::{Shell, ThreadActivity};
