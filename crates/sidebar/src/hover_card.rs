//! What a thread's hover card lists beside its row: the project, the
//! machine, the branch and worktree, a warning when the project's folder is
//! on another branch, the agent and the model, the agents that ran it
//! before, the terminals at work, the latest failure, and the pull
//! requests.
//!
//! Ported from `SidebarThreadTooltip` in
//! `upstream/apps/web/src/components/sidebar/SidebarThreadRow.tsx`,
//! `ThreadPullRequestsMiniList` in `ThreadStatusIndicators.tsx`,
//! `resolveLocalCheckoutBranchMismatch` in `BranchToolbar.logic.ts`,
//! `formatWorktreePathForDisplay` in `worktreeCleanup.ts`, and
//! `shouldShowInstanceBadge` in
//! `upstream/packages/client-runtime/src/state/providerInstanceDisplay.ts`.

use jiff::Timestamp;
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::server::ServerProvider;
use tern_protocol::shell::ThreadShell;

/// How many pull requests a card lists before it counts the rest,
/// upstream's `LINKED_ITEMS_PREVIEW_LIMIT`.
pub const PULL_REQUESTS_SHOWN: usize = 8;

/// The pull requests a card lists, and how many more it only counts.
#[derive(Debug, PartialEq)]
pub struct PullRequests<'a> {
    pub shown: Vec<&'a ThreadPullRequestLink>,
    /// Those past [`PULL_REQUESTS_SHOWN`], which show as "+N more".
    pub more: usize,
}

/// The pull requests of `links` a card lists: those the user did not hide,
/// the one updated last first. Upstream's stacks are left out, as tern reads
/// none, so each pull request is a line of its own.
pub fn pull_requests(links: &[ThreadPullRequestLink]) -> PullRequests<'_> {
    let mut visible: Vec<&ThreadPullRequestLink> = links
        .iter()
        .filter(|link| link.source != "stack-dismissed")
        .collect();
    // A stable sort keeps the server's order among those updated together.
    visible.sort_by_key(|link| std::cmp::Reverse(updated_at(link)));
    let more = visible.len().saturating_sub(PULL_REQUESTS_SHOWN);
    visible.truncate(PULL_REQUESTS_SHOWN);
    PullRequests {
        shown: visible,
        more,
    }
}

/// When a pull request last changed, or was linked before the server read
/// it, in milliseconds; 0 for a time that does not parse.
fn updated_at(link: &ThreadPullRequestLink) -> i64 {
    let value = link
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.updated_at.as_deref())
        .unwrap_or(&link.linked_at);
    value
        .parse::<Timestamp>()
        .map_or(0, |time| time.as_millisecond())
}

/// Whether the project's folder has another branch checked out than the
/// one `thread` works on, given `checked_out`, the folder's branch when it
/// was read. A thread in a worktree of its own never warns.
pub fn branch_mismatch(thread: &ThreadShell, checked_out: Option<&str>) -> bool {
    if thread.worktree_path.is_some() {
        return false;
    }
    match (thread.branch.as_deref(), checked_out) {
        (Some(branch), Some(checked_out)) => {
            !branch.is_empty() && !checked_out.is_empty() && branch != checked_out
        }
        _ => false,
    }
}

/// The folder a worktree path names, as the card shows it.
pub fn worktree_name(path: &str) -> Option<&str> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let name = trimmed
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .unwrap_or_default();
    Some(if name.is_empty() { trimmed } else { name })
}

/// The provider instance that runs `thread`: the one the server says, else
/// the one its model names.
pub fn instance(thread: &ThreadShell) -> Option<&str> {
    thread.provider_instance_id.as_deref().or_else(|| {
        thread
            .model_selection
            .0
            .get("instanceId")
            .and_then(|id| id.as_str())
    })
}

/// The agents that ran `thread` before the one that runs it now, oldest
/// first, by their names in `providers`, or their ids for one the server
/// no longer lists.
pub fn handed_off_from(thread: &ThreadShell, providers: &[ServerProvider]) -> Vec<String> {
    let current = instance(thread);
    thread
        .provider_instance_history
        .iter()
        .filter(|id| Some(id.as_str()) != current)
        .map(|id| {
            providers
                .iter()
                .find(|provider| &provider.instance_id == id)
                .and_then(|provider| provider.display_name.clone())
                .unwrap_or_else(|| id.clone())
        })
        .collect()
}

/// Whether the card names the agent's instance beside the model: when
/// another enabled instance runs on the same driver, so the model alone
/// would not tell them apart.
pub fn names_instance(provider: &ServerProvider, providers: &[ServerProvider]) -> bool {
    let Some(driver) = provider.driver.as_deref() else {
        return false;
    };
    providers
        .iter()
        .filter(|other| other.enabled && other.driver.as_deref() == Some(driver))
        .count()
        > 1
}

/// How the latest run of a thread ended, when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// It hit a usage limit.
    UsageLimit,
    Error,
}

/// What failed `thread`'s latest run, if one did.
pub fn failure(thread: &ThreadShell) -> Option<Failure> {
    thread.last_error.as_ref()?;
    Some(
        if thread.last_error_class.as_deref() == Some("usage_limit") {
            Failure::UsageLimit
        } else {
            Failure::Error
        },
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn thread(extra: Value) -> ThreadShell {
        let mut base = json!({
            "id": "t", "projectId": "p", "title": "A thread",
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": "idle",
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": "2026-12-01T00:00:00.000Z", "updatedAt": "2026-12-01T00:00:00.000Z",
            "archivedAt": null, "deletedAt": null,
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        serde_json::from_value(base).unwrap()
    }

    fn link(number: u64, updated: Option<&str>, source: &str) -> Value {
        json!({
            "host": "github.com", "repository": "o/r", "number": number,
            "url": format!("https://github.com/o/r/pull/{number}"),
            "source": source, "linkedAt": "2026-12-01T00:00:00.000Z",
            "snapshot": updated.map(|updated| json!({
                "state": "open", "title": format!("PR {number}"), "headBranch": "b",
                "baseBranch": "main", "isDraft": false, "updatedAt": updated,
            })),
        })
    }

    fn numbers(list: &PullRequests<'_>) -> Vec<u64> {
        list.shown.iter().map(|link| link.number).collect()
    }

    fn provider(id: &str, driver: &str, name: &str, enabled: bool) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": id, "driver": driver, "displayName": name,
            "enabled": enabled, "installed": true, "status": "ready",
            "checkedAt": "2026-12-01T00:00:00.000Z", "models": [],
        }))
        .unwrap()
    }

    #[test]
    fn pull_requests_list_the_one_updated_last_first_and_leave_out_hidden_ones() {
        let thread = thread(json!({"pullRequests": [
            link(1, Some("2026-12-01T01:00:00Z"), "agent"),
            link(2, Some("2026-12-01T03:00:00Z"), "agent"),
            link(3, Some("2026-12-01T09:00:00Z"), "stack-dismissed"),
            // Not read yet: its link time counts.
            link(4, None, "manual"),
            link(5, Some("2026-12-01T02:00:00Z"), "agent"),
        ]}));
        let list = pull_requests(&thread.pull_requests);
        assert_eq!(numbers(&list), [2, 5, 1, 4]);
        assert_eq!(list.more, 0);
    }

    #[test]
    fn pull_requests_past_eight_are_counted_not_listed() {
        let links: Vec<Value> = (1..=11)
            .map(|number| {
                link(
                    number,
                    Some(&format!("2026-12-01T{number:02}:00:00Z")),
                    "agent",
                )
            })
            .chain([link(12, Some("2026-12-01T23:00:00Z"), "stack-dismissed")])
            .collect();
        let thread = thread(json!({"pullRequests": links}));
        let list = pull_requests(&thread.pull_requests);
        assert_eq!(numbers(&list), [11, 10, 9, 8, 7, 6, 5, 4]);
        assert_eq!(list.more, 3);
    }

    #[test]
    fn exactly_eight_pull_requests_count_none_more() {
        let links: Vec<Value> = (1..=8).map(|number| link(number, None, "agent")).collect();
        let thread = thread(json!({"pullRequests": links}));
        let list = pull_requests(&thread.pull_requests);
        assert_eq!(list.shown.len(), 8);
        assert_eq!(list.more, 0);
    }

    #[test]
    fn the_branch_warns_only_for_a_thread_in_the_projects_folder_on_another_branch() {
        let local = thread(json!({"branch": "feat/a"}));
        assert!(branch_mismatch(&local, Some("main")));
        assert!(!branch_mismatch(&local, Some("feat/a")));
        // The folder's branch is not known yet, or HEAD is detached.
        assert!(!branch_mismatch(&local, None));
        let worktree = thread(json!({"branch": "feat/a", "worktreePath": "/w/feat-a"}));
        assert!(!branch_mismatch(&worktree, Some("main")));
        let no_branch = thread(json!({}));
        assert!(!branch_mismatch(&no_branch, Some("main")));
    }

    #[test]
    fn a_worktree_shows_as_its_folders_name() {
        assert_eq!(
            worktree_name("/Users/me/.t3/worktrees/tern/feat-a/"),
            Some("feat-a")
        );
        assert_eq!(worktree_name("C:\\w\\feat-b"), Some("feat-b"));
        assert_eq!(worktree_name("  "), None);
    }

    #[test]
    fn earlier_agents_leave_out_the_one_running_now_and_name_the_rest() {
        let providers = [
            provider("codex", "codex", "Codex", true),
            provider("claude", "claudeAgent", "Claude", true),
        ];
        let thread = thread(json!({
            "providerInstanceId": "claude",
            "providerInstanceHistory": ["codex", "gone", "claude"],
        }));
        assert_eq!(handed_off_from(&thread, &providers), ["Codex", "gone"]);
    }

    #[test]
    fn the_instance_shows_beside_the_model_when_another_shares_its_driver() {
        let work = provider("claude-work", "claudeAgent", "Claude Work", true);
        let home = provider("claude-home", "claudeAgent", "Claude Home", true);
        let off = provider("claude-off", "claudeAgent", "Claude Off", false);
        let codex = provider("codex", "codex", "Codex", true);
        assert!(names_instance(&work, &[work.clone(), home, codex.clone()]));
        assert!(!names_instance(&work, &[work.clone(), off, codex]));
    }

    #[test]
    fn a_failure_reads_as_a_usage_limit_or_an_error() {
        let limited = thread(json!({
            "status": "failed", "lastError": "Limit", "lastErrorClass": "usage_limit",
        }));
        assert_eq!(failure(&limited), Some(Failure::UsageLimit));
        let failed = thread(json!({"status": "failed", "lastError": "Crashed"}));
        assert_eq!(failure(&failed), Some(Failure::Error));
        assert_eq!(failure(&thread(json!({}))), None);
    }
}
