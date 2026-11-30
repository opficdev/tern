//! What tern's right-click menus offer for what was clicked, and what their
//! items copy.

use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ProjectShell, ShellThreadStatus, ThreadShell};

use crate::file_links::FileLink;
use crate::{command, has_unseen_completion, is_settled};

/// Which of the two read marks a thread's menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMark {
    /// A run finished that the user has not seen.
    MarkRead,
    MarkUnread,
}

pub fn read_mark(thread: &ThreadShell) -> ReadMark {
    if has_unseen_completion(thread) {
        ReadMark::MarkRead
    } else {
        ReadMark::MarkUnread
    }
}

/// Records that the user saw `thread` as it is now, which is what opening it
/// does, without opening it.
pub fn mark_read(thread: &ThreadShell) -> Command {
    command::visit(thread.id.clone(), thread.updated_at.clone(), false, None)
}

/// The folder `thread` works in: its worktree, else its project's folder.
pub fn thread_folder<'a>(thread: &'a ThreadShell, projects: &'a [ProjectShell]) -> Option<&'a str> {
    thread.worktree_path.as_deref().or_else(|| {
        projects
            .iter()
            .find(|project| project.id == thread.project_id)
            .map(|project| project.workspace_root.as_str())
    })
}

/// What one action on several picked threads applies to: only the threads
/// it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bulk {
    pub mark_read: Vec<ThreadId>,
    pub mark_unread: Vec<ThreadId>,
    pub settle: Vec<ThreadId>,
    pub archive: Vec<ThreadId>,
}

pub fn bulk<'a>(threads: impl IntoIterator<Item = &'a ThreadShell>) -> Bulk {
    let mut bulk = Bulk::default();
    for thread in threads {
        match read_mark(thread) {
            ReadMark::MarkRead => bulk.mark_read.push(thread.id.clone()),
            // Only a run that completed can be news again: one never run,
            // stopped or still going has nothing to read.
            ReadMark::MarkUnread
                if thread.latest_run_completed_at.is_some()
                    && !thread.status.is_live()
                    && !matches!(
                        thread.status,
                        ShellThreadStatus::Interrupted | ShellThreadStatus::Cancelled
                    ) =>
            {
                bulk.mark_unread.push(thread.id.clone())
            }
            ReadMark::MarkUnread => {}
        }
        if !is_settled(thread) {
            bulk.settle.push(thread.id.clone());
        }
        bulk.archive.push(thread.id.clone());
    }
    bulk
}

/// `path` from inside `folder`, or `None` when it is not inside it.
pub fn relative_path(path: &str, folder: &str) -> Option<String> {
    let folder = folder.trim_end_matches('/');
    let rest = path.strip_prefix(folder)?.strip_prefix('/')?;
    let rest = rest.trim_start_matches('/');
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// `path:line`, the form editors and terminals open at a line.
pub fn path_at_line(path: &str, line: u32) -> String {
    format!("{path}:{line}")
}

/// An item of the menu of a link in the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkItem {
    /// The file in tern's own viewer, read from the server.
    OpenInTern,
    OpenInFinder,
    OpenInBrowser,
    CopyPath,
    /// The path from the thread's folder.
    CopyRelativePath,
    /// A web page's address.
    CopyLink,
}

/// What a link's menu offers. `file` is the file the link names, if it
/// names one; `on_this_mac` says whether that file is on this Mac, which is
/// when Finder and the browser can open it.
pub fn link_items(
    file: Option<&FileLink>,
    folder: Option<&str>,
    on_this_mac: bool,
) -> Vec<LinkItem> {
    let Some(file) = file else {
        return vec![LinkItem::OpenInBrowser, LinkItem::CopyLink];
    };
    let mut items = vec![LinkItem::OpenInTern];
    if on_this_mac {
        items.extend([LinkItem::OpenInFinder, LinkItem::OpenInBrowser]);
    }
    items.push(LinkItem::CopyPath);
    if folder.is_some_and(|folder| relative_path(&file.path, folder).is_some()) {
        items.push(LinkItem::CopyRelativePath);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::shell::SettledOverride;

    fn row(id: &str) -> ThreadShell {
        let mut shell = crate::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.status = tern_protocol::shell::ShellThreadStatus::Completed;
        row.settled_override = None;
        row.worktree_path = None;
        row
    }

    fn unread(id: &str) -> ThreadShell {
        let mut row = row(id);
        row.latest_run_completed_at = Some("2026-11-30T02:00:00.000Z".into());
        row.last_visited_at = Some(Some("2026-11-30T01:00:00.000Z".into()));
        row
    }

    fn read(id: &str) -> ThreadShell {
        let mut row = unread(id);
        row.last_visited_at = Some(Some("2026-11-30T03:00:00.000Z".into()));
        row
    }

    fn ids(ids: &[&str]) -> Vec<ThreadId> {
        ids.iter().map(|id| ThreadId((*id).into())).collect()
    }

    #[test]
    fn an_unseen_run_offers_mark_as_read() {
        assert_eq!(read_mark(&unread("a")), ReadMark::MarkRead);
        assert_eq!(read_mark(&read("a")), ReadMark::MarkUnread);
    }

    #[test]
    fn mark_as_read_records_a_visit_at_the_row_s_last_change() {
        let thread = unread("a");
        let sent = serde_json::to_value(mark_read(&thread)).unwrap();
        assert_eq!(sent["type"], "thread.visit");
        assert_eq!(sent["visitedAt"], thread.updated_at.as_str());
        assert_ne!(sent["opened"], true);
    }

    #[test]
    fn a_thread_works_in_its_worktree_before_its_project_folder() {
        let mut thread = row("a");
        let projects: Vec<ProjectShell> = vec![
            serde_json::from_value(serde_json::json!({
                "id": thread.project_id.0,
                "title": "p",
                "workspaceRoot": "/w/p",
                "createdAt": "2026-11-30T00:00:00.000Z",
                "updatedAt": "2026-11-30T00:00:00.000Z",
            }))
            .unwrap(),
        ];
        assert_eq!(thread_folder(&thread, &projects), Some("/w/p"));
        thread.worktree_path = Some("/w/tree".into());
        assert_eq!(thread_folder(&thread, &projects), Some("/w/tree"));
        thread.worktree_path = None;
        assert_eq!(thread_folder(&thread, &[]), None);
    }

    #[test]
    fn a_bulk_action_takes_only_the_threads_it_changes() {
        let mut settled = read("settled");
        settled.settled_override = Some(SettledOverride::Settled);
        let mut fresh = row("fresh");
        fresh.latest_run_completed_at = None;
        let mut stopped = read("stopped");
        stopped.status = ShellThreadStatus::Interrupted;
        let threads = [unread("unread"), read("read"), settled, fresh, stopped];
        let bulk = bulk(&threads);
        assert_eq!(bulk.mark_read, ids(&["unread"]));
        assert_eq!(bulk.mark_unread, ids(&["read", "settled"]));
        assert_eq!(bulk.settle, ids(&["unread", "read", "fresh", "stopped"]));
        assert_eq!(
            bulk.archive,
            ids(&["unread", "read", "settled", "fresh", "stopped"])
        );
    }

    #[test]
    fn a_relative_path_is_from_inside_the_folder() {
        assert_eq!(
            relative_path("/w/p/src/a.rs", "/w/p"),
            Some("src/a.rs".into())
        );
        assert_eq!(
            relative_path("/w/p/src/a.rs", "/w/p/"),
            Some("src/a.rs".into())
        );
        // A sibling folder that shares the name's start is outside.
        assert_eq!(relative_path("/w/pp/a.rs", "/w/p"), None);
        assert_eq!(relative_path("/w/p", "/w/p"), None);
        assert_eq!(relative_path("/x/a.rs", "/w/p"), None);
    }

    #[test]
    fn a_line_follows_the_path_after_a_colon() {
        assert_eq!(path_at_line("/w/a.rs", 12), "/w/a.rs:12");
    }

    #[test]
    fn a_file_on_the_server_s_machine_opens_only_in_tern() {
        let file = FileLink {
            path: "/w/p/a.rs".into(),
            line: None,
        };
        assert_eq!(
            link_items(Some(&file), Some("/w/p"), false),
            [
                LinkItem::OpenInTern,
                LinkItem::CopyPath,
                LinkItem::CopyRelativePath
            ]
        );
        assert_eq!(
            link_items(Some(&file), Some("/x"), true),
            [
                LinkItem::OpenInTern,
                LinkItem::OpenInFinder,
                LinkItem::OpenInBrowser,
                LinkItem::CopyPath
            ]
        );
        assert_eq!(
            link_items(None, Some("/w/p"), true),
            [LinkItem::OpenInBrowser, LinkItem::CopyLink]
        );
    }
}
