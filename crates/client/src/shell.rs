//! The projects and thread rows a client holds, kept current from the shell stream.
//!
//! Ported from `upstream/packages/client-runtime/src/state/shellReducer.ts`.

use jiff::Timestamp;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{
    ProjectShell, SettledOverride, ShellStreamItem, ShellThreadStatus, ThreadLocation, ThreadShell,
};

/// Whether the thread is done for now, which lists it under Settled.
pub fn is_settled(thread: &ThreadShell) -> bool {
    thread.settled_override == Some(SettledOverride::Settled)
}

/// Where the sidebar lists a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Pinned,
    /// Under its project.
    Active,
    Snoozed,
    Settled,
}

/// Where the sidebar lists `thread` at `now`: a snooze outranks Settled, and
/// Settled outranks a pin.
///
/// Ported from `resolveSidebarThreadSection` in
/// `upstream/apps/web/src/components/Sidebar.logic.ts`.
pub fn section(thread: &ThreadShell, now: Timestamp) -> Section {
    if crate::snooze::is_snoozed(thread, now) {
        Section::Snoozed
    } else if is_settled(thread) {
        Section::Settled
    } else if thread.pinned_at.is_some() {
        Section::Pinned
    } else {
        Section::Active
    }
}

/// Which of the sections kept below the projects the sidebar opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shelves {
    pub snoozed: bool,
    pub settled: bool,
}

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
            // An identity refresh changes only `repositoryIdentity`. Its empty
            // `threads` and its sequence are not rows to keep.
            ShellStreamItem::Snapshot {
                snapshot,
                resolved_repository_identity_roots: Some(roots),
            } => self.refresh_identities(snapshot.projects, &roots),
            ShellStreamItem::Synchronized => {
                self.synchronized = true;
                false
            }
            ShellStreamItem::ProjectUpdated { sequence, project } => {
                self.advance(sequence, |shell| {
                    upsert(&mut shell.projects, *project, |row| row.id.clone());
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

    /// The listed threads `section` holds at `now`.
    fn in_section(&self, wanted: Section, now: Timestamp) -> impl Iterator<Item = &ThreadShell> {
        self.threads
            .iter()
            .filter(move |thread| thread.lineage.is_listed() && section(thread, now) == wanted)
    }

    /// The threads to list under a project, most recently updated first.
    /// Pinned, snoozed and settled threads are listed elsewhere.
    pub fn listed_threads(&self, project: &ProjectId, now: Timestamp) -> Vec<&ThreadShell> {
        let mut threads: Vec<&ThreadShell> = self
            .in_section(Section::Active, now)
            .filter(|thread| &thread.project_id == project)
            .collect();
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        threads.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        threads
    }

    /// A project's threads where its server is listed without shelves, as
    /// when the window works on another server: its pinned ones in their
    /// order, then the rest, newest first.
    pub fn project_threads(&self, project: &ProjectId, now: Timestamp) -> Vec<&ThreadShell> {
        let mut threads: Vec<&ThreadShell> = self
            .pinned_threads(now)
            .into_iter()
            .filter(|thread| &thread.project_id == project)
            .collect();
        threads.extend(self.listed_threads(project, now));
        threads
    }

    /// The pinned threads of every project: those arranged by hand in their
    /// order, then the rest, most recently created first.
    ///
    /// Ported from `sortPinnedThreadsByOrderKey` in
    /// `upstream/packages/client-runtime/src/state/threadSort.ts`.
    pub fn pinned_threads(&self, now: Timestamp) -> Vec<&ThreadShell> {
        let (mut keyed, mut keyless): (Vec<&ThreadShell>, Vec<&ThreadShell>) = self
            .in_section(Section::Pinned, now)
            .partition(|thread| thread.pin_order_key.is_some());
        keyed.sort_by(|a, b| (&a.pin_order_key, &a.id).cmp(&(&b.pin_order_key, &b.id)));
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        keyless.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        keyed.extend(keyless);
        keyed
    }

    /// The snoozed threads of every project, the soonest to wake first.
    pub fn snoozed_threads(&self, now: Timestamp) -> Vec<&ThreadShell> {
        let mut threads: Vec<&ThreadShell> = self.in_section(Section::Snoozed, now).collect();
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        threads.sort_by(|a, b| {
            a.snoozed_until
                .cmp(&b.snoozed_until)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        threads
    }

    /// The settled threads of every project, most recently settled first.
    pub fn settled_threads(&self, now: Timestamp) -> Vec<&ThreadShell> {
        let mut threads: Vec<&ThreadShell> = self.in_section(Section::Settled, now).collect();
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        threads.sort_by(|a, b| {
            b.settled_at
                .cmp(&a.settled_at)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        threads
    }

    /// The threads in the order the sidebar lists them at `now`: pinned, then
    /// each project's, then the snoozed and the settled ones in the `shown`
    /// shelves, keeping those whose title matches `query`.
    pub fn sidebar_order(&self, query: &str, shown: Shelves, now: Timestamp) -> Vec<&ThreadShell> {
        fn shelf(open: bool, threads: Vec<&ThreadShell>) -> Vec<&ThreadShell> {
            if open { threads } else { Vec::new() }
        }
        self.pinned_threads(now)
            .into_iter()
            .chain(
                self.projects
                    .iter()
                    .flat_map(|project| self.listed_threads(&project.id, now)),
            )
            .chain(shelf(shown.snoozed, self.snoozed_threads(now)))
            .chain(shelf(shown.settled, self.settled_threads(now)))
            .filter(|thread| matches_query(&thread.title, query))
            .collect()
    }

    /// The thread `step` places from `current` in the sidebar, stopping at
    /// either end. With none selected, the first or the last.
    pub fn step_thread(
        &self,
        current: Option<&ThreadId>,
        step: isize,
        query: &str,
        shown: Shelves,
        now: Timestamp,
    ) -> Option<ThreadId> {
        let order = self.sidebar_order(query, shown, now);
        let last = order.len().checked_sub(1)?;
        let index = match current.and_then(|id| order.iter().position(|thread| &thread.id == id)) {
            Some(index) => index.saturating_add_signed(step).min(last),
            None if step < 0 => last,
            None => 0,
        };
        Some(order[index].id.clone())
    }

    /// The thread to open once `current` is settled: the next one the sidebar
    /// lists that is neither settled nor snoozed, wrapping round to the top.
    /// `None` when there is none, or `current` is not listed.
    ///
    /// Ported from `planForwardNavigation` in
    /// `upstream/apps/web/src/components/Sidebar.tsx`.
    pub fn after_settling(
        &self,
        current: &ThreadId,
        query: &str,
        shown: Shelves,
        now: Timestamp,
    ) -> Option<ThreadId> {
        self.after_settling_with(current, &[], query, shown, now)
    }

    /// As [`Shell::after_settling`], when `also` are settled at the same
    /// time, so none of them is the next one either.
    pub fn after_settling_with(
        &self,
        current: &ThreadId,
        also: &[ThreadId],
        query: &str,
        shown: Shelves,
        now: Timestamp,
    ) -> Option<ThreadId> {
        let order = self.sidebar_order(query, shown, now);
        let index = order.iter().position(|thread| &thread.id == current)?;
        order[index + 1..]
            .iter()
            .chain(&order[..index])
            .find(|thread| {
                !also.contains(&thread.id)
                    && !matches!(section(thread, now), Section::Settled | Section::Snoozed)
            })
            .map(|thread| thread.id.clone())
    }

    /// Takes in the repository identities a refresh resolved again: those
    /// of the `roots` it lists as they are, even when none, and the others
    /// only where the client had none yet.
    ///
    /// Ported from `mergeShellSnapshotProjects` in
    /// `upstream/packages/client-runtime/src/state/shellReducer.ts`.
    fn refresh_identities(&mut self, projects: Vec<ProjectShell>, roots: &[String]) -> bool {
        let mut changed = false;
        for candidate in projects {
            let Some(project) = self.projects.iter_mut().find(|project| {
                project.id == candidate.id && project.workspace_root == candidate.workspace_root
            }) else {
                continue;
            };
            let resolved = roots.contains(&project.workspace_root);
            let fills =
                project.repository_identity.is_none() && candidate.repository_identity.is_some();
            if (resolved || fills) && project.repository_identity != candidate.repository_identity {
                project.repository_identity = candidate.repository_identity;
                changed = true;
            }
        }
        changed
    }

    fn remove_project(&mut self, id: &ProjectId) {
        self.projects.retain(|project| &project.id != id);
    }

    fn remove_thread(&mut self, id: &ThreadId) {
        self.threads.retain(|thread| &thread.id != id);
    }
}

/// Whether a thread titled `title` matches what the user typed: every word of
/// `query` appears in the title, ignoring case. A blank query matches all.
pub fn matches_query(title: &str, query: &str) -> bool {
    let title = title.to_lowercase();
    query
        .split_whitespace()
        .all(|word| title.contains(&word.to_lowercase()))
}

/// What a thread row shows about its thread at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadActivity {
    /// A request, such as an approval, waits on the user.
    NeedsUser,
    Working,
    Failed,
    /// A run finished since the user last saw the thread.
    Unread,
    Quiet,
}

/// Whether a run finished since the user last saw the thread. A thread never
/// visited counts as seen, and a stopped run is no news.
///
/// Ported from `hasUnseenCompletion` in `upstream/apps/web/src/components/Sidebar.logic.ts`.
pub fn has_unseen_completion(thread: &ThreadShell) -> bool {
    if matches!(
        thread.status,
        ShellThreadStatus::Interrupted | ShellThreadStatus::Cancelled
    ) {
        return false;
    }
    let visited = thread.last_visited_at.as_ref().and_then(Option::as_ref);
    match (&thread.latest_run_completed_at, visited) {
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        (Some(completed), Some(visited)) => completed > visited,
        _ => false,
    }
}

impl From<&ThreadShell> for ThreadActivity {
    fn from(thread: &ThreadShell) -> Self {
        // A run that waits on the user is also live, and the wait matters more.
        if thread.pending_runtime_request.is_some() {
            Self::NeedsUser
        } else if thread.status.is_live() {
            Self::Working
        } else if thread.status == ShellThreadStatus::Failed {
            Self::Failed
        } else if has_unseen_completion(thread) {
            Self::Unread
        } else {
            Self::Quiet
        }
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

    /// A fixed moment, before any snooze in these tests ends.
    fn now() -> Timestamp {
        "2026-11-30T03:00:00Z".parse().unwrap()
    }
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
    fn lists_the_top_level_threads_of_a_project_newest_first() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let project = shell.projects[0].id.clone();
        shell.threads[0].updated_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[1].updated_at = "2026-11-30T02:00:00.000Z".into();

        let listed = shell.listed_threads(&project, now());
        assert_eq!(
            listed
                .iter()
                .map(|thread| thread.title.as_str())
                .collect::<Vec<_>>(),
            ["Second thread", "First thread"],
        );

        shell.threads[1].lineage.relationship_to_parent =
            Some(tern_protocol::shell::RelationshipToParent::Subagent);
        shell.threads[0].project_id = ProjectId("another".into());
        assert!(shell.listed_threads(&project, now()).is_empty());
    }

    #[test]
    fn pinned_threads_leave_their_project_for_the_pinned_list() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let project = shell.projects[0].id.clone();
        assert!(shell.pinned_threads(now()).is_empty());

        shell.threads[0].pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        let titles = |threads: Vec<&ThreadShell>| {
            threads
                .into_iter()
                .map(|thread| thread.title.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(shell.pinned_threads(now())), ["First thread"]);
        assert_eq!(
            titles(shell.listed_threads(&project, now())),
            ["Second thread"]
        );
    }

    #[test]
    fn a_project_lists_its_pinned_threads_first_without_shelves() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let project = shell.projects[0].id.clone();
        shell.threads[0].updated_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[1].updated_at = "2026-11-30T02:00:00.000Z".into();
        let mut settled = shell.threads[0].clone();
        settled.id = ThreadId("settled".into());
        settled.settled_override = Some(SettledOverride::Settled);
        shell.threads.push(settled);
        shell.threads[0].pinned_at = Some("2026-11-30T01:00:00.000Z".into());

        let titles: Vec<&str> = shell
            .project_threads(&project, now())
            .into_iter()
            .map(|thread| thread.title.as_str())
            .collect();
        assert_eq!(titles, ["First thread", "Second thread"]);
        assert!(
            shell
                .project_threads(&ProjectId("another".into()), now())
                .is_empty()
        );
    }

    #[test]
    fn arranged_pins_come_first_then_the_newest() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let mut third = shell.threads[0].clone();
        third.id = ThreadId("third".into());
        third.title = "Third thread".into();
        shell.threads.push(third);
        for thread in &mut shell.threads {
            thread.pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        }
        shell.threads[0].created_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[2].created_at = "2026-11-30T02:00:00.000Z".into();
        // Only the second thread was arranged by hand.
        shell.threads[1].pin_order_key = Some("m".into());

        let titles: Vec<&str> = shell
            .pinned_threads(now())
            .into_iter()
            .map(|thread| thread.title.as_str())
            .collect();
        assert_eq!(titles, ["Second thread", "Third thread", "First thread"]);
    }

    #[test]
    fn a_refresh_takes_the_identities_it_resolved_again() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let identity = |key: &str| {
            Some(tern_protocol::shell::RepositoryIdentity {
                canonical_key: key.into(),
                root_path: None,
                display_name: None,
                origin: None,
            })
        };
        let root = shell.projects[0].workspace_root.clone();
        let refresh = |shell: &Shell, key: Option<&str>, roots: Vec<String>| {
            let mut projects = shell.projects.clone();
            projects[0].repository_identity = key.and_then(identity);
            ShellStreamItem::Snapshot {
                snapshot: tern_protocol::shell::ShellSnapshot {
                    schema_version: 1,
                    snapshot_sequence: 0,
                    projects,
                    threads: Vec::new(),
                },
                resolved_repository_identity_roots: Some(roots),
            }
        };
        let threads = shell.threads.clone();

        // An identity the client lacked fills in from any refresh.
        assert!(shell.apply(refresh(&shell, Some("a"), Vec::new())));
        assert_eq!(shell.projects[0].repository_identity, identity("a"));
        // One it has changes only when the refresh resolved its root.
        assert!(!shell.apply(refresh(&shell, Some("b"), Vec::new())));
        assert!(shell.apply(refresh(&shell, Some("b"), vec![root.clone()])));
        assert_eq!(shell.projects[0].repository_identity, identity("b"));
        // Resolved to none, it goes.
        assert!(shell.apply(refresh(&shell, None, vec![root])));
        assert_eq!(shell.projects[0].repository_identity, None);
        assert_eq!(shell.threads, threads);
    }

    #[test]
    fn a_query_matches_every_word_in_any_case() {
        assert!(matches_query("Fix the Build", ""));
        assert!(matches_query("Fix the Build", "build"));
        assert!(matches_query("Fix the Build", "  BUILD fix "));
        assert!(!matches_query("Fix the Build", "build test"));
        assert!(matches_query("빌드 고치기", "빌드"));
    }

    #[test]
    fn steps_through_the_threads_as_the_sidebar_lists_them() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        shell.threads[0].updated_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[1].updated_at = "2026-11-30T02:00:00.000Z".into();
        let (first, second) = (shell.threads[0].id.clone(), shell.threads[1].id.clone());

        // The newest is listed first.
        assert_eq!(
            shell.step_thread(None, 1, "", Shelves::default(), now()),
            Some(second.clone())
        );
        assert_eq!(
            shell.step_thread(None, -1, "", Shelves::default(), now()),
            Some(first.clone())
        );
        assert_eq!(
            shell.step_thread(Some(&second), 1, "", Shelves::default(), now()),
            Some(first.clone())
        );
        // It stops at the ends.
        assert_eq!(
            shell.step_thread(Some(&first), 1, "", Shelves::default(), now()),
            Some(first.clone())
        );
        assert_eq!(
            shell.step_thread(Some(&second), -1, "", Shelves::default(), now()),
            Some(second.clone())
        );

        // A pinned thread comes first.
        shell.threads[0].pinned_at = Some("2026-11-30T03:00:00.000Z".into());
        assert_eq!(
            shell.step_thread(None, 1, "", Shelves::default(), now()),
            Some(first.clone())
        );
        // A search narrows the order.
        assert_eq!(
            shell.step_thread(None, 1, "second", Shelves::default(), now()),
            Some(second)
        );
        assert_eq!(
            shell.step_thread(None, 1, "nothing", Shelves::default(), now()),
            None
        );
    }

    #[test]
    fn settling_moves_on_to_the_next_thread_still_open() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let mut third = shell.threads[0].clone();
        third.id = ThreadId("third".into());
        shell.threads.push(third);
        // Listed newest first: third, second, first.
        for (thread, at) in shell.threads.iter_mut().zip(["01", "02", "03"]) {
            thread.updated_at = format!("2026-11-30T{at}:00:00.000Z");
        }
        let ids: Vec<ThreadId> = shell
            .threads
            .iter()
            .map(|thread| thread.id.clone())
            .collect();
        let (first, second, third) = (&ids[0], &ids[1], &ids[2]);
        let shown = Shelves {
            snoozed: true,
            settled: true,
        };
        assert_eq!(
            shell.after_settling(second, "", shown, now()),
            Some(first.clone())
        );
        // Threads settled along with it are passed over too.
        assert_eq!(
            shell.after_settling_with(second, std::slice::from_ref(first), "", shown, now()),
            Some(third.clone())
        );
        // A settled thread is passed over, and the list wraps round.
        shell.threads[0].settled_override = Some(SettledOverride::Settled);
        assert_eq!(
            shell.after_settling(second, "", shown, now()),
            Some(third.clone())
        );
        shell.threads[2].settled_override = Some(SettledOverride::Settled);
        assert_eq!(shell.after_settling(second, "", shown, now()), None);
    }

    #[test]
    fn a_settled_thread_leaves_pinned_and_its_project_for_settled() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let project = shell.projects[0].id.clone();
        let (first, second) = (shell.threads[0].id.clone(), shell.threads[1].id.clone());
        shell.threads[0].pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        for thread in &mut shell.threads {
            thread.settled_override = Some(SettledOverride::Settled);
        }
        shell.threads[0].settled_at = Some("2026-11-30T01:00:00.000Z".into());
        shell.threads[1].settled_at = Some("2026-11-30T02:00:00.000Z".into());
        assert!(shell.pinned_threads(now()).is_empty());
        assert!(shell.listed_threads(&project, now()).is_empty());
        let ids = |threads: Vec<&ThreadShell>| {
            threads
                .into_iter()
                .map(|thread| thread.id.clone())
                .collect::<Vec<_>>()
        };
        // The most recently settled comes first.
        assert_eq!(
            ids(shell.settled_threads(now())),
            [second.clone(), first.clone()]
        );
        // Hidden, they are left out of the order; shown, they come last.
        assert!(
            shell
                .sidebar_order("", Shelves::default(), now())
                .is_empty()
        );
        assert_eq!(
            ids(shell.sidebar_order(
                "",
                Shelves {
                    snoozed: false,
                    settled: true
                },
                now()
            )),
            [second.clone(), first.clone()]
        );

        // A snooze outranks Settled; once it ends the thread is settled again.
        shell.threads[1].snoozed_until = Some("2026-11-30T04:00:00Z".into());
        assert_eq!(
            ids(shell.snoozed_threads(now())),
            std::slice::from_ref(&second)
        );
        assert_eq!(
            ids(shell.settled_threads(now())),
            std::slice::from_ref(&first)
        );
        let later: Timestamp = "2026-11-30T05:00:00Z".parse().unwrap();
        assert!(shell.snoozed_threads(later).is_empty());
        assert_eq!(ids(shell.settled_threads(later)).len(), 2);
        shell.threads[1].snoozed_until = None;

        // Brought back, a thread returns to where it was.
        shell.threads[0].settled_override = Some(SettledOverride::Active);
        assert_eq!(ids(shell.pinned_threads(now())), [first]);
    }

    #[test]
    fn a_waiting_request_outranks_a_live_run() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let thread = &mut shell.threads[0];
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Quiet);

        thread.status = ShellThreadStatus::Waiting;
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Working);

        thread.pending_runtime_request = Some(tern_protocol::shell::PendingRuntimeRequestSummary {
            id: tern_protocol::ids::RuntimeRequestId("request".into()),
            kind: "command".into(),
            created_at: "2026-11-30T01:00:00.000Z".into(),
        });
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::NeedsUser);

        thread.pending_runtime_request = None;
        thread.status = ShellThreadStatus::Failed;
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Failed);
    }

    #[test]
    fn a_run_finished_since_the_last_visit_is_unread() {
        let mut shell = Shell::default();
        shell.apply(recorded_items().remove(0));
        let thread = &mut shell.threads[0];
        thread.status = ShellThreadStatus::Completed;
        thread.latest_run_completed_at = Some("2026-11-30T02:00:00.000Z".into());
        // Never visited counts as seen.
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Quiet);

        thread.last_visited_at = Some(Some("2026-11-30T01:00:00.000Z".into()));
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Unread);
        thread.last_visited_at = Some(Some("2026-11-30T03:00:00.000Z".into()));
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Quiet);

        // A stopped run is no news.
        thread.last_visited_at = Some(Some("2026-11-30T01:00:00.000Z".into()));
        thread.status = ShellThreadStatus::Interrupted;
        assert_eq!(ThreadActivity::from(&*thread), ThreadActivity::Quiet);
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
