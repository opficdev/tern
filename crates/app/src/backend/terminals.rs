//! The terminals the UI follows: one stream per terminal, kept across
//! connections, and the writes and resizes sent to them in order.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use tern_client::terminals::batch::OutputBatch;
use tern_client::{Connection, RpcError, Subscription};
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{
    AttachEvent, AttachInput, CloseInput, MAX_HISTORY_BYTES, ResizeInput, TERMINAL_ATTACH,
    TERMINAL_CLOSE, TERMINAL_RESIZE, TERMINAL_WRITE, WRITE_MAX_LENGTH, WriteInput,
};
use tokio::sync::{mpsc, oneshot};

use super::{AbortOnDrop, Event};

type Key = (ThreadId, String);

/// A write or a resize, sent one at a time so a terminal gets them in the
/// order they were made.
#[derive(Debug)]
enum Op {
    Write(WriteInput),
    Resize(ResizeInput),
}

#[derive(Default)]
pub struct Terminals {
    /// Every terminal followed, kept across connections so a reconnect
    /// follows each again from the server's history.
    attached: HashMap<Key, AttachInput>,
    /// This connection's streams. Dropping one ends it on the server.
    streams: HashMap<Key, AbortOnDrop>,
    ops: Option<mpsc::UnboundedSender<Op>>,
    _writer: Option<AbortOnDrop>,
}

impl Terminals {
    /// Starts over on a new connection, following again every terminal the
    /// UI followed on the last one.
    pub fn connect(&mut self, connection: &Connection, events: &mpsc::UnboundedSender<Event>) {
        self.streams.clear();
        let (ops, receiver) = mpsc::unbounded_channel();
        self._writer = Some(AbortOnDrop(tokio::spawn(write_in_order(
            connection.clone(),
            receiver,
        ))));
        self.ops = Some(ops);
        let inputs: Vec<AttachInput> = self.attached.values().cloned().collect();
        for mut input in inputs {
            // A shell that stopped while tern was away stays stopped.
            input.resume = Some(true);
            self.stream(connection, input, events);
        }
    }

    /// Follows a terminal, opening it on the server if it is new.
    pub fn attach(
        &mut self,
        connection: &Connection,
        mut input: AttachInput,
        events: &mpsc::UnboundedSender<Event>,
    ) {
        input.max_history_bytes = Some(MAX_HISTORY_BYTES);
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        if self.streams.contains_key(&key) {
            return;
        }
        self.attached.insert(key, input.clone());
        self.stream(connection, input, events);
    }

    fn stream(
        &mut self,
        connection: &Connection,
        input: AttachInput,
        events: &mpsc::UnboundedSender<Event>,
    ) {
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        let events = events.clone();
        let stream = match connection.subscribe_paced::<AttachEvent>(TERMINAL_ATTACH, &input) {
            Ok(stream) => stream,
            Err(error) => {
                let _ = events.send(terminal_event(
                    &key,
                    AttachEvent::Error {
                        message: error.to_string(),
                    },
                ));
                return;
            }
        };
        let task = tokio::spawn(forward(stream, key.clone(), events));
        self.streams.insert(key, AbortOnDrop(task));
    }

    pub fn write(&self, input: WriteInput) {
        if let Some(ops) = &self.ops {
            let _ = ops.send(Op::Write(input));
        }
    }

    pub fn resize(&mut self, input: ResizeInput) {
        let key = (input.thread_id.clone(), input.terminal_id.clone());
        if let Some(attached) = self.attached.get_mut(&key) {
            // A reconnect opens it at the size it has now.
            attached.cols = Some(input.cols);
            attached.rows = Some(input.rows);
        }
        if let Some(ops) = &self.ops {
            let _ = ops.send(Op::Resize(input));
        }
    }

    /// Stops following a terminal and ends its shell, with its history.
    pub fn close(&mut self, connection: &Connection, thread: ThreadId, terminal: String) {
        let key = (thread, terminal);
        self.attached.remove(&key);
        self.streams.remove(&key);
        let connection = connection.clone();
        tokio::spawn(async move {
            let (thread_id, terminal_id) = key;
            let input = CloseInput {
                thread_id,
                terminal_id: Some(terminal_id),
                delete_history: Some(true),
            };
            if let Err(error) = connection
                .call::<serde_json::Value>(TERMINAL_CLOSE, input)
                .await
            {
                eprintln!("closing a terminal failed: {error}");
            }
        });
    }
}

fn terminal_event(key: &Key, event: AttachEvent) -> Event {
    Event::Terminal {
        thread: key.0.clone(),
        terminal: key.1.clone(),
        event,
        read: None,
    }
}

/// Passes a terminal's stream to the UI, its output gathered into a batch
/// a frame, until the stream or the connection ends.
///
/// A batch on its way to the UI holds the stream: nothing more is read, so
/// nothing more is confirmed to the server, until the UI has taken it. A
/// screen that cannot keep up with a program printing fast then makes the
/// server send a fresh snapshot instead of an ever longer backlog.
async fn forward(
    mut stream: Subscription<AttachEvent>,
    key: Key,
    events: mpsc::UnboundedSender<Event>,
) {
    let mut batch = OutputBatch::default();
    let mut in_flight: Option<oneshot::Receiver<()>> = None;
    loop {
        let waiting = in_flight.is_some();
        let deadline = batch.deadline().filter(|_| !waiting);
        let wait = async {
            match deadline {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                }
                None => std::future::pending().await,
            }
        };
        let taken = async {
            match in_flight.as_mut() {
                // A dropped sender means the UI is done with it too.
                Some(read) => drop(read.await),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = taken => in_flight = None,
            item = stream.next(), if !waiting => {
                let event = match item {
                    Some(Ok(AttachEvent::Output { data })) => {
                        if let Some(data) = batch.push(&data, Instant::now()) {
                            match send_output(&events, &key, data) {
                                Some(read) => in_flight = Some(read),
                                None => return,
                            }
                        }
                        continue;
                    }
                    Some(Ok(event)) => Some(event),
                    Some(Err(RpcError::Decode(error))) => {
                        eprintln!("skipped a terminal item: {error}");
                        continue;
                    }
                    // The connection went down; the next one follows the terminal again.
                    Some(Err(RpcError::Closed(_))) | None => None,
                    Some(Err(error)) => Some(AttachEvent::Error { message: error.to_string() }),
                };
                // What came before goes first, so the screen sees them in order.
                if let Some(data) = batch.take() {
                    match send_output(&events, &key, data) {
                        Some(read) => in_flight = Some(read),
                        None => return,
                    }
                }
                let Some(event) = event else { return };
                let last = matches!(event, AttachEvent::Error { .. } | AttachEvent::Closed);
                if events.send(terminal_event(&key, event)).is_err() || last {
                    return;
                }
            }
            () = wait => {
                if let Some(data) = batch.take() {
                    match send_output(&events, &key, data) {
                        Some(read) => in_flight = Some(read),
                        None => return,
                    }
                }
            }
        }
    }
}

/// Sends a batch of output and returns what tells when the UI took it, or
/// `None` once the UI is gone.
fn send_output(
    events: &mpsc::UnboundedSender<Event>,
    key: &Key,
    data: String,
) -> Option<oneshot::Receiver<()>> {
    let (read, taken) = oneshot::channel();
    let event = Event::Terminal {
        thread: key.0.clone(),
        terminal: key.1.clone(),
        event: AttachEvent::Output { data },
        read: Some(read),
    };
    events.send(event).ok().map(|()| taken)
}

/// Sends writes and resizes one at a time. Keys typed while one write is
/// on its way go out together in the next, and only the latest of several
/// waiting resizes of a terminal goes out.
async fn write_in_order(connection: Connection, mut ops: mpsc::UnboundedReceiver<Op>) {
    let mut queue = VecDeque::new();
    loop {
        if queue.is_empty() {
            match ops.recv().await {
                Some(op) => queue.push_back(op),
                None => return,
            }
        }
        while let Ok(op) = ops.try_recv() {
            queue.push_back(op);
        }
        let Some(op) = queue.pop_front() else {
            continue;
        };
        let result = match op {
            Op::Write(mut input) => {
                let mut units = input.data.encode_utf16().count();
                while let Some(Op::Write(next)) = queue.front() {
                    let next_units = next.data.encode_utf16().count();
                    if next.thread_id != input.thread_id
                        || next.terminal_id != input.terminal_id
                        || next.reply != input.reply
                        || units + next_units > WRITE_MAX_LENGTH
                    {
                        break;
                    }
                    units += next_units;
                    input.data.push_str(&next.data);
                    queue.pop_front();
                }
                connection
                    .call::<serde_json::Value>(TERMINAL_WRITE, input)
                    .await
            }
            Op::Resize(input) => {
                let superseded = queue.iter().any(|op| {
                    matches!(op, Op::Resize(later)
                        if later.thread_id == input.thread_id && later.terminal_id == input.terminal_id)
                });
                if superseded {
                    continue;
                }
                connection
                    .call::<serde_json::Value>(TERMINAL_RESIZE, input)
                    .await
            }
        };
        if let Err(error) = result {
            // A terminal that just exited refuses input; its stream says so.
            eprintln!("a terminal refused input: {error}");
        }
    }
}
