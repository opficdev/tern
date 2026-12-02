//! The shell's reads in own mode (`docs/server-orchestration.md`, "The shell in own mode"):
//! `orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot` and
//! `orchestration.searchThreads`, answered by the shadow reads (`crate::shadow`) over the owned
//! database, with project enrichment kept by own mode.
//!
//! The shadow reads hand upstream what they cannot answer exactly. Own mode has no upstream, so
//! it answers those itself:
//!
//! - A pending V1 transcript is imported before a turn item is read, as upstream's
//!   `ensureProjectionTranscript` does.
//! - A row or text the shadow reads do not port is refused with upstream's error for the method
//!   and a cause that names it, as own mode's other refusals do.
//! - A repository identity a source control provider could refine is sent as it was before the
//!   refine (`identity::settled`).
//! - A payload the schema refuses ends with a defect, as upstream's RPC layer ends it.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::db::Database;
use super::legacy::Legacy;
use super::threads::Answer;
use crate::shadow::enrich::{Available, Enrichment};
use crate::shadow::search;
use crate::shadow::shell::{self, project::Project, thread::Unported};
use crate::shadow::turn_item;
use crate::store::{ReadError, Source};

pub struct Shell {
    db: Arc<Database>,
    legacy: Arc<Legacy>,
    pub enrichment: Enrichment,
}

/// What own mode does not read yet, as a refusal's cause words it.
fn not_read(what: &str) -> Value {
    Value::String(format!("tern-server does not read {what} in own mode yet."))
}

/// What an unported shell row holds.
fn unported(why: Unported) -> String {
    match why {
        Unported::Field(field) => format!("a thread whose shell holds {field}"),
        Unported::Invalid => "a row it cannot write back as upstream wrote it".to_owned(),
    }
}

fn defect(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

/// A tagged error with its fields in the schema's order.
fn tagged(tag: &str, fields: &[(&str, Value)]) -> Value {
    let mut error = Map::new();
    error.insert("_tag".to_owned(), tag.into());
    for (key, value) in fields {
        error.insert((*key).to_owned(), value.clone());
    }
    Value::Object(error)
}

/// `OrchestrationV2GetThreadProjectionError` as `getTurnItem` fails with it.
fn turn_item_error(thread_id: &str, cause: Value) -> Value {
    tagged(
        "OrchestrationV2GetThreadProjectionError",
        &[
            ("threadId", thread_id.into()),
            ("message", "Failed to load turn item".into()),
            ("cause", cause),
        ],
    )
}

/// `OrchestrationV2GetShellSnapshotError` as `getArchivedShellSnapshot` fails with it.
fn archived_error(cause: Value) -> Value {
    tagged(
        "OrchestrationV2GetShellSnapshotError",
        &[
            ("message", "Failed to load archived thread snapshot".into()),
            ("cause", cause),
        ],
    )
}

/// `OrchestrationSearchThreadsError`.
fn search_error(cause: Value) -> Value {
    tagged(
        "OrchestrationSearchThreadsError",
        &[
            ("message", "Failed to search threads".into()),
            ("cause", cause),
        ],
    )
}

fn read_error(error: &ReadError) -> Value {
    match error {
        ReadError::Sqlite(error) => Value::String(error.to_string()),
        ReadError::Unavailable => Value::String("The database could not be read.".to_owned()),
    }
}

impl Shell {
    pub fn new(db: Arc<Database>, legacy: Arc<Legacy>, enrichment: Enrichment) -> Arc<Self> {
        Arc::new(Self {
            db,
            legacy,
            enrichment,
        })
    }

    /// `orchestration.getTurnItem`. It blocks.
    pub fn turn_item(&self, payload: Option<&Value>) -> Answer {
        let Some(input) = payload.and_then(turn_item::Input::read) else {
            return defect("orchestration.getTurnItem");
        };
        let thread_id = input.thread_id.as_str();
        if let Err(error) = self.legacy.ensure(thread_id) {
            let cause = json!({
                "name": "OrchestratorProjectionError",
                "message": format!("Failed to load orchestration projection for thread {thread_id}."),
                "cause": error.cause(thread_id),
            });
            return Answer::Exit(Err(turn_item_error(thread_id, cause)));
        }
        let row = match self.db.view(|snapshot| turn_item::read(snapshot, &input)) {
            Ok(row) => row,
            Err(error) => return Answer::Exit(Err(turn_item_error(thread_id, read_error(&error)))),
        };
        let answer = match row {
            // Imported a moment ago; only a V1 row written since could leave it pending.
            turn_item::Row::ImportPending => None,
            row => turn_item::answer(&row),
        };
        Answer::Exit(answer.ok_or_else(|| {
            let cause = format!(
                "tern-server does not read turn item {} in own mode yet; it reads commands, file \
                 changes and tool calls stored as upstream writes them.",
                input.item_id
            );
            turn_item_error(thread_id, Value::String(cause))
        }))
    }

    /// `orchestration.getArchivedShellSnapshot`. It blocks.
    pub fn archived(&self, payload: Option<&Value>) -> Answer {
        // `Schema.Struct({})` takes any object.
        if !payload.is_some_and(Value::is_object) {
            return defect("orchestration.getArchivedShellSnapshot");
        }
        let archived = match self.db.view(shell::archived) {
            Ok(Ok(archived)) => archived,
            Ok(Err(why)) => return Answer::Exit(Err(archived_error(not_read(&unported(why))))),
            Err(error) => return Answer::Exit(Err(archived_error(read_error(&error)))),
        };
        let identities = self.identities(&archived.projects);
        Answer::Exit(Ok(shell::archived_answer(&archived, &identities)))
    }

    /// Each project's repository identity as `enrichProjectShells` adds it.
    pub fn identities(&self, projects: &[Project]) -> Vec<Value> {
        projects
            .iter()
            .map(
                |project| match self.enrichment.get_available(&project.workspace_root) {
                    Available::Known { identity, .. } => identity,
                    // Own mode's lookups settle every identity (`enrich::Settled`).
                    Available::Unsure => Value::Null,
                },
            )
            .collect()
    }

    /// `orchestration.searchThreads`, at `now` in epoch milliseconds. It blocks.
    pub fn search(&self, payload: Option<&Value>, now: f64) -> Answer {
        let Some(payload) = payload else {
            return defect("orchestration.searchThreads");
        };
        let Some(input) = search::Input::read(payload) else {
            // A valid search with `olderSettledBefore`, which tern does not send.
            let mut without = payload.clone();
            if let Some(object) = without.as_object_mut()
                && object.remove("olderSettledBefore").is_some()
                && search::Input::read(&without).is_some()
            {
                return Answer::Exit(Err(search_error(Value::String(
                    "tern-server does not search older settled threads in own mode yet.".to_owned(),
                ))));
            }
            return defect("orchestration.searchThreads");
        };
        Answer::Exit(
            search::answer(Some(&*self.db), &input, now).map_err(|refusal| {
                search_error(match refusal {
                    search::Refusal::Row | search::Refusal::Payload => Value::String(
                        "tern-server does not search text or times it cannot grade exactly as \
                         upstream does in own mode yet."
                            .to_owned(),
                    ),
                    search::Refusal::Store => {
                        Value::String("The database could not be read.".to_owned())
                    }
                })
            }),
        )
    }
}
