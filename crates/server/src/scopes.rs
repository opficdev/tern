//! Which scopes a socket's session holds, for the methods Rust answers.
//!
//! Upstream authenticates every socket at the upgrade, keeps the scopes its
//! session held then, and checks each RPC's scope against them. A method
//! answered in Rust must check its scope too. Rust verifies the upgrade's
//! credential itself (`auth`) and takes the scopes from the session's row.
//! When it cannot, it asks upstream for them with the credential the upgrade
//! carried, if that credential can be presented again.

use hyper::HeaderMap;
use hyper::header::{self, HeaderValue};
use serde::Deserialize;

use crate::auth::{self, Failure, Verified};

/// Whether Rust verifies credentials itself. Off, every socket's scopes
/// come from upstream's lookup, as before Rust verified them.
pub const VERIFY: bool = true;

/// A credential the proxy may present again to read its session: a bearer
/// token or a browser session cookie.
#[derive(Debug, Clone, PartialEq)]
pub struct Credential {
    pub authorization: Option<HeaderValue>,
    pub cookie: Option<HeaderValue>,
}

/// The credential an upgrade request carried, when the proxy can present it
/// again. `GET /api/auth/session` takes no `wsTicket`, and a DPoP token needs
/// a fresh proof from the client's key, so neither can be. A ticket goes
/// before every other credential, so an upgrade with one has none to present.
pub fn credential(headers: &HeaderMap, query: Option<&str>) -> Option<Credential> {
    let ticket = query
        .into_iter()
        .flat_map(|query| query.split('&'))
        .any(|pair| {
            pair.strip_prefix("wsTicket=")
                .is_some_and(|ticket| !ticket.is_empty())
        });
    if ticket || headers.contains_key("dpop") {
        return None;
    }
    let authorization = headers.get(header::AUTHORIZATION).cloned();
    if authorization.as_ref().is_some_and(|value| {
        !value
            .to_str()
            .is_ok_and(|value| value.len() > 7 && value[..7].eq_ignore_ascii_case("bearer "))
    }) {
        return None;
    }
    let cookie = headers.get(header::COOKIE).cloned();
    (authorization.is_some() || cookie.is_some()).then_some(Credential {
        authorization,
        cookie,
    })
}

/// What a `/ws` socket presented when it opened.
#[derive(Debug, Clone)]
pub struct Presented {
    pub upgrade: auth::Upgrade,
    /// The credential to ask upstream with, when it can be presented again.
    pub credential: Option<Credential>,
    /// When the upgrade arrived, in epoch milliseconds. Upstream checked the
    /// credential's expiry then, and a socket keeps what it was granted.
    pub at_ms: i64,
}

impl Presented {
    pub fn read(headers: &HeaderMap, path_and_query: &str, query: Option<&str>) -> Self {
        Self {
            upgrade: auth::Upgrade::read(headers, path_and_query),
            credential: credential(headers, query),
            at_ms: jiff::Timestamp::now().as_millisecond(),
        }
    }
}

/// Where a socket's scopes come from.
#[derive(Debug, PartialEq)]
pub enum Source {
    /// Rust verified the credential and read its session.
    Verified(Verified),
    /// Ask upstream with this credential.
    Lookup(Credential),
    /// Nobody can say, so every request goes upstream.
    Unknown,
}

/// Decides where the scopes come from, given Rust's verdict on a credential
/// upstream accepted.
///
/// A refusal here means upstream and Rust disagree: the session was revoked
/// since the upgrade (upstream then closes the socket), or upstream knows
/// something Rust does not, such as its reusable development token. Either
/// way upstream has the last word, as it does when Rust cannot decide.
pub fn source(verdict: Result<Verified, Failure>, credential: Option<Credential>) -> Source {
    match (verdict, credential) {
        (Ok(verified), _) => Source::Verified(verified),
        (Err(_), Some(credential)) => Source::Lookup(credential),
        (Err(_), None) => Source::Unknown,
    }
}

/// The scopes in upstream's `GET /api/auth/session` answer. `None` unless the
/// session is authenticated and lists its exact `permissions`; the legacy
/// `scopes` field leaves out scopes that were split later.
pub fn granted(session_state: &[u8]) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct SessionState {
        authenticated: bool,
        #[serde(default)]
        permissions: Option<Vec<String>>,
    }
    let state: SessionState = serde_json::from_slice(session_state).ok()?;
    state.authenticated.then_some(state.permissions).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn a_bearer_token_or_cookie_can_be_presented_again() {
        assert_eq!(
            credential(
                &headers(&[("authorization", "Bearer abc")]),
                Some("orchestrationProtocol=2")
            ),
            Some(Credential {
                authorization: Some(HeaderValue::from_static("Bearer abc")),
                cookie: None,
            }),
        );
        assert_eq!(
            credential(&headers(&[("cookie", "t3_session=abc")]), None),
            Some(Credential {
                authorization: None,
                cookie: Some(HeaderValue::from_static("t3_session=abc")),
            }),
        );
    }

    #[test]
    fn tickets_dpop_and_missing_credentials_cannot() {
        let bearer = headers(&[("authorization", "Bearer abc")]);
        assert_eq!(
            credential(&bearer, Some("orchestrationProtocol=2&wsTicket=t")),
            None
        );
        assert_eq!(
            credential(&headers(&[("authorization", "DPoP abc")]), None),
            None
        );
        assert_eq!(
            credential(
                &headers(&[("authorization", "Bearer abc"), ("dpop", "proof")]),
                None
            ),
            None,
        );
        assert_eq!(
            credential(&headers(&[]), Some("orchestrationProtocol=2")),
            None
        );
    }

    #[test]
    fn an_empty_ticket_is_no_ticket() {
        let bearer = headers(&[("authorization", "Bearer abc")]);
        assert!(credential(&bearer, Some("wsTicket=&orchestrationProtocol=2")).is_some());
    }

    #[test]
    fn a_verified_session_needs_no_lookup_and_anything_else_asks_upstream() {
        let verified = Verified {
            session_id: "s".to_owned(),
            scopes: vec!["filesystem:read".to_owned()],
        };
        let bearer = Credential {
            authorization: Some(HeaderValue::from_static("Bearer abc")),
            cookie: None,
        };
        assert_eq!(
            source(Ok(verified.clone()), Some(bearer.clone())),
            Source::Verified(verified)
        );
        let refused = Err(Failure::Refused(auth::Refusal {
            cause: auth::Cause::Revoked,
            dpop: None,
        }));
        assert_eq!(
            source(refused.clone(), Some(bearer.clone())),
            Source::Lookup(bearer.clone())
        );
        assert_eq!(source(refused, None), Source::Unknown);
        let undecided = Err(Failure::Undecided(auth::Undecided::Store));
        assert_eq!(
            source(undecided.clone(), Some(bearer.clone())),
            Source::Lookup(bearer)
        );
        assert_eq!(source(undecided, None), Source::Unknown);
    }

    #[test]
    fn only_an_authenticated_session_with_permissions_grants_scopes() {
        assert_eq!(
            granted(br#"{"authenticated":true,"auth":{},"scopes":["orchestration:read"],"permissions":["orchestration:read","filesystem:read"]}"#),
            Some(vec!["orchestration:read".to_owned(), "filesystem:read".to_owned()]),
        );
        assert_eq!(granted(br#"{"authenticated":false,"auth":{}}"#), None);
        assert_eq!(
            granted(br#"{"authenticated":true,"auth":{},"scopes":["orchestration:read"]}"#),
            None
        );
        assert_eq!(granted(b"<html>"), None);
    }
}
