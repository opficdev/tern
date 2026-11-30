//! The projects and thread rows a client holds, kept current from the shell stream.
//!
//! Ported from `upstream/packages/client-runtime/src/state/shellReducer.ts`.

use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ShellStreamItem, ThreadLocation, ThreadShell};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shell {
    /// The last change applied. Pass as `after_sequence` to resume.
    pub sequence: u64,
    pub projects: Vec<ProjectShell>,
    /// Unarchived threads, in the order the server first sent them.
    pub threads: Vec<ThreadShell>,
    /// Whether the rows are current as of the moment the client subscribed.
    pub synchronized: bool,
}

impl Shell {
    /// Applies one stream item and reports whether a row changed.
    pub fn apply(&mut self, item: ShellStreamItem) -> bool {
        match item {
            ShellStreamItem::Snapshot {
                snapshot,
                resolved_repository_identity_roots: None,
            } => {
                self.sequence = snapshot.snapshot_sequence;
                self.projects = snapshot.projects;
                self.threads = snapshot.threads;
                true
            }
            // An identity refresh changes only `repositoryIdentity`, which tern does
            // not read yet. Its empty `threads` and its sequence are not rows to keep.
            ShellStreamItem::Snapshot {
                resolved_repository_identity_roots: Some(_),
                ..
            } => false,
            ShellStreamItem::Synchronized => {
                self.synchronized = true;
                false
            }
            ShellStreamItem::ProjectUpdated { sequence, project } => {
                self.advance(sequence, |shell| {
                    upsert(&mut shell.projects, project, |row| row.id.clone());
                })
            }
            ShellStreamItem::ProjectRemoved {
                sequence,
                project_id,
            } => self.advance(sequence, |shell| shell.remove_project(&project_id)),
            ShellStreamItem::ThreadUpdated {
                sequence,
                location,
                thread,
            } => {
                self.advance(sequence, |shell| match location {
                    ThreadLocation::Active => {
                        upsert(&mut shell.threads, *thread, |row| row.id.clone())
                    }
                    // Archived threads have their own query and do not belong in this list.
                    ThreadLocation::Archive | ThreadLocation::Unknown => {
                        shell.remove_thread(&thread.id)
                    }
                })
            }
            ShellStreamItem::ThreadRemoved {
                sequence,
                thread_id,
                ..
            } => self.advance(sequence, |shell| shell.remove_thread(&thread_id)),
            ShellStreamItem::SnapshotRequired | ShellStreamItem::Unknown => false,
        }
    }

    /// Applies a change unless a snapshot or an earlier change already covers it.
    fn advance(&mut self, sequence: u64, change: impl FnOnce(&mut Self)) -> bool {
        if sequence <= self.sequence {
            return false;
        }
        change(self);
        self.sequence = sequence;
        true
    }

    fn remove_project(&mut self, id: &ProjectId) {
        self.projects.retain(|project| &project.id != id);
    }

    fn remove_thread(&mut self, id: &ThreadId) {
        self.threads.retain(|thread| &thread.id != id);
    }
}

/// Replaces the row with the same id in place, or appends a new one.
fn upsert<T, K: PartialEq>(rows: &mut Vec<T>, row: T, key: impl Fn(&T) -> K) {
    let id = key(&row);
    match rows.iter_mut().find(|existing| key(existing) == id) {
        Some(existing) => *existing = row,
        None => rows.push(row),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};

    /// The frames `tern-protocol` records from an upstream server: a project
    /// with two threads, then a rename, an archive, a delete, and the project's
    /// rename and removal.
    fn recorded_items() -> Vec<ShellStreamItem> {
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value(value).unwrap())
            .collect()
    }

    fn titles(shell: &Shell) -> Vec<&str> {
        shell
            .threads
            .iter()
            .map(|thread| thread.title.as_str())
            .collect()
    }

    #[test]
    fn an_identity_refresh_keeps_the_threads() {
        let mut items = recorded_items().into_iter();
        let mut shell = Shell::default();

        assert!(shell.apply(items.next().unwrap()));
        assert_eq!(titles(&shell), ["First thread", "Second thread"]);
        assert!(!shell.synchronized);

        // The refresh arrives with an empty thread list.
        assert!(!shell.apply(items.next().unwrap()));
        assert_eq!(titles(&shell), ["First thread", "Second thread"]);
        assert_eq!(shell.sequence, 3);

        assert!(!shell.apply(items.next().unwrap()));
        assert!(shell.synchronized);
    }

    #[test]
    fn follows_the_recorded_changes() {
        let mut items = recorded_items().into_iter();
        let mut shell = Shell::default();
        for item in items.by_ref().take(3) {
            shell.apply(item);
        }

        assert!(shell.apply(items.next().unwrap()));
        assert_eq!(titles(&shell), ["Renamed thread", "Second thread"]);

        // The archive of the second thread, then the delete of the first.
        assert!(shell.apply(items.next().unwrap()));
        assert_eq!(titles(&shell), ["Renamed thread"]);
        assert!(shell.apply(items.next().unwrap()));
        assert!(shell.threads.is_empty());

        assert!(shell.apply(items.next().unwrap()));
        assert_eq!(shell.projects[0].title, "Renamed project");

        for item in items {
            shell.apply(item);
        }
        assert!(shell.projects.is_empty());
        assert_eq!(shell.sequence, 9);
    }

    #[test]
    fn ignores_a_change_the_snapshot_already_covers() {
        let items = recorded_items();
        let mut shell = Shell::default();
        // Rename first, then the snapshot from before the rename.
        shell.apply(items[0].clone());
        shell.sequence = 4;
        let before = shell.clone();

        assert!(!shell.apply(items[3].clone()));
        assert_eq!(shell, before);
    }
}
