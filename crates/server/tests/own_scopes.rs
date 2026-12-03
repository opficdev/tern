//! Own mode refuses an RPC whose session lacks the scope the method, or its payload, needs, as
//! upstream refused the same calls in `tests/fixtures/scopes.json` (recorded with
//! `tests/fixtures/record-scopes.ts`).

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS};
use tern_server::own::{self, Own};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const FIXTURE: &str = include_str!("fixtures/scopes.json");

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    scopes: Vec<String>,
    tag: String,
    payload: Value,
    exit: Value,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn open(own: &Arc<Own>, port: u16, scopes: &[String]) -> Socket {
    let issued = own
        .access
        .issue(
            &Issue {
                subject: "cli-issued-session",
                scopes,
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &Client::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", issued.token).parse().unwrap(),
    );
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Sends one request and returns its exit, acknowledging chunks on the way.
async fn call(socket: &mut Socket, id: u64, tag: &str, payload: &Value) -> Value {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": tag, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
    let key = id.to_string();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("an answer in time")
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let message: Value = serde_json::from_str(&text).unwrap();
        for message in message.as_array().cloned().unwrap_or_else(|| vec![message]) {
            if message["_tag"] == "Exit" && message["requestId"] == key.as_str() {
                return message["exit"].clone();
            }
        }
    }
}

#[tokio::test]
async fn refuses_what_upstream_refuses() {
    let fixture: Fixture = serde_json::from_str(FIXTURE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let own = Own::open(dir.path(), dir.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(own::serve(listener, own.clone()));
    for (id, case) in (1..).zip(&fixture.cases) {
        let mut socket = open(&own, port, &case.scopes).await;
        let exit = call(&mut socket, id, &case.tag, &case.payload).await;
        assert_eq!(exit, case.exit, "{}", case.name);
    }
    // With the scope, the same call reaches the method.
    let mut socket = open(&own, port, &["orchestration:read".to_owned()]).await;
    let exit = call(&mut socket, 99, "server.probe", &json!({})).await;
    assert_eq!(exit["_tag"], "Success");
}
