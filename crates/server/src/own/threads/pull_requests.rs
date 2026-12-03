//! `thread.pull-request.link`, which a Git action that opened a pull request dispatches
//! (`linkCreatedPullRequest`) and the pull request tools of agents (PR 13) dispatch with
//! `thread.pull-request.unlink`, ported from the case of `Orchestrator.ts`'s thread decider.
//!
//! A link's identity reads its URL through the source control definitions (hosts with
//! authorities, GitCafe's URLs, a legacy link's host), which live in the bridge with upstream's
//! providers. So the decision asks the bridge for the links the thread is left with
//! (`threadPullRequests.link`), inside the command's transaction, and commits the answer as
//! upstream commits it: `thread.pull-request-synced` with the thread, even when the thread keeps
//! its links.

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::{Map, Value, json};

use super::decide::{Plan, Refusal, load, thread_event};
use super::launch::commit_internal;
use super::thread::iso;

/// The link or unlink command's fields, as `OrchestrationV2ServerCommand` decodes them.
pub struct Link {
    /// `thread.pull-request.link` or `thread.pull-request.unlink`.
    pub kind: &'static str,
    pub command_id: String,
    pub thread_id: String,
    /// The key, URL, source and web URL, as the bridge reads them.
    pub fields: Map<String, Value>,
}

impl Link {
    /// A link or unlink command; `None` for any other.
    pub fn read(command: &Value) -> Option<Self> {
        let object = command.as_object()?;
        let kind = match object.get("type")?.as_str()? {
            "thread.pull-request.link" => "thread.pull-request.link",
            "thread.pull-request.unlink" => "thread.pull-request.unlink",
            _ => return None,
        };
        let text = |key: &str| {
            let value = crate::orchestration::schema::js_trim(object.get(key)?.as_str()?);
            (!value.is_empty()).then(|| value.to_owned())
        };
        let mut fields = Map::new();
        for key in ["host", "repository", "url", "source", "repositoryWebUrl"] {
            if let Some(value) = text(key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        let number = object
            .get("number")?
            .as_u64()
            .filter(|number| *number > 0)?;
        fields.insert("number".to_owned(), json!(number));
        let required: &[&str] = if kind == "thread.pull-request.link" {
            &["host", "repository", "url", "source"]
        } else {
            &["host", "repository"]
        };
        required
            .iter()
            .all(|key| fields.contains_key(*key))
            .then_some(Self {
                kind,
                command_id: text("commandId")?,
                thread_id: text("threadId")?,
                fields,
            })
    }
}

/// The decision, with `ask` answering `threadPullRequests.link` or `.unlink`.
pub fn decide(
    transaction: &Transaction<'_>,
    link: &Link,
    now: i64,
    ask: &dyn Fn(Value) -> Result<Value, String>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let thread = match load(transaction, &link.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            link.thread_id
        ))));
    }
    let mut stored = Map::new();
    for key in ["pullRequests", "linkedPullRequest", "branchPullRequest"] {
        if let Some(value) = thread.get(key) {
            stored.insert(key.to_owned(), value.clone());
        }
    }
    let now = iso(now);
    let answer = match ask(json!({ "thread": stored, "command": link.fields, "now": now })) {
        Ok(answer) => answer,
        Err(why) => {
            return Ok(Err(Refusal::Failed {
                name: "OrchestratorDispatchError",
                message: why,
            }));
        }
    };
    let mut updated = thread.clone();
    if answer["changed"] == json!(true) {
        updated.set("pullRequests", answer["pullRequests"].clone());
        updated.set("linkedPullRequest", answer["linkedPullRequest"].clone());
        updated.set("updatedAt", json!(now));
    }
    Ok(
        thread_event("thread.pull-request-synced", &updated, &now).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// Decides and commits `link` in one transaction; the sequence it committed at.
pub fn commit(
    transaction: &Transaction<'_>,
    link: &Link,
    ask: &dyn Fn(Value) -> Result<Value, String>,
) -> rusqlite::Result<Result<i64, String>> {
    let plan = decide(transaction, link, Timestamp::now().as_millisecond(), ask)?;
    commit_internal(
        transaction,
        &link.command_id,
        &link.thread_id,
        link.kind,
        plan,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::own::db::Database;

    const THREAD: &str = r#"{"createdBy":"user","creationSource":"web","id":"t","projectId":"p","title":"Thread","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

    fn link(command_id: &str) -> Link {
        Link::read(&json!({
            "type": "thread.pull-request.link",
            "commandId": command_id,
            "threadId": "t",
            "host": "github.com",
            "repository": "acme/demo",
            "number": 12,
            "url": "https://github.com/acme/demo/pull/12",
            "source": "created",
        }))
        .unwrap()
    }

    fn stored(db: &Database) -> (Value, i64) {
        db.read(|tx| {
            let payload: String = tx.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = 't'",
                [],
                |row| row.get(0),
            )?;
            let events: i64 = tx.query_row(
                "SELECT COUNT(*) FROM orchestration_events WHERE event_type = 'thread.pull-request-synced'",
                [],
                |row| row.get(0),
            )?;
            Ok::<_, rusqlite::Error>((serde_json::from_str(&payload).unwrap(), events))
        })
        .unwrap()
    }

    #[test]
    fn a_link_records_what_the_bridge_leaves_and_a_kept_one_still_commits_its_event() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let thread: Map<String, Value> = serde_json::from_str(THREAD).unwrap();
        db.write(|tx| super::super::thread::write(tx, &thread))
            .unwrap();
        let links = json!([{ "host": "github.com", "repository": "acme/demo", "number": 12, "url": "https://github.com/acme/demo/pull/12", "source": "created", "linkedAt": "2026-12-03T00:00:00.000Z", "snapshot": null, "stack": null }]);
        let changed = json!({ "changed": true, "pullRequests": links, "linkedPullRequest": null });
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |request: Value| {
            asked.borrow_mut().push(request);
            Ok(changed.clone())
        };
        db.write(|tx| commit(tx, &link("c-1"), &ask))
            .unwrap()
            .unwrap();
        let (payload, events) = stored(&db);
        assert_eq!(payload["pullRequests"], links);
        assert_eq!(payload["linkedPullRequest"], Value::Null);
        assert_ne!(payload["updatedAt"], thread["updatedAt"]);
        assert_eq!(events, 1);
        // The bridge reads the links the thread had and the command's key.
        assert_eq!(asked.borrow()[0]["thread"]["pullRequests"], json!([]));
        assert_eq!(asked.borrow()[0]["command"]["source"], "created");

        let kept = |_: Value| Ok(json!({ "changed": false }));
        db.write(|tx| commit(tx, &link("c-2"), &kept))
            .unwrap()
            .unwrap();
        let (unchanged, events) = stored(&db);
        assert_eq!(unchanged, payload);
        assert_eq!(events, 2);

        // A bridge that cannot answer, or a deleted thread, commits nothing.
        let silent = |_: Value| Err("the provider bridge is not running".to_owned());
        assert!(
            db.write(|tx| commit(tx, &link("c-3"), &silent))
                .unwrap()
                .is_err()
        );
        db.write(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-12-03T00:00:00.000Z', \
                 payload_json = json_set(payload_json, '$.deletedAt', '2026-12-03T00:00:00.000Z') WHERE thread_id = 't'",
                [],
            )
        })
        .unwrap();
        let refused = db.write(|tx| commit(tx, &link("c-4"), &ask)).unwrap();
        assert_eq!(refused.unwrap_err(), "Thread t is deleted.");
        assert_eq!(stored(&db).1, 2);
    }
}
