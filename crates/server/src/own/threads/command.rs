//! The `orchestration.dispatchCommand` inputs own mode applies, decoded as upstream's
//! `OrchestrationV2Command` schema decodes them: ids and keys trimmed and not blank, literals
//! checked.

use serde_json::{Map, Value};

use crate::own::turns::intake::{self, Create, Message};
use crate::shadow::schema::js_trim;

/// A decoded command for one thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub command_id: String,
    pub thread_id: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// `thread.metadata.update` with a title, the only field own mode applies.
    Rename {
        title: String,
    },
    Archive,
    Unarchive,
    Pin {
        order_key: Option<String>,
    },
    Unpin,
    PinReorder {
        order_key: String,
    },
    ActiveReorder {
        order_key: String,
    },
    Visit {
        visited_at: String,
        opened: bool,
        search_query: Option<String>,
    },
    MarkUnread,
    Delete {
        only_if_unused: bool,
    },
    RuntimeModeSet {
        runtime_mode: String,
    },
    InteractionModeSet {
        interaction_mode: String,
    },
    Settle {
        expected_latest_run_id: Option<String>,
        settled_at: Option<String>,
    },
    Unsettle {
        /// `None` when absent, `Some(None)` for an explicit `null`.
        restore_unsettled_at: Option<Option<String>>,
    },
    Snooze {
        snoozed_until: String,
    },
    Unsnooze,
    /// `thread.create`.
    Create(Box<Create>),
    /// `message.dispatch` of a user's message with nothing attached.
    Message(Message),
    /// `thread.model-selection.set` on the thread's provider instance. The transition the
    /// provider plans is read before the command is decided (`turns::selection`).
    ModelSelectionSet {
        model_selection: Value,
        plan: Option<crate::own::turns::selection::Plan>,
    },
}

impl Command {
    /// The command's `type`.
    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            Kind::Rename { .. } => "thread.metadata.update",
            Kind::Archive => "thread.archive",
            Kind::Unarchive => "thread.unarchive",
            Kind::Pin { .. } => "thread.pin",
            Kind::Unpin => "thread.unpin",
            Kind::PinReorder { .. } => "thread.pin.reorder",
            Kind::ActiveReorder { .. } => "thread.active.reorder",
            Kind::Visit { .. } => "thread.visit",
            Kind::MarkUnread => "thread.mark-unread",
            Kind::Delete { .. } => "thread.delete",
            Kind::RuntimeModeSet { .. } => "thread.runtime-mode.set",
            Kind::InteractionModeSet { .. } => "thread.interaction-mode.set",
            Kind::Settle { .. } => "thread.settle",
            Kind::Unsettle { .. } => "thread.unsettle",
            Kind::Snooze { .. } => "thread.snooze",
            Kind::Unsnooze => "thread.unsnooze",
            Kind::Create(_) => "thread.create",
            Kind::Message(_) => "message.dispatch",
            Kind::ModelSelectionSet { .. } => "thread.model-selection.set",
        }
    }
}

/// Why an input is not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Not a command upstream's schema takes. tern never sends one.
    Invalid {
        command_id: String,
        command_type: String,
    },
    /// A command upstream takes that own mode does not apply yet, or a field of one.
    NotApplied {
        command_id: String,
        command_type: String,
        what: String,
    },
}

const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];

/// Fields of `thread.metadata.update` own mode does not apply, with the PR that brings them.
const METADATA_NOT_APPLIED: &[&str] = &[
    "regenerateTitle",
    "branch",
    "worktreePath",
    "expectedWorktreePath",
    "expectedBranch",
    "continuation",
    "expectedEmpty",
    "limitRecovery",
    "linkedPullRequest",
];

/// `TrimmedNonEmptyString` and the ids made from it.
fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

pub fn decode(input: &Value) -> Result<Command, Refused> {
    let object = input.as_object();
    let field = |key: &str| object.and_then(|object| object.get(key));
    let command_id = object
        .and_then(|object| trimmed(object, "commandId"))
        .unwrap_or_default();
    let command_type = field("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let invalid = || Refused::Invalid {
        command_id: command_id.clone(),
        command_type: command_type.clone(),
    };
    let not_applied = |what: String| Refused::NotApplied {
        command_id: command_id.clone(),
        command_type: command_type.clone(),
        what,
    };
    let Some(object) = object else {
        return Err(invalid());
    };
    let (Some(thread_id), false) = (trimmed(object, "threadId"), command_id.is_empty()) else {
        return Err(match command_type.as_str() {
            "thread.metadata.update"
            | "thread.archive"
            | "thread.unarchive"
            | "thread.pin"
            | "thread.unpin"
            | "thread.pin.reorder"
            | "thread.active.reorder"
            | "thread.visit"
            | "thread.mark-unread"
            | "thread.delete"
            | "thread.runtime-mode.set"
            | "thread.interaction-mode.set"
            | "thread.settle"
            | "thread.unsettle"
            | "thread.snooze"
            | "thread.unsnooze"
            | "thread.create"
            | "message.dispatch"
            | "thread.project.adopt-folder" => invalid(),
            _ => not_applied(format!("`{command_type}`")),
        });
    };
    let optional_trimmed = |key: &str| match object.get(key) {
        None => Ok(None),
        Some(_) => trimmed(object, key).map(Some).ok_or_else(invalid),
    };
    let literal = |key: &str, allowed: &[&str]| match object.get(key).and_then(Value::as_str) {
        Some(value) if allowed.contains(&value) => Ok(value.to_owned()),
        _ => Err(invalid()),
    };
    let string = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let boolean = |key: &str| match object.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid()),
    };
    let kind = match command_type.as_str() {
        "thread.metadata.update" => {
            if let Some(key) = METADATA_NOT_APPLIED
                .iter()
                .find(|key| object.contains_key(**key))
            {
                return Err(not_applied(format!("`{key}` of `thread.metadata.update`")));
            }
            match optional_trimmed("title")? {
                Some(title) => Kind::Rename { title },
                None => {
                    return Err(not_applied(
                        "`thread.metadata.update` without a title".to_owned(),
                    ));
                }
            }
        }
        "thread.archive" => Kind::Archive,
        "thread.unarchive" => Kind::Unarchive,
        "thread.pin" => Kind::Pin {
            order_key: optional_trimmed("orderKey")?,
        },
        "thread.unpin" => Kind::Unpin,
        "thread.pin.reorder" => Kind::PinReorder {
            order_key: trimmed(object, "orderKey").ok_or_else(invalid)?,
        },
        "thread.active.reorder" => Kind::ActiveReorder {
            order_key: trimmed(object, "orderKey").ok_or_else(invalid)?,
        },
        "thread.visit" => {
            let search_query = match object.get("searchQuery") {
                None => None,
                Some(Value::String(query)) if crate::shadow::schema::utf16_len(query) <= 200 => {
                    Some(query.clone())
                }
                Some(_) => return Err(invalid()),
            };
            Kind::Visit {
                visited_at: string("visitedAt")?,
                opened: boolean("opened")?,
                search_query,
            }
        }
        "thread.mark-unread" => Kind::MarkUnread,
        "thread.delete" => Kind::Delete {
            only_if_unused: boolean("onlyIfUnused")?,
        },
        "thread.runtime-mode.set" => Kind::RuntimeModeSet {
            runtime_mode: literal("runtimeMode", RUNTIME_MODES)?,
        },
        "thread.interaction-mode.set" => Kind::InteractionModeSet {
            interaction_mode: literal("interactionMode", INTERACTION_MODES)?,
        },
        "thread.settle" => Kind::Settle {
            expected_latest_run_id: optional_trimmed("expectedLatestRunId")?,
            settled_at: match object.get("settledAt") {
                None => None,
                Some(Value::String(at)) if super::thread::parse_millis(at).is_some() => {
                    Some(at.clone())
                }
                Some(_) => return Err(invalid()),
            },
        },
        "thread.unsettle" => {
            literal("reason", &["user"])?;
            Kind::Unsettle {
                restore_unsettled_at: match object.get("restoreUnsettledAt") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(at)) => Some(Some(at.clone())),
                    Some(_) => return Err(invalid()),
                },
            }
        }
        "thread.snooze" => Kind::Snooze {
            snoozed_until: string("snoozedUntil")?,
        },
        "thread.unsnooze" => {
            literal("reason", &["user"])?;
            Kind::Unsnooze
        }
        // Upstream moved it to the commands only the server sends (`ScratchThreadPromotion`), so
        // its `dispatchCommand` schema refuses it.
        "thread.project.adopt-folder" => return Err(invalid()),
        "thread.create" => match intake::decode_create(object) {
            Ok(create) => Kind::Create(Box::new(create)),
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        "message.dispatch" => match intake::decode_message(object) {
            Ok(message) => Kind::Message(message),
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        "thread.model-selection.set" => match intake::model_selection(field("modelSelection")) {
            Ok(model_selection) => Kind::ModelSelectionSet {
                model_selection,
                plan: None,
            },
            Err(None) => return Err(invalid()),
            Err(Some(what)) => return Err(not_applied(what)),
        },
        other => return Err(not_applied(format!("`{other}`"))),
    };
    Ok(Command {
        command_id,
        thread_id,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ids_and_keys_are_trimmed_as_the_schema_decodes_them() {
        let command = decode(&json!({
            "type": "thread.pin.reorder",
            "commandId": " c ",
            "threadId": "\tt\n",
            "orderKey": " a0 ",
        }))
        .unwrap();
        assert_eq!(command.command_id, "c");
        assert_eq!(command.thread_id, "t");
        assert_eq!(
            command.kind,
            Kind::PinReorder {
                order_key: "a0".to_owned()
            }
        );
    }

    #[test]
    fn metadata_fields_own_mode_does_not_apply_are_refused() {
        let refused = decode(&json!({
            "type": "thread.metadata.update",
            "commandId": "c",
            "threadId": "t",
            "title": "New",
            "limitRecovery": { "runId": "r", "resetAt": "2026-12-02T00:00:00.000Z", "snooze": true },
        }))
        .unwrap_err();
        assert!(matches!(refused, Refused::NotApplied { .. }));
    }

    #[test]
    fn an_explicit_null_anchor_is_kept_apart_from_a_missing_one() {
        let command = |extra: Value| {
            let mut input = json!({ "type": "thread.unsettle", "commandId": "c", "threadId": "t", "reason": "user" });
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            decode(&input).unwrap().kind
        };
        assert_eq!(
            command(json!({})),
            Kind::Unsettle {
                restore_unsettled_at: None
            }
        );
        assert_eq!(
            command(json!({ "restoreUnsettledAt": null })),
            Kind::Unsettle {
                restore_unsettled_at: Some(None)
            }
        );
    }
}
