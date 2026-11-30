//! Runs the server connection off the UI thread.
//!
//! `tern-client` needs a Tokio runtime and GPUI has its own executor, so the
//! connection lives on a thread of its own and reports to the UI over a channel.

use std::time::Duration;

use tern_client::{Connection, Endpoint, RpcError};
use tern_protocol::shell::{SUBSCRIBE_SHELL, ShellStreamItem, SubscribeShellInput};
use tokio::sync::mpsc;

const RETRY_DELAY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    /// The connection is down, with the reason. The backend keeps retrying.
    Disconnected(String),
}

#[derive(Debug)]
pub enum ShellEvent {
    Status(ConnectionStatus),
    Item(ShellStreamItem),
}

/// Follows the server's shell until the receiver is dropped, reconnecting
/// whenever the connection drops.
pub fn follow_shell(endpoint: Endpoint) -> mpsc::UnboundedReceiver<ShellEvent> {
    let (events, receiver) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("tern-backend".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to start the backend runtime");
            runtime.block_on(async {
                tokio::select! {
                    () = events.closed() => {}
                    () = run(&endpoint, &events) => {}
                }
            });
        })
        .expect("failed to start the backend thread");
    receiver
}

async fn run(endpoint: &Endpoint, events: &mpsc::UnboundedSender<ShellEvent>) {
    loop {
        // A send fails only once the receiver is gone, and then `follow_shell` stops this loop.
        let _ = events.send(ShellEvent::Status(ConnectionStatus::Connecting));
        let reason = session(endpoint, events).await;
        let _ = events.send(ShellEvent::Status(ConnectionStatus::Disconnected(reason)));
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Follows the shell over one connection and returns why it ended.
async fn session(endpoint: &Endpoint, events: &mpsc::UnboundedSender<ShellEvent>) -> String {
    let connection = match Connection::connect(endpoint).await {
        Ok(connection) => connection,
        Err(error) => return error.to_string(),
    };
    // Each session starts from a full snapshot, which replaces the rows the UI
    // holds, so nothing has to be resumed after a reconnect.
    let input = SubscribeShellInput {
        request_completion_marker: Some(true),
        ..Default::default()
    };
    let mut items = match connection.subscribe::<ShellStreamItem>(SUBSCRIBE_SHELL, input) {
        Ok(items) => items,
        Err(error) => return error.to_string(),
    };
    let _ = events.send(ShellEvent::Status(ConnectionStatus::Connected));

    loop {
        match items.next().await {
            Some(Ok(item)) => {
                let _ = events.send(ShellEvent::Item(item));
            }
            // One row tern cannot read should not cost the rest of the list.
            Some(Err(RpcError::Decode(error))) => eprintln!("skipped a shell item: {error}"),
            Some(Err(error)) => return error.to_string(),
            None => return "the server ended the shell stream".to_owned(),
        }
    }
}
