//! One `/ws` socket in own mode: Effect RPC messages answered in Rust, with
//! no upstream behind them.
//!
//! As upstream's RPC server does, a stream sends each chunk and waits for
//! the client's `Ack` before the next, sending what queued meanwhile as one
//! chunk; an `Interrupt` ends a call with an interrupt exit; and a method it
//! does not have ends with the defect `Unknown request tag: <tag>`.
//!
//! The socket belongs to the session that opened it, and closes when that session is revoked
//! or expires, as upstream's `awaitInvalidation` closes it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::AbortHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::{Outcome, Own, config, reads, scopes, shell, threads};
use crate::auth::Verified;
use crate::envelope::{self, RequestKey};
use crate::shadow::shell::stream;

const QUEUE: usize = 64;
const DRAIN: Duration = Duration::from_secs(5);

/// A call still running.
struct Call {
    task: AbortHandle,
    /// Where a stream learns of the client's acks.
    acks: Option<mpsc::UnboundedSender<()>>,
}

struct Socket {
    own: Arc<Own>,
    /// The scopes of the session that opened the socket, as upstream captures them at the
    /// upgrade.
    scopes: Vec<String>,
    out: mpsc::Sender<Message>,
    /// A call leaves this map in the same critical section that sends its
    /// exit, so an `Interrupt` finds it here or finds it already ended.
    calls: Mutex<HashMap<RequestKey, Call>>,
}

impl Socket {
    async fn send(&self, text: String) {
        let _ = self.out.send(Message::text(text)).await;
    }

    /// Ends call `id` with `outcome`, unless it was interrupted first.
    async fn finish(&self, id: &RequestKey, outcome: Outcome) {
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_none() {
            return;
        }
        let exit = match &outcome {
            Ok(value) => envelope::success_exit(id, value),
            Err(error) => envelope::failure_exit(id, error),
        };
        self.send(exit).await;
    }

    /// Ends call `id` with a defect, unless it was interrupted first.
    async fn finish_defect(&self, id: &RequestKey, defect: &str) {
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_none() {
            return;
        }
        self.send(envelope::defect_exit(id, defect)).await;
    }
}

pub async fn serve<S>(socket: WebSocketStream<S>, own: Arc<Own>, verified: Verified)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Verified {
        session_id: session,
        scopes,
    } = verified;
    let access = own.access.clone();
    {
        let (access, session) = (access.clone(), session.clone());
        let _ = tokio::task::spawn_blocking(move || {
            access.mark_connected(&session, jiff::Timestamp::now().as_millisecond());
        })
        .await;
    }
    let invalidated = access.clone().invalidated(session.clone());
    tokio::pin!(invalidated);
    let (mut sink, mut stream) = socket.split();
    let (out, mut queue) = mpsc::channel::<Message>(QUEUE);
    let mut writer = tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            if sink.send(message).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });
    let socket = Arc::new(Socket {
        own,
        scopes,
        out,
        calls: Mutex::default(),
    });
    loop {
        let message = tokio::select! {
            message = stream.next() => message,
            () = &mut invalidated => {
                tracing::debug!(%session, "the session ended; closing its socket");
                break;
            }
        };
        let Some(Ok(message)) = message else { break };
        match message {
            Message::Text(text) => {
                for message in envelope::read_frame(&text).unwrap_or_default() {
                    receive(&socket, &message).await;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    access.mark_disconnected(&session);
    for (_, call) in socket.calls.lock().await.drain() {
        call.task.abort();
    }
    drop(socket);
    if tokio::time::timeout(DRAIN, &mut writer).await.is_err() {
        writer.abort();
    }
}

async fn receive(socket: &Arc<Socket>, message: &envelope::Message<'_>) {
    if message.is("Ping") {
        socket.send(envelope::PONG.to_owned()).await;
        return;
    }
    let Some(id) = &message.id else { return };
    if message.is("Ack") {
        if let Some(acks) = socket
            .calls
            .lock()
            .await
            .get(id)
            .and_then(|call| call.acks.as_ref())
        {
            let _ = acks.send(());
        }
        return;
    }
    if message.is("Interrupt") {
        let mut calls = socket.calls.lock().await;
        if let Some(call) = calls.remove(id) {
            call.task.abort();
            socket.send(envelope::interrupt_exit(id)).await;
        }
        return;
    }
    if !message.is("Request") {
        return;
    }
    let tag = message.method.as_deref().unwrap_or_default();
    let payload: Option<Box<RawValue>> = message.payload.map(ToOwned::to_owned);
    let decoded: Option<Value> = payload
        .as_ref()
        .filter(|_| scopes::reads_payload(tag))
        .and_then(|payload| serde_json::from_str(payload.get()).ok());
    if let Some(scope) = scopes::missing(tag, decoded.as_ref(), &socket.scopes) {
        socket
            .send(envelope::failure_exit(id, &scopes::refusal(&scope)))
            .await;
        return;
    }
    match tag {
        "server.probe" => {
            let answer = crate::local::probe(Timestamp::now());
            socket.send(envelope::success_exit(id, &answer)).await;
        }
        "server.updateSettings" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                let settings = &socket.own.settings;
                let outcome = settings
                    .update(&input)
                    .await
                    .map(|updated| settings.for_client(&updated));
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "projects.mutate" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                let outcome = socket.own.projects.mutate(&input).await;
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "orchestration.dispatchCommand" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                match socket.own.threads.dispatch(&input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "orchestration.launchThread" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                match socket.own.threads.launch(&input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "attachments.createUploadUrl" | "assets.createUrl" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let assets = socket.own.assets.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    if method == "assets.createUrl" {
                        assets.create_url(input.as_ref())
                    } else {
                        assets.create_upload_url(input.as_ref())
                    }
                })
                .await;
                match answer {
                    Ok(Ok(value)) => socket.finish(&id, Ok(value)).await,
                    Ok(Err(crate::own::assets::Failure::Error(error))) => {
                        socket.finish(&id, Err(error)).await;
                    }
                    Ok(Err(crate::own::assets::Failure::Defect(defect))) => {
                        socket.finish_defect(&id, &defect).await;
                    }
                    Err(_) => {}
                }
            })
            .await;
        }
        "orchestration.getTurnItem"
        | "orchestration.getArchivedShellSnapshot"
        | "orchestration.searchThreads" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let shell = socket.own.shell.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    let input = input.as_ref();
                    match method.as_str() {
                        "orchestration.getTurnItem" => shell.turn_item(input),
                        "orchestration.getArchivedShellSnapshot" => shell.archived(input),
                        _ => {
                            let now = Timestamp::now().as_millisecond() as f64;
                            shell.search(input, now)
                        }
                    }
                })
                .await;
                match answer {
                    Ok(threads::Answer::Exit(outcome)) => socket.finish(&id, outcome).await,
                    Ok(threads::Answer::Defect(defect)) => socket.finish_defect(&id, &defect).await,
                    Err(_) => {}
                }
            })
            .await;
        }
        "vcs.listRefs" | "vcs.refreshStatus" | "vcs.switchRef" | "vcs.createRef" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let vcs = socket.own.vcs.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    let input = input.as_ref();
                    match method.as_str() {
                        "vcs.listRefs" => vcs.list_refs(input),
                        "vcs.refreshStatus" => vcs.refresh_status(input),
                        "vcs.switchRef" => vcs.switch_ref(input),
                        _ => vcs.create_ref(input),
                    }
                })
                .await;
                match answer {
                    Ok(threads::Answer::Exit(outcome)) => socket.finish(&id, outcome).await,
                    Ok(threads::Answer::Defect(defect)) => socket.finish_defect(&id, &defect).await,
                    Err(_) => {}
                }
            })
            .await;
        }
        "orchestration.getTurnDiff" | "orchestration.getFullThreadDiff" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let own = socket.own.clone();
                match own.turns.turn_diff(&own.legacy, &method, input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "pullRequests.checks" | "git.resolvePullRequest" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let vcs = socket.own.vcs.clone();
                let answer = if method == "pullRequests.checks" {
                    vcs.checks(input).await
                } else {
                    vcs.resolve_pull_request(input).await
                };
                match answer {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "orchestration.subscribeShell" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            match shell::refused_stream(input.as_ref()) {
                Some(threads::Answer::Exit(outcome)) => {
                    let exit = match &outcome {
                        Ok(value) => envelope::success_exit(id, value),
                        Err(error) => envelope::failure_exit(id, error),
                    };
                    socket.send(exit).await;
                    return;
                }
                Some(threads::Answer::Defect(defect)) => {
                    socket.send(envelope::defect_exit(id, &defect)).await;
                    return;
                }
                None => {}
            }
            let input = input.expect("a stream the payload allows has a payload");
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    let db = socket.own.db.clone();
                    let enrichment = socket.own.shell.enrichment.clone();
                    let link = ShellLink { socket, id };
                    let acks = acks.expect("a stream has acks");
                    stream::run(link, acks, db, enrichment, input).await;
                },
            )
            .await;
        }
        "orchestration.subscribeThread" => {
            let input = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .as_ref()
                .and_then(reads::SubscribeInput::read);
            let Some(input) = input else {
                let defect = "orchestration.subscribeThread payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_thread(&socket, &id, input, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        "orchestration.subscribeCommandOutput" => {
            let input = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .and_then(|input| {
                    let id = |key: &str| {
                        let id = input.get(key)?.as_str()?;
                        let trimmed = crate::shadow::schema::js_trim(id);
                        (!trimmed.is_empty() && trimmed.len() == id.len()).then(|| id.to_owned())
                    };
                    Some((id("threadId")?, id("itemId")?))
                });
            let Some((thread_id, item_id)) = input else {
                let defect =
                    "orchestration.subscribeCommandOutput payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    let acks = acks.expect("a stream has acks");
                    stream_command_output(&socket, &id, &thread_id, &item_id, acks).await;
                },
            )
            .await;
        }
        "orchestration.subscribePromptSuggestion" => {
            let thread_id = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .and_then(|input| {
                    let id = input.get("threadId")?.as_str()?;
                    let trimmed = crate::shadow::schema::js_trim(id);
                    (!trimmed.is_empty() && trimmed.len() == id.len()).then(|| id.to_owned())
                });
            let Some(thread_id) = thread_id else {
                let defect =
                    "orchestration.subscribePromptSuggestion payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_suggestion(&socket, &id, &thread_id, acks.expect("a stream has acks"))
                        .await;
                },
            )
            .await;
        }
        "subscribeServerConfig" => {
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_config(&socket, &id, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        other => {
            let defect = format!("Unknown request tag: {other}");
            socket.send(envelope::defect_exit(id, &defect)).await;
        }
    }
}

type Acks = (mpsc::UnboundedSender<()>, mpsc::UnboundedReceiver<()>);

/// A shell stream's way to the client. With no upstream to hand it to, own mode ends the call
/// with upstream's error for the reason (`shell::stream_end`).
struct ShellLink {
    socket: Arc<Socket>,
    id: RequestKey,
}

impl stream::Link for ShellLink {
    async fn chunk(&self, values: Vec<Value>) {
        self.socket.send(envelope::chunk(&self.id, &values)).await;
    }

    async fn finish(&self) {
        self.socket.finish(&self.id, Ok(Value::Null)).await;
    }

    async fn hand_off(&self, why: stream::Handoff, payload: Option<Value>) {
        tracing::debug!(?why, id = %self.id, "shell stream ended");
        match shell::stream_end(why, payload.is_some()) {
            threads::Answer::Exit(outcome) => self.socket.finish(&self.id, outcome).await,
            threads::Answer::Defect(defect) => self.socket.finish_defect(&self.id, &defect).await,
        }
    }

    fn hands_off_missed_lookups(&self) -> bool {
        false
    }
}

async fn start<F, Fut>(socket: &Arc<Socket>, id: &RequestKey, acks: Option<Acks>, run: F)
where
    F: FnOnce(Arc<Socket>, RequestKey, Option<mpsc::UnboundedReceiver<()>>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = match acks {
        Some((sender, receiver)) => (Some(sender), Some(receiver)),
        None => (None, None),
    };
    let mut calls = socket.calls.lock().await;
    let task = tokio::spawn(run(socket.clone(), id.clone(), receiver));
    calls.insert(
        id.clone(),
        Call {
            task: task.abort_handle(),
            acks: sender,
        },
    );
}

/// The config snapshot, then each settings change, until interrupted.
async fn stream_config(socket: &Socket, id: &RequestKey, mut acks: mpsc::UnboundedReceiver<()>) {
    // Subscribed before the snapshot is read, so no change falls between.
    let mut changes = socket.own.settings.subscribe();
    socket
        .send(envelope::chunk(id, &[config::snapshot(&socket.own)]))
        .await;
    loop {
        if acks.recv().await.is_none() {
            return;
        }
        let Some(first) = next_change(&socket.own, &mut changes).await else {
            return;
        };
        let settings = &socket.own.settings;
        let mut values = vec![config::settings_updated(settings.for_client(&first))];
        loop {
            match changes.try_recv() {
                Ok(changed) => values.push(config::settings_updated(settings.for_client(&changed))),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    values.push(config::settings_updated(
                        settings.for_client(&settings.current()),
                    ));
                }
                Err(_) => break,
            }
        }
        socket.send(envelope::chunk(id, &values)).await;
    }
}

async fn next_change(own: &Own, changes: &mut broadcast::Receiver<Value>) -> Option<Value> {
    match changes.recv().await {
        Ok(settings) => Some(settings),
        // Only the latest settings matter to a client that fell behind.
        Err(broadcast::error::RecvError::Lagged(_)) => Some(own.settings.current()),
        Err(broadcast::error::RecvError::Closed) => None,
    }
}

/// `orchestration.subscribePromptSuggestion`: the thread's latest predicted next prompt, or
/// `null`, then each different one, one chunk per ack. A suggestion can outlive a deleted
/// thread, so it is sent only while the thread is not deleted.
async fn stream_suggestion(
    socket: &Socket,
    id: &RequestKey,
    thread_id: &str,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let mut suggestions = socket.own.turns.suggestions();
    let mut last: Option<Value> = None;
    loop {
        let current = suggestions
            .borrow_and_update()
            .iter()
            .find(|(thread, _)| thread == thread_id)
            .map(|(_, suggestion)| suggestion.clone())
            .unwrap_or(Value::Null);
        let current = if current.is_null() {
            current
        } else {
            let db = socket.own.db.clone();
            let thread = thread_id.to_owned();
            let live = tokio::task::spawn_blocking(move || {
                db.read::<_, rusqlite::Error>(|connection| {
                    connection
                        .prepare_cached(
                            "SELECT deleted_at IS NULL FROM orchestration_v2_projection_threads \
                             WHERE thread_id = ?1",
                        )?
                        .query_row([&thread], |row| row.get::<_, bool>(0))
                })
            })
            .await;
            if matches!(live, Ok(Ok(true))) {
                current
            } else {
                Value::Null
            }
        };
        if last.as_ref() != Some(&current) {
            socket
                .send(envelope::chunk(id, std::slice::from_ref(&current)))
                .await;
            last = Some(current);
            if acks.recv().await.is_none() {
                return;
            }
        }
        if suggestions.changed().await.is_err() {
            return;
        }
    }
}

/// `orchestration.subscribeCommandOutput`: the command's stored output as a `replace` frame,
/// again whenever it changes, at most every 100 ms, and last once the command settled.
async fn stream_command_output(
    socket: &Socket,
    id: &RequestKey,
    thread_id: &str,
    item_id: &str,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    use crate::own::command_output::{self, FRAME_INTERVAL, Follow};
    let db = socket.own.db.clone();
    // Watched before the first read, so a change after it is not missed.
    let mut changes = db.changes();
    changes.borrow_and_update();
    let read = || {
        let (db, thread, item) = (db.clone(), thread_id.to_owned(), item_id.to_owned());
        async move {
            tokio::task::spawn_blocking(move || command_output::read_item(&db, &thread, &item))
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        }
    };
    let failed = |error: String| {
        command_output::error(thread_id, "Failed to read command output.", Some(error))
    };
    let item = match read().await {
        Ok(item) => item,
        Err(error) => return socket.finish(id, Err(failed(error))).await,
    };
    // Non-command rows would hold output subscriptions open forever.
    let kind = item.as_ref().and_then(|item| item.get("type")?.as_str());
    if kind != Some("command_execution") {
        let error = command_output::error(thread_id, "No such command.", None);
        return socket.finish(id, Err(error)).await;
    }
    let mut follow = Follow::default();
    follow.observe(item.as_ref());
    let mut last_frame: Option<tokio::time::Instant> = None;
    loop {
        if let Some(at) = last_frame
            && at.elapsed() < FRAME_INTERVAL
        {
            tokio::time::sleep(FRAME_INTERVAL - at.elapsed()).await;
        }
        last_frame = Some(tokio::time::Instant::now());
        socket.send(envelope::chunk(id, &[follow.frame()])).await;
        if follow.settled() {
            return socket.finish(id, Ok(Value::Null)).await;
        }
        if acks.recv().await.is_none() {
            return;
        }
        loop {
            if changes.changed().await.is_err() {
                return;
            }
            match read().await {
                Ok(item) if follow.observe(item.as_ref()) => break,
                Ok(_) => {}
                Err(error) => return socket.finish(id, Err(failed(error))).await,
            }
        }
    }
}

/// `orchestration.subscribeThread`: what the subscription opens with, the completion marker,
/// then the thread's events as they commit, one chunk per ack.
async fn stream_thread(
    socket: &Socket,
    id: &RequestKey,
    input: reads::SubscribeInput,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let reads = socket.own.reads.clone();
    let _viewing = reads.viewers.view(&input.thread_id);
    // Watched before the first read, so a commit after it wakes the tail.
    let mut changes = reads.changes();
    changes.borrow_and_update();
    let opening = {
        let reads = reads.clone();
        let input = input.clone();
        tokio::task::spawn_blocking(move || reads.open(&input)).await
    };
    let opening = match opening {
        Ok(Ok(opening)) => opening,
        Ok(Err(error)) => {
            socket.finish(id, Err(error)).await;
            return;
        }
        Err(_) => return,
    };
    let mut cursor = opening.cursor;
    // What is not sent yet, and whether a chunk waits for its ack.
    let mut pending = opening.items;
    let mut in_flight = false;
    // The marker follows the opening items once the client has them.
    let mut marker_due = input.completion_marker && !pending.is_empty();
    if input.completion_marker && pending.is_empty() {
        pending.push(serde_json::json!({ "kind": "synchronized" }));
    }
    loop {
        if !in_flight && !pending.is_empty() {
            socket.send(envelope::chunk(id, &pending)).await;
            pending.clear();
            in_flight = true;
            continue;
        }
        tokio::select! {
            ack = acks.recv(), if in_flight => {
                if ack.is_none() {
                    return;
                }
                in_flight = false;
                if marker_due {
                    marker_due = false;
                    pending.insert(0, serde_json::json!({ "kind": "synchronized" }));
                }
            }
            // Each commit is read as it lands, so only what one commit wrote is coalesced, as
            // upstream coalesces within a short window; unacknowledged items wait in `pending`.
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                changes.borrow_and_update();
                let read = {
                    let reads = reads.clone();
                    let thread_id = input.thread_id.clone();
                    tokio::task::spawn_blocking(move || reads.live(&thread_id, cursor)).await
                };
                match read {
                    Ok(Ok((events, next))) => {
                        cursor = next;
                        pending.extend(events);
                    }
                    Ok(Err(error)) => {
                        socket.finish(id, Err(error)).await;
                        return;
                    }
                    Err(_) => return,
                }
                if let Some(error) = reads::overflow(&input.thread_id, &pending) {
                    socket.finish(id, Err(error)).await;
                    return;
                }
            }
        }
    }
}
