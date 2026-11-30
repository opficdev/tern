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
    #[serde(default)]
    pub capabilities: Option<ModelCapabilities>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    /// The options a model selection may set for this model, such as the
    /// reasoning effort.
    #[serde(default)]
    pub option_descriptors: Vec<OptionDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OptionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: OptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OptionKind {
    /// One of several choices.
    Select { options: Vec<OptionChoice> },
    /// On or off.
    Boolean,
    /// A kind a newer server added. tern does not offer it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionChoice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub is_default: Option<bool>,
}
