//! The `/ws` session: relays Effect RPC messages between one client socket
//! and its upstream socket, logging each call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, Stream, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::envelope::{self, RequestKey};

// Messages waiting for a slow reader on either side. Each direction has its
// own queue, so a reader that falls behind slows only the traffic it reads.
const QUEUE: usize = 64;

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

/// Relays until either side closes, then closes the other.
pub async fn relay<C, U>(client: WebSocketStream<C>, upstream: WebSocketStream<U>)
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    U: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (client_sink, client_stream) = client.split();
    let (upstream_sink, upstream_stream) = upstream.split();
    let (to_client, client_queue) = mpsc::channel(QUEUE);
    let (to_upstream, upstream_queue) = mpsc::channel(QUEUE);
    let client_writer = tokio::spawn(write(client_sink, client_queue));
    let upstream_writer = tokio::spawn(write(upstream_sink, upstream_queue));
    let calls = Arc::new(Calls::default());

    tokio::select! {
        () = from_client(client_stream, to_upstream.clone(), &calls) => {}
        () = from_upstream(upstream_stream, to_client.clone(), &calls) => {}
    }
    // Dropping the last senders lets each writer send what is queued, then a
    // close frame unless one was already relayed.
    drop((to_client, to_upstream));
    let _ = tokio::join!(client_writer, upstream_writer);
    calls.log_unfinished();
}

async fn from_client<S>(mut stream: S, to_upstream: mpsc::Sender<Message>, calls: &Calls)
where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    while let Some(Ok(message)) = stream.next().await {
        let close = matches!(message, Message::Close(_));
        match &message {
            Message::Text(text) if tracing::enabled!(tracing::Level::DEBUG) => {
                for message in envelope::read_frame(text).unwrap_or_default() {
                    if let (true, Some(id), Some(method)) =
                        (message.is("Request"), message.id, message.method.as_deref())
                    {
                        calls.start(id, method);
                    }
                }
            }
            // Pings and pongs belong to each hop; the library answers them.
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            _ => {}
        }
        if to_upstream.send(message).await.is_err() || close {
            return;
        }
    }
}

async fn from_upstream<S>(mut stream: S, to_client: mpsc::Sender<Message>, calls: &Calls)
where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    while let Some(Ok(message)) = stream.next().await {
        let close = matches!(message, Message::Close(_));
        match &message {
            Message::Text(text) if tracing::enabled!(tracing::Level::DEBUG) => {
                for message in envelope::read_frame(text).unwrap_or_default() {
                    if let (true, Some(id)) = (message.is("Exit"), &message.id) {
                        calls.finish(id, message.exit.as_deref().unwrap_or("unknown"));
                    }
                }
            }
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            _ => {}
        }
        if to_client.send(message).await.is_err() || close {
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
