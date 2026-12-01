//! Which scopes a socket's session holds, for the methods Rust answers.
//!
//! Upstream authenticates every socket at the upgrade and checks each RPC's
//! scope itself. A method answered in Rust must check its scope too, so the
//! proxy asks upstream for the session's scopes with the credential the
//! upgrade carried.

use hyper::HeaderMap;
use hyper::header::{self, HeaderValue};
use serde::Deserialize;

/// A credential the proxy may present again to read its session: a bearer
/// token or a browser session cookie.
#[derive(Debug, Clone, PartialEq)]
pub struct Credential {
    pub authorization: Option<HeaderValue>,
    pub cookie: Option<HeaderValue>,
}

/// The credential an upgrade request carried, when the proxy can present it
/// again. A one-time `wsTicket` is used up by the upgrade, and a DPoP token
/// needs a fresh proof from the client's key, so neither can.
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
