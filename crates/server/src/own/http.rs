//! The HTTP routes own mode serves besides `/ws`: the thread history page tern reads older
//! rows from (`GET /api/orchestration/threads/:threadId/history`, `orchestration-v2/http.ts`).
//!
//! The request is checked as upstream's `HttpApi` endpoint checks it: the bearer token, the
//! orchestration protocol header and a trimmed, non-empty `cursor`. Errors carry upstream's
//! tagged bodies; their `traceId` is a random one, as upstream's names its span.

use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{Map, Value};

use super::Own;
use super::reads::PageError;
use crate::proxy::Body;
use crate::shadow::schema::js_trim;

/// `ORCHESTRATION_PROTOCOL_HEADER` and the version it must name.
const PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";
const PROTOCOL_VERSION: &str = "2";

/// The thread a history request names, when the path is the history route.
pub fn history_thread(path: &str) -> Option<String> {
    let thread = path
        .strip_prefix("/api/orchestration/threads/")?
        .strip_suffix("/history")?;
    (!thread.is_empty() && !thread.contains('/')).then(|| percent_decode(thread))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|byte| char::from(*byte).to_digit(16))
        };
        match (bytes[index], hex(index + 1), hex(index + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                index += 3;
            }
            (byte, ..) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json(status: StatusCode, value: &Value) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from(value.to_string()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn trace_id() -> String {
    super::new_token()
        .map(|token| token[..32].to_owned())
        .unwrap_or_else(|_| "0".repeat(32))
}

/// An `Environment…Error` body.
fn error(
    status: StatusCode,
    tag: &str,
    code: &str,
    reason: &str,
    detail: Option<String>,
) -> Response<Body> {
    let mut body = Map::new();
    body.insert("_tag".into(), tag.into());
    body.insert("code".into(), code.into());
    body.insert("reason".into(), reason.into());
    if let Some(detail) = detail {
        body.insert("detail".into(), detail.into());
    }
    body.insert("traceId".into(), trace_id().into());
    json(status, &Value::Object(body))
}

/// An input the endpoint's schemas refuse, as `HttpApi` answers it: 400 with no body.
fn schema_error() -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response
}

/// Why a request's credential is refused (`serverAuthCredentialReason`), or `None` when it is
/// the session's bearer token. `parseBearerToken` reads a token after `Bearer `, in any case.
fn refused_credential(request: &Request<Incoming>, token: &str) -> Option<&'static str> {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            value
                .get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer "))
        })
        .map(|value| js_trim(&value[7..]))
        .filter(|token| !token.is_empty());
    match presented {
        None => Some("missing_credential"),
        Some(presented) => {
            let same = presented.len() == token.len()
                && presented
                    .bytes()
                    .zip(token.bytes())
                    .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
                    == 0;
            (!same).then_some("invalid_credential")
        }
    }
}

pub async fn history(
    request: Request<Incoming>,
    own: Arc<Own>,
    thread_id: String,
) -> Response<Body> {
    if request.method() != Method::GET {
        return error(
            StatusCode::NOT_FOUND,
            "EnvironmentResourceNotFoundError",
            "not_found",
            "route_not_found",
            None,
        );
    }
    if let Some(reason) = refused_credential(&request, &own.token) {
        return error(
            StatusCode::UNAUTHORIZED,
            "EnvironmentAuthInvalidError",
            "auth_invalid",
            reason,
            None,
        );
    }
    let protocol = request
        .headers()
        .get(PROTOCOL_HEADER)
        .and_then(|value| value.to_str().ok());
    if protocol != Some(PROTOCOL_VERSION) {
        return schema_error();
    }
    let thread_id = js_trim(&thread_id).to_owned();
    let cursor = request.uri().query().and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "cursor")
            .map(|(_, value)| js_trim(&value).to_owned())
    });
    let (Some(cursor), false) = (
        cursor.filter(|cursor| !cursor.is_empty()),
        thread_id.is_empty(),
    ) else {
        return schema_error();
    };
    let reads = own.reads.clone();
    let page = tokio::task::spawn_blocking(move || reads.history(&thread_id, &cursor)).await;
    match page {
        Ok(Ok(page)) => json(StatusCode::OK, &page),
        Ok(Err(PageError::InvalidCursor)) => error(
            StatusCode::BAD_REQUEST,
            "EnvironmentRequestInvalidError",
            "invalid_request",
            "invalid_history_cursor",
            None,
        ),
        Ok(Err(PageError::Read(super::reads::ReadError::NotFound))) => error(
            StatusCode::NOT_FOUND,
            "EnvironmentResourceNotFoundError",
            "not_found",
            "thread_not_found",
            None,
        ),
        Ok(Err(PageError::Read(super::reads::ReadError::Unsupported(what)))) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            Some(format!("tern-server does not read {what} in own mode yet.")),
        ),
        Ok(Err(PageError::Import(crate::own::legacy::ImportError::NotApplied(what)))) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            Some(crate::own::legacy::ImportError::NotApplied(what).to_string()),
        ),
        Ok(Err(PageError::Read(_) | PageError::Import(_))) | Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            None,
        ),
    }
}
