//! Own mode's auth routes against upstream's, from `tests/fixtures/issuance.json`: token
//! exchanges, renewals and WebSocket ticket requests a scratch upstream answered, with its
//! pairing links and sessions before and after and its signing key (recorded with
//! `tests/fixtures/record-issuance.ts`). Each request is replayed against own mode at the time
//! upstream saw it, and own mode must answer, sign and write as upstream did.

use std::path::Path;
use std::sync::Arc;

use hyper::HeaderMap;
use hyper::header::{HeaderName, HeaderValue};
use rusqlite::Connection;
use rusqlite::types::Value as SqlValue;
use serde::Deserialize;
use serde_json::{Map, Value};
use tern_server_auth::access::Access;
use tern_server_auth::access::http::{self, Body, Request};
use tern_server_auth::{self as auth, Upgrade};
use tern_server_store::db::Database;

const FIXTURE: &str = include_str!("fixtures/issuance.json");
/// The port of the scratch upstream that answered, which DPoP proofs name.
const HOST: &str = "127.0.0.1:3941";
/// The headers the recorder kept from each answer.
const KEPT_HEADERS: &[&str] = &[
    "cache-control",
    "pragma",
    "www-authenticate",
    "content-type",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    signing_key: String,
    links: Vec<Map<String, Value>>,
    links_after: Vec<Map<String, Value>>,
    sessions: Vec<Map<String, Value>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    phase: String,
    path: String,
    headers: Map<String, Value>,
    #[serde(default)]
    body: Option<String>,
    at: i64,
    upstream: Answer,
    #[serde(default)]
    claims: Option<Value>,
}

#[derive(Deserialize)]
struct Answer {
    status: u16,
    headers: Map<String, Value>,
    body: Value,
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).unwrap()
}

/// Own mode's access on a new folder holding upstream's signing key and `rows` in `table`.
fn access(dir: &Path, table: &str, rows: &[Map<String, Value>], key: &str) -> Arc<Access> {
    let state = dir.join("userdata");
    let secrets = state.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::write(secrets.join("server-signing-key.bin"), base64(key)).unwrap();
    let db = Arc::new(Database::open(&state).unwrap());
    let connection = Connection::open(state.join("statev2.sqlite")).unwrap();
    for row in rows {
        let columns: Vec<&str> = row.keys().map(String::as_str).collect();
        let marks = vec!["?"; columns.len()].join(", ");
        let values: Vec<SqlValue> = row.values().map(sql).collect();
        connection
            .execute(
                &format!(
                    "INSERT INTO {table} ({}) VALUES ({marks})",
                    columns.join(", ")
                ),
                rusqlite::params_from_iter(values),
            )
            .unwrap();
    }
    Access::new(db, &state)
}

fn sql(value: &Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::Number(number) => SqlValue::Integer(number.as_i64().unwrap()),
        Value::String(text) => SqlValue::Text(text.clone()),
        other => panic!("unexpected column value {other}"),
    }
}

fn base64(text: &str) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0_u32;
    let mut count = 0;
    let mut out = Vec::new();
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        let value = alphabet.iter().position(|c| *c == byte).unwrap() as u32;
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

fn headers(case: &Case) -> HeaderMap {
    let mut headers: HeaderMap = case
        .headers
        .iter()
        .map(|(name, value)| {
            (
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
            )
        })
        .collect();
    // What `fetch` added without the recorder seeing it.
    headers.insert("host", HeaderValue::from_static(HOST));
    headers
        .entry("user-agent")
        .or_insert(HeaderValue::from_static("node"));
    headers
}

/// The claims of an issued token or ticket, masked as the recorder masks upstream's.
fn masked_claims(credential: &str) -> Value {
    let payload = credential.split('.').next().unwrap();
    let claims: Map<String, Value> = serde_json::from_slice(&base64url(payload)).unwrap();
    let (iat, exp) = (
        claims["iat"].as_i64().unwrap(),
        claims["exp"].as_i64().unwrap(),
    );
    Value::Object(
        claims
            .into_iter()
            .map(|(key, value)| {
                let value = match key.as_str() {
                    "sid" => "<sid>".into(),
                    "iat" => 0.into(),
                    "exp" => (exp - iat).into(),
                    _ => value,
                };
                (key, value)
            })
            .collect(),
    )
}

fn base64url(text: &str) -> Vec<u8> {
    let standard: String = text
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    base64(&standard)
}

/// Replays `case` and checks own mode's answer against upstream's. Returns the credential own
/// mode issued, if any.
fn replay(access: &Access, case: &Case) -> Option<String> {
    let headers = headers(case);
    let answer = http::answer(
        access,
        &Request {
            method: "POST",
            path_and_query: &case.path,
            headers: &headers,
            body: case.body.as_deref().unwrap_or_default().as_bytes(),
            peer: "127.0.0.1".parse().ok(),
        },
        case.at,
    );
    let name = &case.name;
    assert_eq!(answer.status, case.upstream.status, "{name}: status");
    for header in KEPT_HEADERS {
        let ours = answer
            .headers
            .iter()
            .find(|(name, _)| name == header)
            .map(|(_, value)| value.clone())
            .or_else(|| {
                (*header == "content-type" && matches!(answer.body, Body::Json(_)))
                    .then(|| "application/json".to_owned())
            });
        let theirs = case.upstream.headers.get(*header).and_then(Value::as_str);
        assert_eq!(ours.as_deref(), theirs, "{name}: header {header}");
    }
    let mut issued = None;
    let body = match answer.body {
        Body::Json(Value::Object(mut body)) => {
            body.remove("traceId");
            for (key, placeholder) in [("access_token", "<token>"), ("ticket", "<ticket>")] {
                if let Some(Value::String(credential)) = body.get(key) {
                    assert_eq!(
                        Some(masked_claims(credential)),
                        case.claims,
                        "{name}: the claims"
                    );
                    issued = Some(credential.clone());
                    body.insert(key.into(), placeholder.into());
                }
            }
            Value::Object(body)
        }
        Body::Json(other) => other,
        Body::Text(text) => text.into(),
        Body::Empty => "".into(),
    };
    let mut theirs = case.upstream.body.clone();
    // Upstream read the clock a moment after the request arrived.
    for (key, slack) in [("expires_in", 1), ("expiresAt", 0)] {
        if let (Some(ours), Some(upstream)) = (body.get(key), theirs.get(key)) {
            let close = match (ours, upstream) {
                (Value::Number(ours), Value::Number(upstream)) => {
                    (ours.as_i64().unwrap() - upstream.as_i64().unwrap()).abs() <= slack
                }
                (Value::String(ours), Value::String(upstream)) => {
                    let ms = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
                    (ms(ours) - ms(upstream)).abs() < 1000
                }
                _ => false,
            };
            assert!(close, "{name}: {key} {ours} against {upstream}");
            theirs[key] = ours.clone();
        }
    }
    assert_eq!(body, theirs, "{name}: body");
    issued
}

fn read_rows(dir: &Path, table: &str, order: &str) -> Vec<Map<String, Value>> {
    let connection = Connection::open(dir.join("userdata/statev2.sqlite")).unwrap();
    let mut statement = connection
        .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
        .unwrap();
    let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
    statement
        .query_map([], |row| {
            Ok(names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let value = match row.get::<_, SqlValue>(i).unwrap() {
                        SqlValue::Null => Value::Null,
                        SqlValue::Integer(number) => number.into(),
                        SqlValue::Text(text) => text.into(),
                        other => panic!("unexpected {other:?}"),
                    };
                    (name.clone(), value)
                })
                .collect())
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn ms(value: &Value) -> i64 {
    value
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond()
}

/// A session row with its id and times left out, and its lifetime instead.
fn comparable(row: &Map<String, Value>) -> Map<String, Value> {
    let mut row = row.clone();
    let lifetime = ms(&row["expires_at"]) - ms(&row["issued_at"]);
    for key in ["session_id", "issued_at", "expires_at", "last_connected_at"] {
        row.remove(key);
    }
    row.insert("lifetime_ms".into(), lifetime.into());
    row
}

#[test]
fn exchanges_answer_and_write_as_upstream() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let access = access(
        dir.path(),
        "auth_pairing_links",
        &fixture.links,
        &fixture.signing_key,
    );
    let mut tokens = Vec::new();
    for case in fixture.cases.iter().filter(|case| case.phase == "exchange") {
        if let Some(token) = replay(&access, case) {
            tokens.push((token, case.at));
        }
    }
    // Every token own mode issued opens a socket.
    for (token, at) in &tokens {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static(HOST));
        let dpop = masked_claims(token)["method"] == "dpop-access-token";
        if !dpop {
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
            let upgrade = Upgrade::read(&headers, "/ws");
            auth::verify(&upgrade, access.as_ref(), *at).unwrap();
        }
    }
    // The same links were spent.
    let spent = |rows: &[Map<String, Value>]| -> Vec<(String, bool, bool)> {
        let mut spent: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row["credential"].as_str().unwrap().to_owned(),
                    !row["consumed_at"].is_null(),
                    !row["revoked_at"].is_null(),
                )
            })
            .collect();
        spent.sort();
        spent
    };
    let after = read_rows(dir.path(), "auth_pairing_links", "created_at");
    assert_eq!(spent(&after), spent(&fixture.links_after));
    // The same sessions were written, but for the one the CLI made to revoke a link.
    let ours: Vec<_> = read_rows(dir.path(), "auth_sessions", "issued_at")
        .iter()
        .map(comparable)
        .collect();
    let theirs: Vec<_> = fixture
        .sessions
        .iter()
        .filter(|row| row["subject"] != "cli")
        .map(comparable)
        .collect();
    assert_eq!(ours, theirs);
}

#[test]
fn renewals_and_tickets_answer_as_upstream() {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let access = access(
        dir.path(),
        "auth_sessions",
        &fixture.sessions,
        &fixture.signing_key,
    );
    let renewed = fixture
        .cases
        .iter()
        .find(|case| case.name == "renew")
        .unwrap();
    for case in fixture.cases.iter().filter(|case| case.phase == "session") {
        replay(&access, case);
    }
    // The renewal moved the session's window: 30 days from the renewal.
    let row = read_rows(dir.path(), "auth_sessions", "issued_at")
        .into_iter()
        .find(|row| row["method"] == "dpop-access-token")
        .unwrap();
    assert_eq!(
        ms(&row["expires_at"]),
        renewed.at + 30 * 24 * 60 * 60 * 1000
    );
}
