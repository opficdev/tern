//! The `/mcp` route, which reads `Own`; the MCP sessions' credentials and the tools offered are
//! in `tern-server-mcp`, re-exported here where they were.

use std::sync::Arc;

use hyper::body::Incoming;
use hyper::header;
use hyper::{Request, Response, StatusCode};

pub use tern_server_mcp::*;
use tern_server_wire::Body;

/// `/mcp`: refuses a browser origin, checks the credential, then passes the request on to the
/// bridge's MCP server.
pub async fn route(request: Request<Incoming>, own: Arc<super::Own>) -> Response<Body> {
    // The transport allows no browser Origin; refused before credentials, as the spec requires.
    if request.headers().contains_key(header::ORIGIN) {
        return empty(StatusCode::FORBIDDEN);
    }
    let mcp = own.turns.mcp.clone();
    let token = bearer(&request);
    let environment_id = own
        .environment()
        .map(|environment| environment.id.clone())
        .or_else(|| mcp.environment_id.get().cloned())
        .unwrap_or_default();
    let scope = match mcp.resolve(&token) {
        Some((caller, issued_at)) => Some(thread_scope(&environment_id, &caller, issued_at)),
        None if !token.is_empty() => {
            let access = own.access.clone();
            let presented = token.clone();
            tokio::task::spawn_blocking(move || {
                access.authenticate_mcp_client(&presented, now_ms())
            })
            .await
            .ok()
            .flatten()
            .map(|client| client_scope(&environment_id, &client))
        }
        None => None,
    };
    let Some(scope) = scope else {
        tracing::warn!("rejected MCP request with an unusable credential");
        return unauthorized(!token.is_empty());
    };
    forward(&mcp, request, &scope).await
}
