//! The archived threads, which the shell stream leaves out.

use tern_protocol::ids::ProjectId;
use tern_protocol::shell::{ArchivedShellSnapshot, ThreadShell};

/// The archived threads to list under `project`, most recently archived
/// first. Subagents and side chats stay out, as in the thread list.
pub fn threads<'a>(
    snapshot: &'a ArchivedShellSnapshot,
    project: &ProjectId,
) -> Vec<&'a ThreadShell> {
    let mut threads: Vec<&ThreadShell> = snapshot
        .threads
        .iter()
        .filter(|thread| &thread.project_id == project && thread.lineage.is_listed())
        .collect();
    // The timestamps are UTC in one fixed-width format, so text order is time order.
    threads.sort_by(|a, b| b.archived_at.cmp(&a.archived_at));
    threads
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{RelationshipToParent, ShellStreamItem};

    /// Two threads of one project, as recorded from an upstream server, both
    /// archived.
    fn snapshot() -> ArchivedShellSnapshot {
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = decode_frame(frame).unwrap();
        let [ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        let ShellStreamItem::Snapshot { snapshot, .. } =
            serde_json::from_value(values[0].clone()).unwrap()
        else {
            panic!("expected a snapshot");
        };
        let mut threads = snapshot.threads;
        threads[0].archived_at = Some("2026-11-30T01:00:00.000Z".into());
        threads[1].archived_at = Some("2026-11-30T02:00:00.000Z".into());
        ArchivedShellSnapshot { threads }
    }

    #[test]
    fn lists_the_latest_archived_first() {
        let snapshot = snapshot();
        let project = snapshot.threads[0].project_id.clone();
        let titles: Vec<&str> = threads(&snapshot, &project)
            .into_iter()
            .map(|thread| thread.title.as_str())
            .collect();
        assert_eq!(titles, ["Second thread", "First thread"]);
    }

    #[test]
    fn leaves_out_other_projects_and_subagents() {
        let mut snapshot = snapshot();
        let project = snapshot.threads[0].project_id.clone();
        snapshot.threads[0].project_id = ProjectId("another".into());
        snapshot.threads[1].lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
        assert!(threads(&snapshot, &project).is_empty());
    }
}
