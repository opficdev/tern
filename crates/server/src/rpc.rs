//! The `/ws` session: relays Effect RPC messages between one client socket
//! and its upstream socket, answers the methods `routes` sends to Rust, and
//! logs each call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{OnceCell, mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::auth::{self, Failure, Undecided};
use crate::envelope::{self, RequestKey};
use crate::local::{self, Answer, Handler, UpstreamLink};
use crate::pending::Pending;
use crate::proxy::Upstream;
use crate::reads::Reads;
use crate::routes::{self, Method};
use crate::scopes::{self, Presented, Source};
use crate::shadow::shell::stream;

// Messages waiting for a slow reader on either side. Each direction has its
// own queue, so a reader that falls behind slows only the traffic it reads.
const QUEUE: usize = 64;
// How long a closing socket gets to send what is queued.
const DRAIN: Duration = Duration::from_secs(5);

/// What a `/ws` relay needs besides its two sockets.
pub struct Session {
    pub upstream: Upstream,
    /// What the client presented when it opened the socket.
    pub presented: Presented,
    pub reads: Arc<Reads>,
}

/// A call the proxy has seen start and not yet seen end.
struct Call {
    method: String,
    started: Instant,
}

#[derive(Default)]
struct Calls(Mutex<HashMap<RequestKey, Call>>);

impl Calls {
    fn start(&self, id: RequestKey, method: &str) {
        self.0.lock().expect("calls lock").insert(
            id,
            Call {
                method: method.to_owned(),
                started: Instant::now(),
            },
        );
    }

    fn finish(&self, id: &RequestKey, outcome: &str) {
        if let Some(call) = self.0.lock().expect("calls lock").remove(id) {
            tracing::debug!(
                method = %call.method,
                id = %id,
                route = "upstream",
                outcome,
                elapsed_ms = %crate::millis(call.started),
                "rpc",
            );
        }
    }

    fn log_unfinished(&self) {
        for (id, call) in self.0.lock().expect("calls lock").drain() {
            tracing::debug!(
                method = %call.method,
                id = %id,
                elapsed_ms = %crate::millis(call.started),
                "rpc still open when the socket closed",
            );
        }
    }
}

/// A request Rust is answering.
struct Local {
    task: AbortHandle,
    /// Where a stream learns of the client's acks. A unary call takes none.
    acks: Option<mpsc::UnboundedSender<()>>,
}

/// State both directions of one relay share.
struct Shared {
    session: Session,
    to_client: mpsc::Sender<Message>,
    to_upstream: mpsc::Sender<Message>,
    calls: Calls,
    /// Requests Rust is answering. A request leaves this map in the same
    /// critical section that sends its answer or forwards it, so an
    /// `Interrupt` sees it either here or already gone.
    local: tokio::sync::Mutex<HashMap<RequestKey, Local>>,
    /// Waiting for upstream's next `Pong`.
    pings: Mutex<Vec<oneshot::Sender<()>>>,
    /// The session's scopes, read once when a Rust method is first called.
    scopes: OnceCell<Option<Vec<String>>>,
    /// `projects.writeFile` calls upstream is running, by request, with the
    /// folder each writes in. Upstream rescans a folder's search index
    /// after a write; the index now lives here, so the proxy does.
    writes: Mutex<HashMap<RequestKey, String>>,
    /// Forwarded requests that may write and that upstream has not begun to
    /// answer. Shadow reads wait behind them.
    pending: Pending,
}

impl Shared {
    async fn may_call(&self, method: &Method) -> bool {
        let scopes = self.scopes.get_or_init(|| self.session_scopes()).await;
        scopes
            .as_ref()
            .is_some_and(|scopes| scopes.iter().any(|scope| scope == method.scope))
    }

    /// The scopes of the socket's session: verified in Rust, else as
    /// upstream reports them, else unknown.
    async fn session_scopes(&self) -> Option<Vec<String>> {
        let started = Instant::now();
        let presented = &self.session.presented;
        let verdict = if scopes::VERIFY {
            let (reads, upgrade, at_ms) = (
                self.session.reads.clone(),
                presented.upgrade.clone(),
                presented.at_ms,
            );
            tokio::task::spawn_blocking(move || match reads.store() {
                Some(store) => auth::verify(&upgrade, store, at_ms),
                None => Err(Failure::Undecided(Undecided::Store)),
            })
            .await
            .unwrap_or(Err(Failure::Undecided(Undecided::Store)))
        } else {
            Err(Failure::Undecided(Undecided::Store))
        };
        let why = verdict.as_ref().err().map(|failure| format!("{failure:?}"));
        let (scopes, how) = match scopes::source(verdict, presented.credential.clone()) {
            Source::Verified(verified) => (Some(verified.scopes), "verified"),
            Source::Lookup(credential) => (
                self.session.upstream.session_scopes(&credential).await,
                "upstream",
            ),
            Source::Unknown => (None, "unknown"),
        };
        tracing::debug!(
            how,
            why,
            granted = scopes.is_some(),
            elapsed_ms = %crate::millis(started),
            "session scopes",
        );
        scopes
    }

    fn pong(&self) {
        for waiter in self.pings.lock().expect("pings lock").drain(..) {
            let _ = waiter.send(());
        }
    }

    fn awaits_pong(&self) -> bool {
        !self.pings.lock().expect("pings lock").is_empty()
    }

    fn awaits_write(&self) -> bool {
        !self.writes.lock().expect("writes lock").is_empty()
    }

    /// Remembers a forwarded `projects.writeFile` until upstream ends it.
    fn note_write(&self, id: &RequestKey, payload: Option<&RawValue>) {
        #[derive(serde::Deserialize)]
        struct Write {
            cwd: String,
        }
        if let Some(write) =
            payload.and_then(|payload| serde_json::from_str::<Write>(payload.get()).ok())
        {
            self.writes
                .lock()
                .expect("writes lock")
                .insert(id.clone(), write.cwd);
        }
    }

    /// Rescans the written folder's indexes once a write succeeded.
    fn finish_write(&self, id: &RequestKey, exit: Option<&str>) {
        let cwd = self.writes.lock().expect("writes lock").remove(id);
        if let (Some(cwd), Some("Success")) = (cwd, exit) {
            self.session.reads.refresh(cwd);
        }
    }
}

impl UpstreamLink for Shared {
    async fn ping(&self) -> bool {
        let (sender, pong) = oneshot::channel();
        self.pings.lock().expect("pings lock").push(sender);
        // Clients ignore a `Pong` they did not ask for, so upstream's answer
        // to this one is relayed like any other.
        if self
            .to_upstream
            .send(Message::text(envelope::PING))
            .await
            .is_err()
        {
            return false;
        }
        pong.await.is_ok()
    }
}

/// Relays until either side closes, then closes the other.
pub async fn relay<C, U>(client: WebSocketStream<C>, upstream: WebSocketStream<U>, session: Session)
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    U: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (client_sink, client_stream) = client.split();
    let (upstream_sink, upstream_stream) = upstream.split();
    let (to_client, client_queue) = mpsc::channel(QUEUE);
    let (to_upstream, upstream_queue) = mpsc::channel(QUEUE);
    let mut client_writer = tokio::spawn(write(client_sink, client_queue));
    let mut upstream_writer = tokio::spawn(write(upstream_sink, upstream_queue));
    let shared = Arc::new(Shared {
        session,
        to_client,
        to_upstream,
        calls: Calls::default(),
        local: tokio::sync::Mutex::default(),
        pings: Mutex::default(),
        scopes: OnceCell::new(),
        writes: Mutex::default(),
        pending: Pending::default(),
    });

    tokio::select! {
        () = from_client(client_stream, &shared) => {}
        () = from_upstream(upstream_stream, &shared) => {}
    }
    for (_, local) in shared.local.lock().await.drain() {
        local.task.abort();
    }
    shared.pings.lock().expect("pings lock").clear();
    shared.calls.log_unfinished();
    // Dropping the last senders lets each writer send what is queued, then a
    // close frame unless one was already relayed.
    drop(shared);
    let drained = tokio::time::timeout(DRAIN, async {
        let _ = tokio::join!(&mut client_writer, &mut upstream_writer);
    })
    .await;
    if drained.is_err() {
        client_writer.abort();
        upstream_writer.abort();
    }
}

async fn from_client<S>(mut stream: S, shared: &Arc<Shared>)
where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    while let Some(Ok(message)) = stream.next().await {
        let message = match message {
            Message::Text(text) => match route(&text, shared).await {
                Routed::Unchanged => Message::Text(text),
                Routed::Rest(Some(rest)) => Message::text(rest),
                Routed::Rest(None) => continue,
            },
            // Pings and pongs belong to each hop; the library answers them.
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            other => other,
        };
        let close = matches!(message, Message::Close(_));
        if shared.to_upstream.send(message).await.is_err() || close {
            return;
        }
    }
}

enum Routed {
    /// Forward the frame as it came.
    Unchanged,
    /// Forward what Rust left of the frame, or nothing.
    Rest(Option<String>),
}

/// Takes the messages Rust handles out of a client frame.
async fn route(text: &str, shared: &Arc<Shared>) -> Routed {
    let Some(messages) = envelope::read_frame(text) else {
        return Routed::Unchanged;
    };
    let debug = tracing::enabled!(tracing::Level::DEBUG);
    let mut rest = Vec::with_capacity(messages.len());
    for message in &messages {
        let Some(id) = &message.id else {
            rest.push(message.raw);
            continue;
        };
        if message.is("Request") {
            let method = message.method.as_deref().unwrap_or_default();
            // A shadow read behind a write in flight goes upstream, after it.
            let behind_write = |handler| {
                matches!(handler, Handler::Shadow(_) | Handler::ShellStream) && shared.pending.any()
            };
            if let Some((method, handler)) =
                routes::rust_method(method).filter(|(_, handler)| !behind_write(*handler))
            {
                let mut local = shared.local.lock().await;
                let (request, payload) = (
                    message.raw.get().to_owned(),
                    message.payload.map(ToOwned::to_owned),
                );
                let (task, acks) = if handler == Handler::ShellStream {
                    let (acks, received) = mpsc::unbounded_channel();
                    let task = tokio::spawn(stream_shell(
                        shared.clone(),
                        id.clone(),
                        method,
                        request,
                        payload,
                        received,
                    ));
                    (task, Some(acks))
                } else {
                    let task = tokio::spawn(serve(
                        shared.clone(),
                        id.clone(),
                        method,
                        handler,
                        request,
                        payload,
                    ));
                    (task, None)
                };
                local.insert(
                    id.clone(),
                    Local {
                        task: task.abort_handle(),
                        acks,
                    },
                );
                continue;
            }
            if method == "projects.writeFile" {
                shared.note_write(id, message.payload);
            }
            shared.pending.forwarded(id, method);
            if debug {
                shared.calls.start(id.clone(), method);
            }
        } else if message.is("Interrupt") || message.is("Ack") {
            let mut local = shared.local.lock().await;
            if message.is("Interrupt")
                && let Some(call) = local.remove(id)
            {
                call.task.abort();
                let _ = shared
                    .to_client
                    .send(Message::text(envelope::interrupt_exit(id)))
                    .await;
                tracing::debug!(id = %id, route = "rust", "rpc interrupted");
                continue;
            }
            // A stream in Rust takes its acks, a unary call takes none, and
            // the rest belong upstream.
            if message.is("Ack")
                && let Some(call) = local.get(id)
            {
                if let Some(acks) = &call.acks {
                    let _ = acks.send(());
                }
                continue;
            }
        }
        rest.push(message.raw);
    }
    if rest.len() == messages.len() {
        Routed::Unchanged
    } else {
        Routed::Rest(envelope::join(rest))
    }
}

/// Answers one request in Rust, or forwards it when Rust may not answer it.
async fn serve(
    shared: Arc<Shared>,
    id: RequestKey,
    method: &'static Method,
    handler: Handler,
    request: String,
    payload: Option<Box<RawValue>>,
) {
    let started = Instant::now();
    let answer = if shared.may_call(method).await {
        local::answer(handler, payload.as_deref(), &*shared, &shared.session.reads).await
    } else {
        Answer::Forward
    };
    let mut local = shared.local.lock().await;
    if local.remove(&id).is_none() {
        return;
    }
    let exit = match &answer {
        Answer::Value(value) => Some((envelope::success_exit(&id, value), "Success")),
        Answer::Failure(error) => Some((envelope::failure_exit(&id, error), "Failure")),
        Answer::Forward => None,
    };
    match exit {
        Some((exit, outcome)) => {
            let _ = shared.to_client.send(Message::text(exit)).await;
            tracing::debug!(
                method = %method.tag,
                id = %id,
                route = "rust",
                outcome,
                elapsed_ms = %crate::millis(started),
                "rpc",
            );
        }
        None => {
            if tracing::enabled!(tracing::Level::DEBUG) {
                shared.calls.start(id, method.tag);
            }
            let _ = shared.to_upstream.send(Message::text(request)).await;
        }
    }
    drop(local);
}

/// Runs `orchestration.subscribeShell` in Rust, or hands it upstream.
async fn stream_shell(
    shared: Arc<Shared>,
    id: RequestKey,
    method: &'static Method,
    request: String,
    payload: Option<Box<RawValue>>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let link = ShellLink {
        shared: shared.clone(),
        id,
        request,
        started: Instant::now(),
    };
    if !shared.may_call(method).await {
        return stream::Link::hand_off(&link, stream::Handoff::Store, None).await;
    }
    let reads = shared.session.reads.clone();
    let sources = tokio::task::spawn_blocking(move || {
        Some((reads.store()?.clone(), reads.enrichment()?.clone()))
    })
    .await
    .ok()
    .flatten();
    let payload = payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
    let (Some((store, enrichment)), Some(payload)) = (sources, payload) else {
        return stream::Link::hand_off(&link, stream::Handoff::Store, None).await;
    };
    tracing::debug!(method = %method.tag, id = %link.id, route = "rust", "rpc stream");
    stream::run(link, acks, store, enrichment, payload).await;
}

/// A shell stream's way to the client, and to upstream when it hands over.
struct ShellLink {
    shared: Arc<Shared>,
    id: RequestKey,
    request: String,
    started: Instant,
}

impl stream::Link for ShellLink {
    async fn chunk(&self, values: Vec<Value>) {
        let _ = self
            .shared
            .to_client
            .send(Message::text(envelope::chunk(&self.id, &values)))
            .await;
    }

    async fn finish(&self) {
        let mut local = self.shared.local.lock().await;
        if local.remove(&self.id).is_some() {
            let exit = envelope::success_exit(&self.id, &Value::Null);
            let _ = self.shared.to_client.send(Message::text(exit)).await;
        }
    }

    async fn hand_off(&self, why: stream::Handoff, payload: Option<Value>) {
        tracing::debug!(?why, id = %self.id, "shell stream goes upstream");
        let mut local = self.shared.local.lock().await;
        if local.remove(&self.id).is_none() {
            return;
        }
        let request = match payload {
            None => self.request.clone(),
            Some(payload) => {
                let mut request: Value =
                    serde_json::from_str(&self.request).expect("the request was read as JSON");
                request["payload"] = payload;
                request.to_string()
            }
        };
        if tracing::enabled!(tracing::Level::DEBUG) {
            tracing::debug!(
                id = %self.id,
                elapsed_ms = %crate::millis(self.started),
                "rpc stream handed upstream",
            );
            self.shared
                .calls
                .start(self.id.clone(), "orchestration.subscribeShell");
        }
        let _ = self.shared.to_upstream.send(Message::text(request)).await;
        drop(local);
    }
}

async fn from_upstream<S>(mut stream: S, shared: &Shared)
where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    while let Some(Ok(message)) = stream.next().await {
        match &message {
            Message::Text(text)
                if tracing::enabled!(tracing::Level::DEBUG)
                    || shared.awaits_pong()
                    || shared.awaits_write()
                    || shared.pending.any() =>
            {
                for message in envelope::read_frame(text).unwrap_or_default() {
                    if message.is("Pong") {
                        shared.pong();
                    } else if let (true, Some(id)) = (message.is("Chunk"), &message.id) {
                        shared.pending.answered(id);
                    } else if let (true, Some(id)) = (message.is("Exit"), &message.id) {
                        shared.pending.answered(id);
                        shared.finish_write(id, message.exit.as_deref());
                        shared
                            .calls
                            .finish(id, message.exit.as_deref().unwrap_or("unknown"));
                    }
                }
            }
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            _ => {}
        }
        let close = matches!(message, Message::Close(_));
        if shared.to_client.send(message).await.is_err() || close {
            return;
        }
    }
}

async fn write<S>(mut sink: S, mut queue: mpsc::Receiver<Message>)
where
    S: futures_util::Sink<Message, Error = WsError> + Unpin,
{
    let mut closed = false;
    while let Some(message) = queue.recv().await {
        closed = matches!(message, Message::Close(_));
        if sink.send(message).await.is_err() {
            return;
        }
    }
    if !closed {
        let _ = sink.send(Message::Close(None)).await;
    }
    let _ = sink.close().await;
}
