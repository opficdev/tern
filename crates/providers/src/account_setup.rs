//! Setting up a Codex account just added, as upstream's add-account dialog
//! runs `ManagedCodexSetup` on its own: install the server's Codex if it
//! has none, then sign in with ChatGPT and open the sign-in page once. Each
//! step starts once; the dialog closes when the account is signed in.
//!
//! Ported from `setup`, `signIn`, `settleProviderInstall` and
//! `settleAuthorizationPage` in `CodexSetupSection.tsx` and
//! `CodexSetupSection.logic.ts`.

use tern_protocol::provider_setup::{
    AuthInteraction, AuthPhase, AuthState, InstallPhase, InstallState,
};
use tern_protocol::server::{AuthStatus, ServerProvider};

/// The sign-in method a new Codex account starts with, as upstream's.
pub const CHATGPT_METHOD: &str = "chatgpt";

/// What to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing until the server says more.
    Wait,
    /// Install the server's own Codex.
    Install,
    /// Start the ChatGPT sign-in.
    SignIn,
    /// Open the sign-in page in the browser.
    OpenPage(String),
    /// The account is signed in.
    Done,
    /// The install or the sign-in failed or was cancelled, with the
    /// server's words when it gave any. The user can start it again from
    /// the account's card.
    Failed(Option<String>),
}

/// Where setting up an account is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountSetup {
    install_started: bool,
    sign_in_started: bool,
    /// The sign-in flow whose page was opened.
    opened: Option<String>,
}

fn installing(install: &InstallState) -> bool {
    matches!(
        install.phase,
        InstallPhase::Downloading | InstallPhase::Extracting | InstallPhase::Verifying
    )
}

impl AccountSetup {
    /// The next step, given the instance's provider, install and sign-in
    /// state as the server last sent them. A step it returns counts as
    /// started.
    pub fn next(
        &mut self,
        provider: Option<&ServerProvider>,
        install: Option<&InstallState>,
        auth: Option<&AuthState>,
    ) -> Step {
        let signed_in = provider
            .and_then(|provider| provider.auth.as_ref())
            .is_some_and(|auth| auth.status == AuthStatus::Authenticated);
        if signed_in {
            return Step::Done;
        }
        // The server lists the new instance, and how it sets it up, first.
        let Some(setup) = provider.and_then(|provider| provider.setup.as_ref()) else {
            return Step::Wait;
        };
        if !self.sign_in_started {
            if setup.can_install {
                let Some(install) = install else {
                    return Step::Wait;
                };
                if installing(install) {
                    return Step::Wait;
                }
                let has_runtime = install.installed_version.is_some();
                if !has_runtime {
                    if self.install_started {
                        return match install.phase {
                            InstallPhase::Failed | InstallPhase::Cancelled => {
                                Step::Failed(install.message.clone())
                            }
                            _ => Step::Wait,
                        };
                    }
                    self.install_started = true;
                    return Step::Install;
                }
            }
            if !setup.can_authenticate {
                return Step::Wait;
            }
            // Codex signs in once its state is known, as upstream's button
            // waits for it.
            if auth.is_none() {
                return Step::Wait;
            }
            self.sign_in_started = true;
            return Step::SignIn;
        }
        let Some(auth) = auth else {
            return Step::Wait;
        };
        match auth.phase {
            AuthPhase::Succeeded => Step::Done,
            AuthPhase::Failed | AuthPhase::Cancelled if auth.flow_id.is_some() => {
                Step::Failed(auth.message.clone())
            }
            AuthPhase::Waiting => {
                let url = match &auth.interaction {
                    Some(AuthInteraction::Browser { url, .. }) => Some(url.clone()),
                    _ => auth.authorization_url.clone(),
                };
                match (url, &auth.flow_id) {
                    (Some(url), Some(flow)) if self.opened.as_ref() != Some(flow) => {
                        self.opened = Some(flow.clone());
                        Step::OpenPage(url)
                    }
                    _ => Step::Wait,
                }
            }
            _ => Step::Wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn provider(auth: &str) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": "codex_a", "driver": "codex", "enabled": true,
            "installed": false, "status": "warning", "models": [],
            "auth": { "status": auth },
            "setup": { "canAuthenticate": true, "canInstall": true },
        }))
        .unwrap()
    }

    fn install(phase: &str, installed: Option<&str>) -> InstallState {
        serde_json::from_value(json!({
            "operationId": "op", "phase": phase, "installedVersion": installed,
        }))
        .unwrap()
    }

    fn auth(value: Value) -> AuthState {
        let mut base = json!({
            "instanceId": "codex_a", "phase": "idle", "flowId": null,
            "authorizationUrl": null, "expiresAt": null, "message": null,
        });
        base.as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn waits_for_the_server_to_list_the_account() {
        let mut setup = AccountSetup::default();
        assert_eq!(setup.next(None, None, None), Step::Wait);
        let unknown = provider("unknown");
        assert_eq!(setup.next(Some(&unknown), None, None), Step::Wait);
    }

    #[test]
    fn installs_once_then_signs_in() {
        let mut setup = AccountSetup::default();
        let p = provider("unauthenticated");
        let idle = auth(json!({}));
        let none = install("idle", None);
        assert_eq!(
            setup.next(Some(&p), Some(&none), Some(&idle)),
            Step::Install
        );
        // The old state is still there until the server sends the new one.
        assert_eq!(setup.next(Some(&p), Some(&none), Some(&idle)), Step::Wait);
        let running = install("downloading", None);
        assert_eq!(
            setup.next(Some(&p), Some(&running), Some(&idle)),
            Step::Wait
        );
        let done = install("succeeded", Some("1.0.0"));
        assert_eq!(setup.next(Some(&p), Some(&done), Some(&idle)), Step::SignIn);
        assert_eq!(setup.next(Some(&p), Some(&done), Some(&idle)), Step::Wait);
    }

    #[test]
    fn a_failed_install_stops() {
        let mut setup = AccountSetup::default();
        let p = provider("unauthenticated");
        let idle = auth(json!({}));
        setup.next(Some(&p), Some(&install("idle", None)), Some(&idle));
        let mut failed = install("failed", None);
        failed.message = Some("No space".into());
        assert_eq!(
            setup.next(Some(&p), Some(&failed), Some(&idle)),
            Step::Failed(Some("No space".into()))
        );
    }

    #[test]
    fn signs_in_at_once_with_a_runtime() {
        let mut setup = AccountSetup::default();
        let p = provider("unauthenticated");
        let ready = install("idle", Some("1.0.0"));
        assert_eq!(setup.next(Some(&p), Some(&ready), None), Step::Wait);
        let idle = auth(json!({}));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&idle)),
            Step::SignIn
        );
    }

    #[test]
    fn opens_each_flows_page_once() {
        let mut setup = AccountSetup::default();
        let p = provider("unauthenticated");
        let ready = install("idle", Some("1.0.0"));
        setup.next(Some(&p), Some(&ready), Some(&auth(json!({}))));
        let starting = auth(json!({ "phase": "starting", "flowId": "f1" }));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&starting)),
            Step::Wait
        );
        let waiting = auth(json!({
            "phase": "waiting", "flowId": "f1",
            "interaction": { "type": "browser", "id": "i", "url": "https://auth.openai.com/x", "requiresConsent": false },
        }));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&waiting)),
            Step::OpenPage("https://auth.openai.com/x".into())
        );
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&waiting)),
            Step::Wait
        );
        let by_url = auth(json!({
            "phase": "waiting", "flowId": "f2", "authorizationUrl": "https://auth.openai.com/y",
        }));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&by_url)),
            Step::OpenPage("https://auth.openai.com/y".into())
        );
    }

    #[test]
    fn ends_signed_in_or_failed() {
        let mut setup = AccountSetup::default();
        let p = provider("unauthenticated");
        let ready = install("idle", Some("1.0.0"));
        setup.next(Some(&p), Some(&ready), Some(&auth(json!({}))));
        let cancelled = auth(json!({ "phase": "cancelled", "flowId": "f1", "message": "Stopped" }));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&cancelled)),
            Step::Failed(Some("Stopped".into()))
        );
        let succeeded = auth(json!({ "phase": "succeeded", "flowId": "f1" }));
        assert_eq!(
            setup.next(Some(&p), Some(&ready), Some(&succeeded)),
            Step::Done
        );
        let signed_in = provider("authenticated");
        assert_eq!(setup.next(Some(&signed_in), None, None), Step::Done);
    }
}
