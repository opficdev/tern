//! Upstream's source control providers, which run in the provider bridge
//! (`bridge/src/sourceControl.ts`): the pull request in a Git status, `pullRequests.checks`,
//! `git.resolvePullRequest`, and the refine of a repository identity or status provider on a host
//! no definition claims. Why they run there and not in Rust is in
//! `docs/server-orchestration.md` ("Source control in own mode").
//!
//! Own mode started without a bridge has none to ask, and answers as upstream does when no
//! source control CLI answers.

use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tokio::runtime::Handle;

use tern_server_bridge::{self as bridge, BridgeError};

#[derive(Default)]
pub struct SourceControl {
    bridge: OnceLock<(Arc<bridge::Bridge>, Handle)>,
}

/// How the bridge answered a request that runs one of upstream's RPC handlers.
pub enum Exit {
    Success(Value),
    /// The failure, encoded with the RPC's error schema.
    Failure(Value),
    /// The payload does not match the RPC's schema.
    Invalid,
}

impl SourceControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Asks `bridge` from now on. Call it on the runtime the bridge runs on.
    pub fn attach(&self, bridge: Arc<bridge::Bridge>) {
        let _ = self.bridge.set((bridge, Handle::current()));
    }

    pub fn attached(&self) -> bool {
        self.bridge.get().is_some()
    }

    /// Sends a request, starting the bridge when needed; `None` without a bridge.
    pub async fn request(&self, method: &str, params: Value) -> Option<Result<Value, BridgeError>> {
        let (bridge, _) = self.bridge.get()?;
        Some(bridge.request(method, params).await)
    }

    /// [`request`](Self::request) from a thread outside the runtime, which it blocks.
    pub fn request_blocking(
        &self,
        method: &str,
        params: Value,
    ) -> Option<Result<Value, BridgeError>> {
        let (bridge, handle) = self.bridge.get()?;
        let bridge = bridge.clone();
        let method = method.to_owned();
        let (done, wait) = std::sync::mpsc::channel();
        handle.spawn(async move {
            let _ = done.send(bridge.request(&method, params).await);
        });
        Some(
            wait.recv()
                .unwrap_or(Err(BridgeError::Call(bridge::CallError::Closed))),
        )
    }

    /// Runs upstream's handler for `method` on `payload` (`pullRequests.checks`,
    /// `git.resolvePullRequest`); `None` without a bridge.
    pub async fn rpc(&self, method: &str, payload: Option<Value>) -> Option<Result<Exit, String>> {
        let answer = self
            .request(method, json!({ "payload": payload.unwrap_or(Value::Null) }))
            .await?;
        Some(match answer {
            Ok(answer) => {
                exit(answer).ok_or_else(|| format!("{method}: the bridge answered oddly"))
            }
            Err(BridgeError::Call(bridge::CallError::Failed(error)))
                if error.code == bridge::RpcError::INVALID_PARAMS =>
            {
                Ok(Exit::Invalid)
            }
            Err(error) => Err(error.to_string()),
        })
    }

    /// `sourceControl.remoteStatus`: the remote part of a status from the details Rust read.
    /// `None` without a bridge or when it could not answer, which is logged.
    pub fn remote_status(&self, cwd: &str, details: Value) -> Option<Exit> {
        let answer = self.request_blocking(
            "sourceControl.remoteStatus",
            json!({ "cwd": cwd, "details": details }),
        )?;
        match answer.map(exit) {
            Ok(Some(exit)) => Some(exit),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "the bridge did not look the pull request up");
                None
            }
        }
    }

    /// `sourceControl.resolveContext`: the provider the source control registry finds for a
    /// remote no definition claims, or `None` when none claims it or the bridge is not there.
    pub fn refine_provider(
        &self,
        cwd: &str,
        provider: &Value,
        remote_name: &str,
        remote_url: &str,
    ) -> Option<Value> {
        let context =
            json!({ "provider": provider, "remoteName": remote_name, "remoteUrl": remote_url });
        match self.request_blocking(
            "sourceControl.resolveContext",
            json!({ "cwd": cwd, "context": context }),
        )? {
            Ok(context) => context
                .get("provider")
                .filter(|provider| provider.is_object())
                .cloned(),
            Err(error) => {
                tracing::warn!(%error, "the bridge did not refine a status provider");
                None
            }
        }
    }

    /// `repositoryIdentity.refine`: the identity after the providers' refine, as
    /// `layerRepositoryIdentityResolver` runs it, or `None` when the bridge could not answer,
    /// where upstream keeps the identity as it was.
    pub fn refine_identity(&self, identity: &Value) -> Option<Value> {
        match self.request_blocking("repositoryIdentity.refine", json!({ "identity": identity }))? {
            Ok(identity) if identity.is_object() => Some(identity),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "the bridge did not refine a repository identity");
                None
            }
        }
    }
}

fn exit(answer: Value) -> Option<Exit> {
    match answer.get("exit")?.as_str()? {
        "success" => Some(Exit::Success(answer.get("value")?.clone())),
        "failure" => Some(Exit::Failure(answer.get("error")?.clone())),
        _ => None,
    }
}
