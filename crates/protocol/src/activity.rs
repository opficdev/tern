//! What a client tells the server about itself so the server knows which
//! background work someone is waiting for, such as checking the providers and
//! their usage limits again.
//!
//! Ported from `upstream/packages/contracts/src/background.ts`. Only the
//! fields tern sends are here.

use serde::Serialize;

/// Takes a [`ClientActivityReport`] and returns nothing.
pub const REPORT_CLIENT_ACTIVITY: &str = "server.reportClientActivity";

/// How a client is seen as of `observed_at`. The server keeps it as a lease
/// until `ttl_ms` runs out, and runs the work its scopes name while a lease
/// of a visible client that is focused or was recently used is held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientActivityReport {
    /// Stays the same for as long as the client runs.
    pub client_id: String,
    pub client_kind: ClientKind,
    pub visible: bool,
    pub focused: bool,
    pub recently_interacted: bool,
    pub app_state: AppState,
    pub scopes: Vec<BackgroundScope>,
    pub ttl_ms: u64,
    /// An ISO 8601 time.
    pub observed_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind {
    /// A desktop app, as T3 Code's own is.
    DesktopRenderer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AppState {
    Active,
    Background,
}

/// Background work a client waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BackgroundScope {
    /// The periodic check of every provider, which reads their usage limits
    /// again.
    ProviderStatus,
}
