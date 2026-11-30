//! What a server says about itself, such as the providers it can run.
//!
//! Ported from `ServerConfig` in `upstream/packages/contracts/src/server.ts`.
//! Only the fields tern reads are here.

use serde::Deserialize;

/// Returns a [`ServerConfig`].
pub const GET_CONFIG: &str = "server.getConfig";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ServerConfig {
    pub providers: Vec<ServerProvider>,
}

/// One provider instance, such as Codex or Claude.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProvider {
    pub instance_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub enabled: bool,
    pub installed: bool,
    pub status: ProviderStatus,
    pub models: Vec<ProviderModel>,
    /// The runtime modes the provider can run in. `None` or empty means all.
    #[serde(default)]
    pub supported_runtime_modes: Option<Vec<String>>,
    /// Whether the provider has a plan mode to switch to.
    #[serde(default)]
    pub show_interaction_mode_toggle: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Ready,
    Warning,
    Error,
    Disabled,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModel {
    /// What a model selection names it by.
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub is_default: Option<bool>,
}
