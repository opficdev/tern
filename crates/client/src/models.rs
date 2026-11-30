//! The models a user can start a thread with.

use serde_json::json;
use tern_protocol::server::{ProviderStatus, ServerConfig};
use tern_protocol::shell::ModelSelection;

/// One model to offer, under its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub instance_id: String,
    pub provider: String,
    pub slug: String,
    pub name: String,
    /// The runtime modes its provider supports. `None` means all.
    pub runtime_modes: Option<Vec<String>>,
    /// Whether its provider has a plan mode.
    pub plan_mode: bool,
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

/// The models of every provider that can run now, in the server's order, each
/// provider's default first.
pub fn choices(config: &ServerConfig) -> Vec<ModelChoice> {
    config
        .providers
        .iter()
        .filter(|provider| {
            provider.enabled
                && provider.installed
                && matches!(
                    provider.status,
                    ProviderStatus::Ready | ProviderStatus::Warning
                )
        })
        .flat_map(|provider| {
            let name = provider
                .display_name
                .clone()
                .unwrap_or_else(|| provider.instance_id.clone());
            let mut models: Vec<_> = provider.models.iter().collect();
            // A stable sort keeps the server's order among the rest.
            models.sort_by_key(|model| model.is_default != Some(true));
            let runtime_modes = provider
                .supported_runtime_modes
                .clone()
                .filter(|modes| !modes.is_empty());
            let plan_mode = provider.show_interaction_mode_toggle == Some(true);
            models.into_iter().map(move |model| ModelChoice {
                instance_id: provider.instance_id.clone(),
                provider: name.clone(),
                slug: model.slug.clone(),
                name: model.name.clone(),
                runtime_modes: runtime_modes.clone(),
                plan_mode,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        serde_json::from_value(json!({
            "providers": [
                {
                    "instanceId": "codex", "displayName": "Codex", "enabled": true,
                    "installed": true, "status": "ready",
                    "models": [
                        { "slug": "mini", "name": "Mini" },
                        { "slug": "big", "name": "Big", "isDefault": true },
                        { "slug": "old", "name": "Old" },
                    ],
                },
                {
                    "instanceId": "cursor", "enabled": false, "installed": false,
                    "status": "disabled", "models": [{ "slug": "x", "name": "X" }],
                },
                {
                    "instanceId": "broken", "enabled": true, "installed": true,
                    "status": "error", "models": [{ "slug": "y", "name": "Y" }],
                },
                {
                    "instanceId": "devReplay", "enabled": true, "installed": true,
                    "status": "warning", "models": [{ "slug": "showcase", "name": "Showcase" }],
                },
            ],
        }))
        .unwrap()
    }

    #[test]
    fn offers_only_providers_that_can_run_with_their_default_first() {
        let offered: Vec<(String, String)> = choices(&config())
            .into_iter()
            .map(|choice| (choice.provider, choice.slug))
            .collect();
        assert_eq!(
            offered,
            [
                ("Codex".into(), "big".into()),
                ("Codex".into(), "mini".into()),
                ("Codex".into(), "old".into()),
                // Without a display name, a provider goes by its instance id.
                ("devReplay".into(), "showcase".into()),
            ],
        );
    }

    #[test]
    fn a_choice_knows_its_selection() {
        let choice = &choices(&config())[0];
        assert!(choice.is(&choice.selection()));
        assert!(!choice.is(&ModelSelection(
            json!({ "instanceId": "codex", "model": "mini" })
        )));
    }
}
