//! Rust's verdict on `/ws` upgrades against upstream's, from
//! `tests/fixtures/auth.json`: credentials a scratch upstream issued, how it
//! answered an upgrade with each, its signing key and its session rows
//! (recorded with `tests/fixtures/record-auth.ts`). The store reads them from
//! a database built from the baseline schema, as it reads upstream's.

use std::path::Path;
use std::time::Duration;

use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Map, Value};
use tern_server::auth::dpop::{DpopFailure, ProofError};
use tern_server::auth::{self, Cause, Failure, Undecided, Upgrade, Verified};
use tern_server::scopes::{self, Source};
use tern_server::store::{Status, Store, Timing};

const BASELINE: &str = include_str!("fixtures/statev2-baseline.sql");
const FIXTURE: &str = include_str!("fixtures/auth.json");
const PORT: u16 = 3931;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    signing_key: String,
    sessions: Vec<Map<String, Value>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    path: String,
    headers: Map<String, Value>,
    at: i64,
    upstream: Answer,
}

#[derive(Deserialize)]
struct Answer {
    status: u16,
    #[serde(default)]
    body: Option<Value>,
}

impl Case {
    fn upgrade_headers(&self) -> HeaderMap {
        self.headers
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_bytes(name.as_bytes()).unwrap(),
                    HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    fn upgrade(&self) -> Upgrade {
        Upgrade::read(&self.upgrade_headers(), &self.path)
    }
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).unwrap()
}

/// Upstream's base folder as the fixture's server left it: the database
/// with its session rows, the signing key, and a runtime file naming this
/// process on `port`.
struct Upstream {
    dir: tempfile::TempDir,
}

impl Upstream {
    fn new(fixture: &Fixture, port: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("userdata");
        std::fs::create_dir_all(state.join("secrets")).unwrap();
        write_database(&state.join("statev2.sqlite"), &fixture.sessions);
        let key = decode_base64(&fixture.signing_key);
        std::fs::write(state.join("secrets/server-signing-key.bin"), key).unwrap();
        let runtime = serde_json::json!({
            "version": 1,
            "pid": std::process::id(),
            "host": "127.0.0.1",
            "port": port,
            "origin": format!("http://127.0.0.1:{port}"),
            "startedAt": "2026-12-02T05:00:57.113Z",
        });
        std::fs::write(state.join("server-runtime.json"), runtime.to_string()).unwrap();
        Self { dir }
    }

    fn follow(&self) -> Store {
        Store::follow(
            Some(self.dir.path().to_owned()),
            PORT,
            Timing {
                follow: Duration::from_millis(20),
                poll: Duration::from_millis(5),
            },
        )
    }

    async fn store(&self) -> Store {
        let store = self.follow();
        let mut changes = store.changes();
        tokio::time::timeout(
            Duration::from_secs(10),
            changes.wait_for(|status| *status != Status::Closed),
        )
        .await
        .expect("the store looks in time")
        .unwrap();
        store
    }
}

fn write_database(path: &Path, sessions: &[Map<String, Value>]) {
    let writer = Connection::open(path).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    writer.execute_batch(BASELINE).unwrap();
    for row in sessions {
        let columns: Vec<&String> = row.keys().collect();
        let sql = format!(
            "INSERT INTO auth_sessions ({}) VALUES ({})",
            columns
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            (1..=columns.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        let values: Vec<rusqlite::types::Value> = row
            .values()
            .map(|value| match value {
                Value::Null => rusqlite::types::Value::Null,
                Value::String(text) => rusqlite::types::Value::Text(text.clone()),
                other => panic!("unexpected column value {other}"),
            })
            .collect();
        writer
            .execute(&sql, rusqlite::params_from_iter(values))
            .unwrap();
    }
}

fn decode_base64(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    for byte in text.bytes().filter(|&byte| byte != b'=') {
        bits = (bits << 6) | ALPHABET.iter().position(|&c| c == byte).unwrap() as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}

fn row_scopes(fixture: &Fixture, session_id: &str) -> Vec<String> {
    let row = fixture
        .sessions
        .iter()
        .find(|row| row["session_id"] == session_id)
        .expect("the session has a row");
    serde_json::from_str(row["scopes"].as_str().unwrap()).unwrap()
}

/// What Rust decides about each refused upgrade. Upstream reports only the
/// reason, so this pins the cause behind it.
fn expected_cause(name: &str) -> Cause {
    match name {
        "bearer, bad signature" | "ticket, bad signature" => Cause::BadSignature,
        "bearer, revoked" | "ticket, revoked session" => Cause::Revoked,
        "bearer, MCP client" => Cause::McpClient,
        "bearer, a ticket" | "ticket, a session token" => Cause::BadPayload,
        "DPoP scheme, unbound token" => Cause::UnboundToken,
        "no credential" | "empty bearer" => Cause::MissingCredential,
        "ticket, for media" => Cause::WrongUse,
        "DPoP, no proof" => Cause::Proof(ProofError::Missing),
        "DPoP token as a bearer" | "DPoP ticket, no proof" => Cause::ProofRequired,
        "DPoP, proof for another URL" => Cause::Proof(ProofError::UrlMismatch),
        "DPoP, proof for another method" => Cause::Proof(ProofError::MethodMismatch),
        "DPoP, proof for another token" | "DPoP ticket, proof for the token" => {
            Cause::Proof(ProofError::AccessTokenHashMismatch)
        }
        "DPoP, proof from another key" | "DPoP ticket, proof from another key" => {
            Cause::Proof(ProofError::KeyMismatch)
        }
        "DPoP, old proof" => Cause::Proof(ProofError::TimeWindow),
        "DPoP, bad proof signature" => Cause::Proof(ProofError::InvalidSignature),
        "DPoP, malformed proof" => Cause::Proof(ProofError::Malformed),
        "bearer, expired" | "ticket, expired" => Cause::Expired,
        "ticket, expired session" => Cause::SessionExpired,
        other => panic!("no expected cause for {other:?}"),
    }
}

/// Upstream records each proof it accepts; Rust checks a proof only after
/// upstream accepted the upgrade and records nothing, so it cannot see a
/// replay and need not.
const REPLAYED: &str = "DPoP, replayed proof";

#[tokio::test]
async fn decides_every_recorded_upgrade_as_upstream_did() {
    let fixture = fixture();
    let upstream = Upstream::new(&fixture, PORT);
    let store = upstream.store().await;
    assert!(fixture.cases.len() >= 40);
    for case in &fixture.cases {
        let verdict = tokio::task::spawn_blocking({
            let (store, upgrade, at) = (store.clone(), case.upgrade(), case.at);
            move || auth::verify(&upgrade, &store, at)
        })
        .await
        .unwrap();
        let name = &case.name;
        match (case.upstream.status, verdict) {
            (101, Ok(verified)) => {
                assert_eq!(
                    verified.scopes,
                    row_scopes(&fixture, &verified.session_id),
                    "{name}"
                );
            }
            (401, Ok(_)) if name == REPLAYED => {}
            (401, Err(Failure::Refused(refusal))) => {
                let body = case.upstream.body.as_ref().unwrap();
                assert_eq!(body["code"], "auth_invalid", "{name}");
                assert_eq!(body["reason"], refusal.reason(), "{name}");
                assert_eq!(
                    body.get("dpopFailureReason").and_then(Value::as_str),
                    refusal.dpop.map(DpopFailure::as_str),
                    "{name}"
                );
                assert_eq!(refusal.cause, expected_cause(name), "{name}");
            }
            (status, verdict) => panic!("{name}: upstream answered {status}, Rust {verdict:?}"),
        }
    }
}

fn case<'a>(fixture: &'a Fixture, name: &str) -> &'a Case {
    fixture
        .cases
        .iter()
        .find(|case| case.name == name)
        .unwrap_or_else(|| panic!("no case {name:?}"))
}

async fn verify(store: &Store, upgrade: Upgrade, at: i64) -> Result<Verified, Failure> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || auth::verify(&upgrade, &store, at))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_session_with_fewer_scopes_grants_only_those() {
    let fixture = fixture();
    let upstream = Upstream::new(&fixture, PORT);
    let store = upstream.store().await;
    let case = case(&fixture, "bearer, fewer scopes");
    let verified = verify(&store, case.upgrade(), case.at).await.unwrap();
    assert_eq!(verified.scopes, ["orchestration:read"]);
    // A file read needs `filesystem:read`, so the proxy forwards it.
    assert!(
        !verified
            .scopes
            .iter()
            .any(|scope| scope == "filesystem:read")
    );
}

#[tokio::test]
async fn expiry_is_judged_when_the_socket_opened() {
    let fixture = fixture();
    let upstream = Upstream::new(&fixture, PORT);
    let store = upstream.store().await;
    let case = case(&fixture, "ticket");
    assert!(verify(&store, case.upgrade(), case.at).await.is_ok());
    let later = verify(&store, case.upgrade(), case.at + 5 * 60 * 1000).await;
    let Err(Failure::Refused(refusal)) = later else {
        panic!("a ticket holds five minutes: {later:?}");
    };
    assert_eq!(refusal.cause, Cause::Expired);
}

#[tokio::test]
async fn falls_back_to_upstream_when_the_store_does_not_read() {
    let fixture = fixture();
    // The runtime file names another port, so the store reads nothing.
    let upstream = Upstream::new(&fixture, PORT + 1);
    let store = upstream.follow();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(store.status(), Status::Closed);
    for (name, lookup) in [("bearer", true), ("ticket", false), ("DPoP", false)] {
        let case = case(&fixture, name);
        let verdict = verify(&store, case.upgrade(), case.at).await;
        assert_eq!(verdict, Err(Failure::Undecided(Undecided::Store)), "{name}");
        let headers = case.upgrade_headers();
        let query = case.path.split_once('?').map(|(_, query)| query);
        let credential = scopes::credential(&headers, query);
        match scopes::source(verdict, credential) {
            Source::Lookup(_) => assert!(lookup, "{name}"),
            Source::Unknown => assert!(!lookup, "{name}"),
            Source::Verified(_) => panic!("{name}"),
        }
    }
}

#[tokio::test]
async fn a_session_cookie_is_left_to_upstream() {
    let fixture = fixture();
    let upstream = Upstream::new(&fixture, PORT);
    let store = upstream.store().await;
    let case = case(&fixture, "bearer");
    let mut headers = case.upgrade_headers();
    headers.insert(
        "cookie",
        HeaderValue::from_static("theme=dark; t3_session_3931_abc=x"),
    );
    let verdict = verify(&store, Upgrade::read(&headers, &case.path), case.at).await;
    assert_eq!(verdict, Err(Failure::Undecided(Undecided::Cookie)));
    // Other cookies change nothing.
    headers.insert("cookie", HeaderValue::from_static("theme=dark"));
    assert!(
        verify(&store, Upgrade::read(&headers, &case.path), case.at)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_session_revoked_after_the_upgrade_goes_back_to_upstream() {
    let fixture = fixture();
    let upstream = Upstream::new(&fixture, PORT);
    let store = upstream.store().await;
    // The revoked session's ticket was issued before the revocation, so
    // upstream let a socket open with it until then.
    let case = case(&fixture, "ticket, revoked session");
    let verdict = verify(&store, case.upgrade(), case.at).await;
    assert!(matches!(verdict, Err(Failure::Refused(_))));
    assert_eq!(scopes::source(verdict, None), Source::Unknown);
}
