//! The models a user can start a thread with.

use serde_json::Value;
use serde_json::json;
use tern_protocol::server::{OptionDescriptor, OptionKind, ServerConfig};
use tern_protocol::shell::ModelSelection;

use crate::provider_status;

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

/// The models of every provider that can run now, in the server's order, each
/// provider's default first.
pub fn choices(config: &ServerConfig) -> Vec<ModelChoice> {
    config
        .providers
        .iter()
        .filter(|provider| provider_status::is_usable(provider))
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
                options: model
                    .capabilities
                    .as_ref()
                    .map(|capabilities| {
                        capabilities
                            .option_descriptors
                            .iter()
                            .filter(|option| option.kind != OptionKind::Unknown)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The value of one option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionValue {
    Choice(String),
    Flag(bool),
}

impl OptionValue {
    fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::String(choice) => Some(Self::Choice(choice.clone())),
            Value::Bool(flag) => Some(Self::Flag(*flag)),
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Choice(choice) => Value::String(choice.clone()),
            Self::Flag(flag) => Value::Bool(*flag),
        }
    }
}

/// The options `selection` sets, by id. Servers send them as a list of
/// `{ id, value }`, and older ones as an object of id to value.
fn set_options(selection: &ModelSelection) -> Vec<(String, Value)> {
    match selection.0.get("options") {
        Some(Value::Array(options)) => options
            .iter()
            .filter_map(|option| {
                Some((
                    option.get("id")?.as_str()?.to_owned(),
                    option.get("value")?.clone(),
                ))
            })
            .collect(),
        Some(Value::Object(options)) => options
            .iter()
            .map(|(id, value)| (id.clone(), value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The value `option` has in `selection`: what the selection sets, else the
/// provider's default, which is the choice marked default, the first choice,
/// or off.
pub fn option_value(selection: &ModelSelection, option: &OptionDescriptor) -> OptionValue {
    let set = set_options(selection)
        .into_iter()
        .find(|(id, _)| id == &option.id)
        .and_then(|(_, value)| OptionValue::from_json(&value));
    match (&option.kind, set) {
        (OptionKind::Select { options, .. }, Some(OptionValue::Choice(choice)))
            if options.iter().any(|candidate| candidate.id == choice) =>
        {
            OptionValue::Choice(choice)
        }
        (OptionKind::Select { options, .. }, _) => OptionValue::Choice(
            options
                .iter()
                .find(|choice| choice.is_default == Some(true))
                .or(options.first())
                .map(|choice| choice.id.clone())
                .unwrap_or_default(),
        ),
        (_, Some(OptionValue::Flag(flag))) => OptionValue::Flag(flag),
        _ => OptionValue::Flag(false),
    }
}

/// `selection` with `id` set to `value`, and its other options kept. The
/// options go as a list, the form servers send now.
pub fn with_option(selection: &ModelSelection, id: &str, value: OptionValue) -> ModelSelection {
    let mut options: Vec<Value> = set_options(selection)
        .into_iter()
        .filter(|(existing, _)| existing != id)
        .map(|(id, value)| json!({ "id": id, "value": value }))
        .collect();
    options.push(json!({ "id": id, "value": value.to_json() }));
    let mut next = selection.0.clone();
    next["options"] = Value::Array(options);
    ModelSelection(next)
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
                {
                    "instanceId": "signedOut", "enabled": true, "installed": true,
                    "status": "ready", "auth": { "status": "unauthenticated" },
                    "models": [{ "slug": "z", "name": "Z" }],
                },
                {
                    "instanceId": "elsewhere", "enabled": true, "installed": true,
                    "status": "ready", "availability": "unavailable",
                    "models": [{ "slug": "w", "name": "W" }],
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
                // A signed-out provider, and one that cannot run here, offer
                // nothing.
            ],
        );
    }

    fn effort() -> OptionDescriptor {
        serde_json::from_value(json!({
            "id": "effort", "label": "Reasoning", "type": "select",
            "options": [
                { "id": "low", "label": "Low" },
                { "id": "medium", "label": "Medium", "isDefault": true },
            ],
        }))
        .unwrap()
    }

    fn fast() -> OptionDescriptor {
        serde_json::from_value(json!({ "id": "fastMode", "label": "Fast Mode", "type": "boolean" }))
            .unwrap()
    }

    fn selection(options: Value) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "claude", "model": "opus", "options": options }))
    }

    #[test]
    fn an_unset_option_takes_the_providers_default() {
        let bare = ModelSelection(json!({ "instanceId": "claude", "model": "opus" }));
        assert_eq!(
            option_value(&bare, &effort()),
            OptionValue::Choice("medium".into())
        );
        assert_eq!(option_value(&bare, &fast()), OptionValue::Flag(false));
        // A choice the model does not offer falls back too.
        let stale = selection(json!([{ "id": "effort", "value": "max" }]));
        assert_eq!(
            option_value(&stale, &effort()),
            OptionValue::Choice("medium".into())
        );
    }

    #[test]
    fn reads_options_in_either_form() {
        let list = selection(
            json!([{ "id": "effort", "value": "low" }, { "id": "fastMode", "value": true }]),
        );
        assert_eq!(
            option_value(&list, &effort()),
            OptionValue::Choice("low".into())
        );
        assert_eq!(option_value(&list, &fast()), OptionValue::Flag(true));
        let legacy = selection(json!({ "effort": "low" }));
        assert_eq!(
            option_value(&legacy, &effort()),
            OptionValue::Choice("low".into())
        );
    }

    #[test]
    fn setting_an_option_keeps_the_others() {
        let before = selection(json!({ "effort": "low", "fastMode": true }));
        let after = with_option(&before, "effort", OptionValue::Choice("medium".into()));
        assert_eq!(
            option_value(&after, &effort()),
            OptionValue::Choice("medium".into())
        );
        assert_eq!(option_value(&after, &fast()), OptionValue::Flag(true));
        assert_eq!(after.0["model"], "opus");
        assert!(after.0["options"].is_array());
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
