//! One `/ws` socket in own mode: Effect RPC messages answered in Rust, with
//! no upstream behind them.
//!
//! As upstream's RPC server does, a stream sends each chunk and waits for
//! the client's `Ack` before the next, sending what queued meanwhile as one
//! chunk; an `Interrupt` ends a call with an interrupt exit; and a method it
//! does not have ends with the defect `Unknown request tag: <tag>`.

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

use super::{Outcome, Own, config, threads};
use crate::envelope::{self, RequestKey};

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

pub async fn serve<S>(socket: WebSocketStream<S>, own: Arc<Own>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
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
        out,
        calls: Mutex::default(),
    });
    while let Some(Ok(message)) = stream.next().await {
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
                let outcome = socket.own.settings.update(&input).await;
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
        let mut values = vec![config::settings_updated(first)];
        loop {
            match changes.try_recv() {
                Ok(settings) => values.push(config::settings_updated(settings)),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    values.push(config::settings_updated(socket.own.settings.current()));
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
