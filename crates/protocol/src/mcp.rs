//! Signing an agent's MCP server in, from the notice that says it needs it.
//!
//! Ported from `ProviderMcpSignIn*` in
//! `upstream/packages/contracts/src/provider.ts`.

use serde::{Deserialize, Serialize};

use crate::ids::{ProviderThreadId, ThreadId};

/// Takes a [`McpSignInStartInput`] and returns a [`McpSignInStartResult`].
pub const MCP_SIGN_IN_START: &str = "provider.mcpSignIn.start";

/// Takes a [`McpSignInCompleteInput`] and returns a
/// [`McpSignInCompleteResult`].
pub const MCP_SIGN_IN_COMPLETE: &str = "provider.mcpSignIn.complete";

/// One of an agent's MCP servers, in the thread whose session asked for a
/// sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInStartInput {
    pub thread_id: ThreadId,
    pub provider_thread_id: ProviderThreadId,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInStartResult {
    /// The page to approve the sign-in on, or `None` when the server needs
    /// none any more.
    #[serde(default)]
    pub authorization_url: Option<String>,
    /// ISO 8601, the server's time: when it found the MCP server already
    /// signed in.
    #[serde(default)]
    pub signed_in_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInCompleteInput {
    #[serde(flatten)]
    pub target: McpSignInStartInput,
    /// The address the browser landed on after approving, often a
    /// localhost page that does not load.
    pub callback_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSignInCompleteResult {
    /// ISO 8601, the server's time, so a later notice that needs a sign-in
    /// again offers one.
    pub signed_in_at: String,
}
