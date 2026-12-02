//! Forwards HTTP requests and WebSocket upgrades to the upstream server.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper::{Request, Response, StatusCode, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::TcpListener;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::reads::Reads;
use crate::rpc;
use crate::scopes::{self, Credential, Presented};

pub type Body = BoxBody<Bytes, hyper::Error>;

/// The upstream server and a pooled client to reach it.
#[derive(Clone)]
pub struct Upstream {
    /// `scheme://host:port`, without a path.
    origin: Arc<str>,
    client: Client<HttpConnector, Body>,
}

impl Upstream {
    /// `origin` is the upstream server's HTTP origin, such as
    /// `http://127.0.0.1:3773`.
    pub fn new(origin: &str) -> Result<Self, String> {
        let uri: Uri = origin
            .parse()
            .map_err(|error| format!("{origin} is not a URL: {error}"))?;
        match (uri.scheme_str(), uri.authority()) {
            (Some("http"), Some(authority)) => Ok(Self {
                origin: format!("http://{authority}").into(),
                client: Client::builder(TokioExecutor::new()).build_http(),
            }),
            _ => Err(format!(
                "{origin} must be an http:// origin, such as http://127.0.0.1:3773"
            )),
        }
    }

    /// The port upstream listens on.
    pub fn port(&self) -> u16 {
        self.origin
            .parse::<Uri>()
            .ok()
            .and_then(|uri| uri.port_u16())
            .unwrap_or(80)
    }

    fn uri(&self, path_and_query: &str) -> Uri {
        format!("{}{path_and_query}", self.origin)
            .parse()
            .expect("an origin and a request path form a URI")
    }

    /// The scopes of the session `credential` belongs to, as upstream reports
    /// them. `None` when upstream does not say.
    pub(crate) async fn session_scopes(&self, credential: &Credential) -> Option<Vec<String>> {
        let mut request = Request::get(self.uri("/api/auth/session"));
        if let Some(authorization) = &credential.authorization {
            request = request.header(header::AUTHORIZATION, authorization);
        }
        if let Some(cookie) = &credential.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let request = request
            .body(Empty::new().map_err(|never| match never {}).boxed())
            .ok()?;
        let response = self.client.request(request).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.into_body().collect().await.ok()?.to_bytes();
        scopes::granted(&body)
    }
}

/// Accepts connections until the listener fails.
pub async fn serve(
    listener: TcpListener,
    upstream: Upstream,
    reads: Arc<Reads>,
) -> std::io::Result<()> {
    loop {
        let (stream, peer) = listener.accept().await?;
        let upstream = upstream.clone();
        let reads = reads.clone();
        tokio::spawn(async move {
            let service = service_fn(move |request| {
                let upstream = upstream.clone();
                let reads = reads.clone();
                async move { Ok::<_, Infallible>(forward(request, peer, &upstream, reads).await) }
            });
            if let Err(error) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await
                // A browser drops idle keep-alive connections all the time.
                && !error.is_incomplete_message()
            {
                tracing::debug!(%peer, %error, "connection ended with an error");
            }
        });
    }
}

async fn forward(
    mut request: Request<Incoming>,
    peer: SocketAddr,
    upstream: &Upstream,
    reads: Arc<Reads>,
) -> Response<Body> {
    let started = Instant::now();
    let method = request.method().clone();
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str())
        .to_owned();
    let path = request.uri().path().to_owned();
    let upgrade = is_upgrade(request.headers());
    let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut request));

    let (mut parts, body) = request.into_parts();
    parts.uri = upstream.uri(&path_and_query);
    strip_hop_by_hop(&mut parts.headers, upgrade);
    append_forwarded_for(&mut parts.headers, peer);
    let rpc_session = (upgrade && path == "/ws").then(|| {
        // The proxy reads `/ws` messages, so they must not be compressed.
        parts.headers.remove(header::SEC_WEBSOCKET_EXTENSIONS);
        rpc::Session {
            upstream: upstream.clone(),
            presented: Presented::read(&parts.headers, &path_and_query, parts.uri.query()),
            reads,
        }
    });
    let request = Request::from_parts(parts, body.boxed());

    let mut response = match upstream.client.request(request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%method, path, %error, "upstream did not answer");
            return bad_gateway();
        }
    };
    tracing::debug!(
        %method,
        path,
        status = response.status().as_u16(),
        elapsed_ms = %crate::millis(started),
        "http",
    );

    if let Some(client_upgrade) = client_upgrade
        && response.status() == StatusCode::SWITCHING_PROTOCOLS
    {
        let upstream_upgrade = hyper::upgrade::on(&mut response);
        tokio::spawn(tunnel(client_upgrade, upstream_upgrade, rpc_session));
        let (parts, _) = response.into_parts();
        return Response::from_parts(parts, Empty::new().map_err(|never| match never {}).boxed());
    }

    let (mut parts, body) = response.into_parts();
    strip_hop_by_hop(&mut parts.headers, false);
    Response::from_parts(parts, body.boxed())
}

/// Joins the two upgraded connections: as RPC sockets for `/ws`, or byte for
/// byte for every other upgrade.
async fn tunnel(client: OnUpgrade, upstream: OnUpgrade, rpc_session: Option<rpc::Session>) {
    let (client, upstream) = match tokio::try_join!(client, upstream) {
        Ok(pair) => pair,
        Err(error) => {
            tracing::debug!(%error, "an upgrade did not complete");
            return;
        }
    };
    let (client, upstream) = (TokioIo::new(client), TokioIo::new(upstream));
    if let Some(session) = rpc_session {
        // A shell snapshot is one message that grows with the thread count.
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let client = WebSocketStream::from_raw_socket(client, Role::Server, Some(config)).await;
        let upstream = WebSocketStream::from_raw_socket(upstream, Role::Client, Some(config)).await;
        rpc::relay(client, upstream, session).await;
    } else {
        let (mut client, mut upstream) = (client, upstream);
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }
}

fn is_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
        && connection_tokens(headers).any(|token| token == "upgrade")
}

fn connection_tokens(headers: &HeaderMap) -> impl Iterator<Item = String> + '_ {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|token| token.trim().to_ascii_lowercase())
        .filter(|token| !token.is_empty())
}

/// Removes the headers that describe one connection rather than the request.
/// An upgrade keeps `Connection: upgrade` and `Upgrade`, which it needs.
fn strip_hop_by_hop(headers: &mut HeaderMap, upgrade: bool) {
    let named: Vec<HeaderName> = connection_tokens(headers)
        .filter(|token| !(upgrade && token == "upgrade"))
        .filter_map(|token| HeaderName::from_bytes(token.as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in [
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
    ] {
        headers.remove(name);
    }
    if !upgrade {
        headers.remove(header::CONNECTION);
        headers.remove(header::UPGRADE);
    }
}

/// Upstream trusts the last `X-Forwarded-For` entry from a loopback peer, as
/// it does behind Tailscale Serve, so sessions still record the real client.
fn append_forwarded_for(headers: &mut HeaderMap, peer: SocketAddr) {
    let ip = peer.ip().to_canonical().to_string();
    let value = match headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    {
        Some(earlier) => format!("{earlier}, {ip}"),
        None => ip,
    };
    if let Ok(value) = HeaderValue::from_str(&value) {
        headers.insert("x-forwarded-for", value);
    }
}

fn bad_gateway() -> Response<Body> {
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(
            Full::new(Bytes::from_static(b"The upstream server is not answering."))
                .map_err(|never| match never {})
                .boxed(),
        )
        .expect("a static response builds")
}
