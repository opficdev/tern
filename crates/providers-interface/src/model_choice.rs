//! A model a user can pick, under its provider.

use serde_json::json;
use tern_protocol::server::OptionDescriptor;
use tern_protocol::shell::ModelSelection;

/// One model to offer, under its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub instance_id: String,
    pub provider: String,
    /// The kind of its provider, such as `claudeAgent`.
    pub driver: Option<String>,
    pub slug: String,
    pub name: String,
    /// The name for tight places, such as the composer's model control.
    pub short_name: String,
    /// An older model, listed under Show More.
    pub is_legacy: bool,
    /// The runtime modes its provider supports. `None` means all.
    pub runtime_modes: Option<Vec<String>>,
    /// Whether its provider has a plan mode.
    pub plan_mode: bool,
    /// The options a selection of this model may set.
    pub options: Vec<OptionDescriptor>,
}

impl ModelChoice {
    /// The selection to send for this model. The provider applies its own
    /// defaults for the options left out.
    pub fn selection(&self) -> ModelSelection {
        ModelSelection(json!({ "instanceId": self.instance_id, "model": self.slug }))
    }

    /// Whether `selection` names this model.
    pub fn is(&self, selection: &ModelSelection) -> bool {
        selection.0.get("instanceId").and_then(|id| id.as_str()) == Some(&self.instance_id)
            && selection.0.get("model").and_then(|model| model.as_str()) == Some(&self.slug)
    }
}
