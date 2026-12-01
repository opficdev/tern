//! The active server's providers and their setup, as the AI services
//! settings reach them.

use std::collections::HashMap;

use super::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::{AuthState, InstallState};
use tern_protocol::server::ServerProvider;
use tern_providers::provider_settings::{self, Service};
use tokio::sync::oneshot;

/// Where a provider instance's setup through the server is, once the server
/// said.
#[derive(Debug, Clone, Default)]
pub struct SetupState {
    pub auth: Option<AuthState>,
    pub install: Option<InstallState>,
}

/// The active server's providers, as the AI services settings show them.
#[derive(Debug, Clone, Default)]
pub struct ProvidersState {
    /// Whether the server is connected, so a change can reach it.
    pub connected: bool,
    /// Whether the server runs on this Mac, so tern can run a provider's own
    /// sign-in here.
    pub local: bool,
    /// `None` until the server lists them.
    pub providers: Option<Vec<ServerProvider>>,
    /// Each provider instance's saved settings, by instance id.
    pub saved: serde_json::Map<String, serde_json::Value>,
    /// By instance id.
    pub setup: HashMap<String, SetupState>,
}

/// The active server's providers, where the settings page reads them. `None`
/// with no server.
#[derive(Default)]
pub struct ProvidersShown(pub Option<ProvidersState>);

impl Global for ProvidersShown {}

impl Workspace {
    /// Shows the active server's providers on the settings page, and follows
    /// the setup of those the server sets up itself.
    pub(super) fn show_providers(&mut self, cx: &mut Context<Self>) {
        // Whether the active server is on this Mac decides what the
        // accounts offer too.
        self.show_accounts(cx);
        let connected = self.status() == Some(&ConnectionStatus::Connected);
        let local = self
            .servers
            .active_key()
            .is_some_and(|key| local_server::is_loopback(key.origin()));
        let Some(server) = self.servers.active() else {
            cx.set_global(ProvidersShown(None));
            return;
        };
        let config = server.config.as_ref();
        let saved = config
            .map(|config| config.settings.provider_instances.clone())
            .unwrap_or_default();
        let providers = config.map(|config| config.providers.clone());
        let watched = providers
            .as_deref()
            .map(|providers| set_up_by_server(providers, &saved))
            .unwrap_or_default();
        if server.setup_watched != watched {
            server.backend.watch_provider_setup(watched.clone());
        }
        let state = ProvidersState {
            connected,
            local,
            providers,
            saved,
            setup: server.provider_setup.clone(),
        };
        if let Some(server) = self.servers.active_mut() {
            server.setup_watched = watched;
        }
        cx.set_global(ProvidersShown(Some(state)));
    }

    /// Takes in a provider instance's sign-in or install state.
    pub(super) fn receive_setup(
        &mut self,
        from: &ServerKey,
        instance: String,
        auth: Option<AuthState>,
        install: Option<InstallState>,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers.is_active(from);
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        let state = server.provider_setup.entry(instance.clone()).or_default();
        let signed_in = auth
            .as_ref()
            .is_some_and(|auth| auth.phase == tern_protocol::provider_setup::AuthPhase::Succeeded)
            && state.auth.as_ref().is_none_or(|before| {
                before.phase != tern_protocol::provider_setup::AuthPhase::Succeeded
            });
        let installed = install.as_ref().is_some_and(|install| {
            install.phase == tern_protocol::provider_setup::InstallPhase::Succeeded
        }) && state.install.as_ref().is_none_or(|before| {
            before.phase != tern_protocol::provider_setup::InstallPhase::Succeeded
        });
        if auth.is_some() {
            state.auth = auth;
        }
        if install.is_some() {
            state.install = install;
        }
        // The server does not check a provider again when a sign-in or an
        // install ends, as upstream's Codex setup notes, so ask.
        if signed_in || installed {
            server.backend.refresh_providers(Some(instance));
        }
        if active {
            self.show_providers(cx);
        }
    }

    fn active_backend_clone(&self) -> Option<Backend> {
        self.backend().cloned()
    }
}

/// The instances of the three services, each account of them, that the
/// server signs in or installs itself, whose setup tern follows.
fn set_up_by_server(
    providers: &[ServerProvider],
    saved: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    Service::ALL
        .into_iter()
        .flat_map(|service| tern_providers::accounts::instances(service, providers, saved))
        .filter(|instance| {
            provider_settings::provider(providers, &instance.id).is_some_and(|provider| {
                provider
                    .setup
                    .as_ref()
                    .is_some_and(|setup| setup.can_authenticate || setup.can_install)
            })
        })
        .map(|instance| instance.id)
        .collect()
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

fn backend(cx: &App) -> Option<Backend> {
    workspace(cx)?.read(cx).active_backend_clone()
}

/// Saves one provider instance's settings, whole, on the active server.
pub fn save_provider_instance(instance: &str, settings: serde_json::Value, cx: &App) {
    if let Some(backend) = backend(cx) {
        backend.save_provider_instance(instance, settings);
    }
}

/// Forgets one provider instance's settings on the active server.
pub fn remove_provider_instance(instance: &str, cx: &App) {
    if let Some(backend) = backend(cx) {
        backend.remove_provider_instance(instance);
    }
}

/// Takes a step of setting a provider up on the active server. `None` when
/// there is no server to send it to.
pub fn provider_setup(call: SetupCall, cx: &App) -> Option<oneshot::Receiver<Result<(), String>>> {
    Some(backend(cx)?.provider_setup(call))
}

/// Asks the active server to check a provider again.
pub fn refresh_provider(instance: Option<String>, cx: &App) {
    if let Some(backend) = backend(cx) {
        backend.refresh_providers(instance);
    }
}
