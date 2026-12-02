//! `orchestration.subscribeShell` from upstream's database (`subscribeOrchestrationV2Shell` in
//! `ws.ts`): the snapshot or a resume, the completion marker, then an update per committed
//! event and each enrichment refresh, one chunk at a time as the client acknowledges them.
//!
//! What Rust cannot answer exactly goes upstream. Before the first chunk the request is
//! forwarded as it came. After it, Rust hands the call over as a resume from the last event
//! its sent items cover (`afterSequence`), which is what a client that reconnects asks: upstream
//! replays the rest, or sends a snapshot when it cannot.
//!
//! The stream reads a [`Feed`]: the proxy's store of upstream's file, or own mode's database,
//! whose [`Link`] has no upstream and ends the call with upstream's error for the reason.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{broadcast, mpsc};

use super::events::{self, Aggregate, Event};
use super::items::{self, Buffer, Dedupe, ProjectShell, Skip};
use super::project::{self, Project};
use super::rows::{self, Filter, Location};
use super::thread::Unported;
use crate::shadow::enrich::{Available, Change, Enrichment};
use crate::store::{ReadError, Snapshot, Source, Status, Store};

/// `SHELL_RESUME_MAX_GAP`.
const RESUME_MAX_GAP: i64 = 1_000;
/// `SHELL_REPLAY_PAYLOAD_BUDGET_BYTES`.
const REPLAY_PAYLOAD_BUDGET: i64 = 8 * 1024 * 1024;
/// `Stream.groupedWithin(64, Duration.millis(25))` over enrichment changes.
const REFRESH_GROUP: usize = 64;
const REFRESH_WINDOW: Duration = Duration::from_millis(25);

/// `OrchestrationV2SubscribeShellInput`, as far as Rust answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub after_sequence: Option<i64>,
    pub http_snapshot_fallback: bool,
    pub known_project_identities: Option<String>,
    pub request_completion_marker: bool,
}

impl Input {
    /// `None` for a payload upstream refuses, and for the trims Rust does not port
    /// (`omitIdleSubagents`, `omitOlderSettled`), which go upstream.
    pub fn read(payload: &Value) -> Option<Self> {
        let object = payload.as_object()?;
        let after_sequence = match object.get("afterSequence") {
            None => None,
            // `NonNegativeInt`: a safe integer, zero or more.
            Some(value) => Some(
                value
                    .as_i64()
                    .filter(|n| (0..=9_007_199_254_740_991).contains(n))?,
            ),
        };
        let http_snapshot_fallback = match object.get("httpSnapshotFallback") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => return None,
        };
        let known_project_identities = match object.get("knownProjectIdentities") {
            None => None,
            Some(Value::String(known)) => Some(known.clone()),
            Some(_) => return None,
        };
        let request_completion_marker = match object.get("requestCompletionMarker") {
            None => false,
            Some(Value::Bool(marker)) => *marker,
            Some(_) => return None,
        };
        for trim in ["omitIdleSubagents", "omitOlderSettled"] {
            match object.get(trim) {
                None | Some(Value::Bool(false)) => {}
                Some(_) => return None,
            }
        }
        Some(Self {
            after_sequence,
            http_snapshot_fallback,
            known_project_identities,
            request_completion_marker,
        })
    }
}

/// Why upstream takes the call.
#[derive(Debug)]
pub enum Handoff {
    /// A payload Rust does not read: one upstream refuses, or a trim Rust does not port.
    Input,
    /// A row needs a feature Rust does not port.
    Row(Unported),
    /// An identity upstream's source control providers could refine.
    Enrichment,
    /// The store closed, or the file changed under it.
    Store,
    /// The client fell further behind than upstream's live budget allows.
    Overflow,
}

impl From<Unported> for Handoff {
    fn from(why: Unported) -> Self {
        Self::Row(why)
    }
}

impl From<ReadError> for Handoff {
    fn from(_: ReadError) -> Self {
        Self::Store
    }
}

type Read<T> = Result<T, Handoff>;

/// What the stream reads and follows.
pub trait Feed: Source + Clone {
    type Commits: Commits;

    /// Commits from now on.
    fn commits(&self) -> Self::Commits;
}

/// Learns of commits.
pub trait Commits: Send + 'static {
    /// Waits for the next commit: `false` once the feed stops reading.
    fn next(&mut self) -> impl Future<Output = bool> + Send;
}

impl Feed for Store {
    type Commits = tokio::sync::watch::Receiver<Status>;

    fn commits(&self) -> Self::Commits {
        self.changes()
    }
}

impl Commits for tokio::sync::watch::Receiver<Status> {
    async fn next(&mut self) -> bool {
        self.changed().await.is_ok() && matches!(*self.borrow_and_update(), Status::Open { .. })
    }
}

/// How the stream begins.
#[derive(Debug)]
pub enum Start {
    /// The chunks to send before the live tail, which follows events after `cursor`.
    Items {
        chunks: Vec<Vec<Value>>,
        cursor: i64,
        subagents: HashSet<String>,
    },
    /// The resume cannot be replayed and the client asked for `snapshot-required`; the stream
    /// ends after it.
    Required,
}

/// Reads how the stream begins, in one transaction.
pub fn start(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    input: &Input,
) -> rusqlite::Result<Read<Start>> {
    let marker = || {
        input
            .request_completion_marker
            .then(|| vec![items::synchronized()])
    };
    if let Some(after) = input.after_sequence {
        let high = rows::application_sequence(snapshot)?;
        if can_resume(snapshot, after, high)? {
            return resume(snapshot, enrichment, input, after, high, marker());
        }
        if input.http_snapshot_fallback {
            return Ok(Ok(Start::Required));
        }
    }
    let threads = match super::threads(
        snapshot,
        &Filter {
            thread_id: None,
            location: Location::Active,
            thread_ids: None,
            include_deleted: false,
        },
    )? {
        Ok(threads) => threads.threads,
        Err(why) => return Ok(Err(why.into())),
    };
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    let sequence = rows::application_sequence(snapshot)?;
    let (shells, resolved) = match enrich(enrichment, &projects) {
        Ok(enriched) => enriched,
        Err(why) => return Ok(Err(why)),
    };
    let subagents = items::subagents(&threads);
    let mut chunks = vec![items::initial(sequence, threads, &shells, &resolved)];
    chunks.extend(marker());
    Ok(Ok(Start::Items {
        chunks,
        cursor: sequence,
        subagents,
    }))
}

/// `canResumeShellFrom`.
fn can_resume(snapshot: &Snapshot<'_>, after: i64, high: i64) -> rusqlite::Result<bool> {
    if after == high {
        return Ok(true);
    }
    let gap = high - after;
    if !(0..=RESUME_MAX_GAP).contains(&gap) {
        return Ok(false);
    }
    if after < events::pruned_through(snapshot)? {
        return Ok(false);
    }
    Ok(events::replay_payload_bytes(snapshot, after, high)? <= REPLAY_PAYLOAD_BUDGET)
}

/// A resume: the marked projects snapshot, the replayed updates, then the marker.
fn resume(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    input: &Input,
    after: i64,
    high: i64,
    marker: Option<Vec<Value>>,
) -> rusqlite::Result<Read<Start>> {
    let mut subagents: HashSet<String> = events::active_subagents(snapshot)?.into_iter().collect();
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    let (shells, resolved) = match enrich(enrichment, &projects) {
        Ok(enriched) => enriched,
        Err(why) => return Ok(Err(why)),
    };
    let mut chunks = Vec::new();
    let initial = items::resumed(
        high,
        &shells,
        &resolved,
        input.known_project_identities.as_deref(),
    );
    if !initial.is_empty() {
        chunks.push(initial);
    }
    // The replay skips unchanged shells on its own, as its own `toShellStream` does.
    let mut skip = Skip::default();
    let mut cursor = after;
    while cursor < high {
        let page = events::read(snapshot, cursor, high)?;
        let Some(last) = page.last() else { break };
        cursor = last.sequence;
        let kept: Vec<Event> = page
            .into_iter()
            .filter(|event| items::publish(event, &mut subagents))
            .collect();
        match group(snapshot, enrichment, &kept)? {
            Ok(items) => {
                let now = Instant::now();
                let items: Vec<Value> = items
                    .into_iter()
                    .filter(|item| skip.keep(item, now))
                    .collect();
                if !items.is_empty() {
                    chunks.push(items);
                }
            }
            Err(why) => return Ok(Err(why)),
        }
    }
    chunks.extend(marker);
    Ok(Ok(Start::Items {
        chunks,
        cursor: high,
        subagents,
    }))
}

/// `enrichProjectShells`: each project with its identity, and the roots a lookup resolved.
fn enrich(enrichment: &Enrichment, projects: &[Project]) -> Read<(Vec<ProjectShell>, Vec<String>)> {
    // Every root is asked for before any answer decides the read, as upstream asks for each.
    let available: Vec<Available> = projects
        .iter()
        .map(|project| enrichment.get_available(&project.workspace_root))
        .collect();
    let mut shells = Vec::with_capacity(projects.len());
    let mut resolved = Vec::new();
    for (project, available) in projects.iter().zip(available) {
        let Available::Known {
            identity,
            resolved: found,
        } = available
        else {
            return Err(Handoff::Enrichment);
        };
        if found {
            resolved.push(project.workspace_root.clone());
        }
        shells.push(ProjectShell {
            workspace_root: project.workspace_root.clone(),
            shell: project.shell(&identity),
        });
    }
    Ok((shells, resolved))
}

/// `projectShellItems`: the items of one group of events, each aggregate read once.
pub fn group(
    snapshot: &Snapshot<'_>,
    enrichment: &Enrichment,
    events: &[Event],
) -> rusqlite::Result<Read<Vec<Value>>> {
    let coalesced = items::coalesce(events);
    let thread_ids: Vec<String> = coalesced
        .iter()
        .filter_map(|event| match &event.aggregate {
            Aggregate::Thread(id) => Some(id.clone()),
            Aggregate::Project(_) => None,
        })
        .collect();
    let mut shells: HashMap<String, Value> = HashMap::new();
    if !thread_ids.is_empty() {
        let threads = match super::threads(
            snapshot,
            &Filter {
                thread_id: None,
                location: Location::Any,
                thread_ids: Some(&thread_ids),
                include_deleted: false,
            },
        )? {
            Ok(threads) => threads,
            Err(why) => return Ok(Err(why.into())),
        };
        for shell in threads.threads.into_iter().chain(threads.archived_threads) {
            if let Some(id) = shell["id"].as_str() {
                shells.insert(id.to_owned(), shell);
            }
        }
    }
    let mut out = Vec::with_capacity(coalesced.len());
    for event in coalesced {
        let item = match &event.aggregate {
            Aggregate::Thread(id) => items::thread_item(event.sequence, id, shells.remove(id)),
            Aggregate::Project(id) if event.event_type == "project.deleted" => {
                items::project_removed(event.sequence, id)
            }
            Aggregate::Project(id) => match project::row(snapshot, id)? {
                None => items::project_removed(event.sequence, id),
                Some(row) => {
                    let project = match project::project(&row) {
                        Ok(project) => project,
                        Err(why) => return Ok(Err(why.into())),
                    };
                    match enrichment.get_available(&project.workspace_root) {
                        Available::Known { identity, .. } => {
                            items::project_updated(event.sequence, project.shell(&identity))
                        }
                        Available::Unsure => return Ok(Err(Handoff::Enrichment)),
                    }
                }
            },
        };
        out.push(item);
    }
    Ok(Ok(out))
}

/// The enrichment refresh for a group of finished lookups.
pub fn refresh(snapshot: &Snapshot<'_>, changes: &[Change]) -> rusqlite::Result<Read<Value>> {
    let mut identities: HashMap<&str, &Value> = HashMap::new();
    for change in changes {
        match &change.identity {
            Available::Known { identity, .. } => {
                identities.insert(&change.workspace_root, identity);
            }
            Available::Unsure => return Ok(Err(Handoff::Enrichment)),
        }
    }
    let sequence = rows::application_sequence(snapshot)?;
    let projects = match super::projects(snapshot)? {
        Ok(projects) => projects,
        Err(why) => return Ok(Err(why.into())),
    };
    let changed: Vec<ProjectShell> = projects
        .iter()
        .filter_map(|project| {
            identities
                .get(project.workspace_root.as_str())
                .map(|identity| ProjectShell {
                    workspace_root: project.workspace_root.clone(),
                    shell: project.shell(identity),
                })
        })
        .collect();
    let roots: Vec<String> = changes
        .iter()
        .map(|change| change.workspace_root.clone())
        .collect();
    Ok(Ok(items::refresh(sequence, &changed, &roots)))
}

/// What the live tail keeps between reads.
pub struct Follow {
    /// The last event read.
    pub cursor: i64,
    pub subagents: HashSet<String>,
    skip: Skip,
}

impl Follow {
    pub fn new(cursor: i64, subagents: HashSet<String>) -> Self {
        Self {
            cursor,
            subagents,
            skip: Skip::default(),
        }
    }

    /// The items of the next page of events, and whether a full page leaves more to read.
    pub fn next(
        &mut self,
        snapshot: &Snapshot<'_>,
        enrichment: &Enrichment,
    ) -> rusqlite::Result<Read<(Vec<Value>, bool)>> {
        let page = events::read(snapshot, self.cursor, i64::MAX)?;
        let Some(last) = page.last() else {
            return Ok(Ok((Vec::new(), false)));
        };
        let cursor = last.sequence;
        let more = page.len() == events::PAGE;
        let kept: Vec<Event> = page
            .into_iter()
            .filter(|event| items::publish(event, &mut self.subagents))
            .collect();
        let items = match group(snapshot, enrichment, &kept)? {
            Ok(items) => items,
            Err(why) => return Ok(Err(why)),
        };
        self.cursor = cursor;
        let now = Instant::now();
        let items = items
            .into_iter()
            .filter(|item| self.skip.keep(item, now))
            .collect();
        Ok(Ok((items, more)))
    }
}

/// Where the stream's messages go: the client, or upstream once Rust hands the call over.
pub trait Link: Send + Sync + 'static {
    /// Sends a chunk of items to the client.
    fn chunk(&self, values: Vec<Value>) -> impl Future<Output = ()> + Send;
    /// Ends the call with success.
    fn finish(&self) -> impl Future<Output = ()> + Send;
    /// Sends the call upstream for `why`, with `payload` in place of the client's when given,
    /// which it is once a chunk was sent. Rust sends nothing more for it.
    fn hand_off(&self, why: Handoff, payload: Option<Value>) -> impl Future<Output = ()> + Send;
    /// Whether enrichment changes the stream missed end Rust's part of it. Upstream's own
    /// subscription drops them unseen; the proxy hands over so upstream sends what it has.
    fn hands_off_missed_lookups(&self) -> bool {
        true
    }
}

/// Runs the stream until the client interrupts it, the socket closes, or upstream takes it.
pub async fn run<F: Feed>(
    link: impl Link,
    mut acks: mpsc::UnboundedReceiver<()>,
    store: F,
    enrichment: Enrichment,
    payload: Value,
) {
    let Some(input) = Input::read(&payload) else {
        return link.hand_off(Handoff::Input, None).await;
    };
    // Subscribed before the snapshot is read, so no lookup that finishes meanwhile is missed.
    let mut changes = enrichment.changes();
    let mut commits = store.commits();
    let begun = {
        let (store, enrichment, input) = (store.clone(), enrichment.clone(), input.clone());
        tokio::task::spawn_blocking(move || {
            match store.view(|snapshot| start(snapshot, &enrichment, &input)) {
                Ok(read) => read,
                Err(error) => Err(error.into()),
            }
        })
        .await
    };
    let (chunks, cursor, subagents) = match begun {
        Ok(Ok(Start::Items {
            chunks,
            cursor,
            subagents,
        })) => (chunks, cursor, subagents),
        Ok(Ok(Start::Required)) => {
            link.chunk(vec![items::snapshot_required()]).await;
            if acks.recv().await.is_some() {
                link.finish().await;
            }
            return;
        }
        Ok(Err(why)) => {
            tracing::debug!(?why, "shell stream forwarded");
            return link.hand_off(why, None).await;
        }
        Err(_) => return link.hand_off(Handoff::Store, None).await,
    };

    let mut dedupe = Dedupe::default();
    let mut send = async |values: Vec<Value>, link: &_| -> bool {
        let values: Vec<Value> = values
            .into_iter()
            .filter(|item| dedupe.keep(item))
            .collect();
        if values.is_empty() {
            return false;
        }
        Link::chunk(link, values).await;
        true
    };
    for chunk in chunks {
        if send(chunk, &link).await && acks.recv().await.is_none() {
            return;
        }
    }

    let mut follow = Some(Follow::new(cursor, subagents));
    let mut buffer = Buffer::default();
    let mut refreshes: Vec<Value> = Vec::new();
    // Every event through here is in a chunk the client has.
    let mut delivered = cursor;
    let mut awaiting = false;
    let mut stop: Option<Handoff> = None;
    let mut catch_up = true;
    loop {
        if !awaiting {
            if let Some(why) = stop.take() {
                tracing::debug!(?why, after = delivered, "shell stream handed upstream");
                return link
                    .hand_off(why, Some(resume_payload(&payload, delivered)))
                    .await;
            }
            if !buffer.is_empty() {
                delivered = follow.as_ref().map_or(delivered, |follow| follow.cursor);
                awaiting = send(buffer.take(), &link).await;
                continue;
            }
            if !refreshes.is_empty() {
                awaiting = send(std::mem::take(&mut refreshes), &link).await;
                continue;
            }
        }
        if catch_up && stop.is_none() {
            // Read until caught up, a page at a time so no read transaction runs long.
            let mut current = follow.take().expect("the tail is kept between reads");
            let (store, enrichment) = (store.clone(), enrichment.clone());
            let (current, read) = tokio::task::spawn_blocking(move || {
                let read = store.view(|snapshot| current.next(snapshot, &enrichment));
                (current, read)
            })
            .await
            .expect("the read does not panic");
            follow = Some(current);
            match read {
                Ok(Ok((items, more))) => {
                    catch_up = more;
                    for item in items {
                        if buffer.push(item).is_err() {
                            stop = Some(Handoff::Overflow);
                            break;
                        }
                    }
                }
                Ok(Err(why)) => stop = Some(why),
                Err(error) => stop = Some(error.into()),
            }
            if stop.is_some() {
                buffer = Buffer::default();
            }
            continue;
        }
        tokio::select! {
            ack = acks.recv(), if awaiting => {
                if ack.is_none() {
                    return;
                }
                awaiting = false;
                buffer.acknowledged();
            }
            open = commits.next(), if stop.is_none() => {
                if open {
                    catch_up = true;
                } else {
                    stop = Some(Handoff::Store);
                    buffer = Buffer::default();
                }
            }
            change = changes.recv(), if stop.is_none() => {
                let mut group = match change {
                    Ok(change) => vec![change],
                    // Missed lookups: upstream's resume sends the identities it has.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if link.hands_off_missed_lookups() {
                            stop = Some(Handoff::Enrichment);
                            buffer = Buffer::default();
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let window = tokio::time::sleep(REFRESH_WINDOW);
                tokio::pin!(window);
                while group.len() < REFRESH_GROUP {
                    tokio::select! {
                        () = &mut window => break,
                        next = changes.recv() => match next {
                            Ok(change) => group.push(change),
                            Err(_) => break,
                        },
                    }
                }
                let store = store.clone();
                let read = tokio::task::spawn_blocking(move || {
                    store.view(|snapshot| refresh(snapshot, &group))
                })
                .await
                .expect("the read does not panic");
                match read {
                    Ok(Ok(item)) => refreshes.push(item),
                    Ok(Err(why)) => stop = Some(why),
                    Err(error) => stop = Some(error.into()),
                }
                if stop.is_some() {
                    buffer = Buffer::default();
                }
            }
        }
    }
}

/// The client's request as a resume from `after`. The marker was sent already, and the
/// identities the client named belonged to the stream's start.
fn resume_payload(payload: &Value, after: i64) -> Value {
    let mut payload = payload.clone();
    if let Some(object) = payload.as_object_mut() {
        object.insert("afterSequence".to_owned(), Value::from(after));
        object.remove("requestCompletionMarker");
        object.remove("knownProjectIdentities");
    }
    payload
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rust_answers_the_inputs_it_ports_and_forwards_the_rest() {
        let read = |payload: Value| Input::read(&payload);
        assert_eq!(
            read(json!({ "requestCompletionMarker": true })),
            Some(Input {
                after_sequence: None,
                http_snapshot_fallback: false,
                known_project_identities: None,
                request_completion_marker: true,
            })
        );
        assert_eq!(
            read(json!({
                "afterSequence": 4,
                "httpSnapshotFallback": true,
                "knownProjectIdentities": "x",
                "omitIdleSubagents": false,
            })),
            Some(Input {
                after_sequence: Some(4),
                http_snapshot_fallback: true,
                known_project_identities: Some("x".to_owned()),
                request_completion_marker: false,
            })
        );
        for refused in [
            json!(null),
            json!([]),
            json!({ "afterSequence": -1 }),
            json!({ "afterSequence": 1.5 }),
            json!({ "httpSnapshotFallback": false }),
            json!({ "requestCompletionMarker": "yes" }),
            json!({ "knownProjectIdentities": 1 }),
            json!({ "omitIdleSubagents": true }),
            json!({ "omitOlderSettled": true }),
        ] {
            assert_eq!(read(refused.clone()), None, "{refused}");
        }
    }

    #[test]
    fn a_handoff_resumes_from_the_last_delivered_event() {
        let payload = json!({
            "requestCompletionMarker": true,
            "knownProjectIdentities": "x",
            "httpSnapshotFallback": true,
            "afterSequence": 3,
        });
        assert_eq!(
            resume_payload(&payload, 41),
            json!({ "httpSnapshotFallback": true, "afterSequence": 41 })
        );
    }
}
