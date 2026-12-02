//! Fakes of a server's providers and of the Claude accounts tern keeps, for
//! tests and examples that run without a server. Behind the `testing`
//! feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::server::ServerProvider;

use crate::claude_accounts::Account;

/// A server's providers: Codex and Claude Code signed in and ready, each
/// with a few models, and the Antigravity runtime not installed.
pub fn providers() -> Vec<ServerProvider> {
    [
        json!({
            "instanceId": "codex", "driver": "codex", "displayName": "Codex",
            "enabled": true, "installed": true, "version": "0.98.0", "status": "ready",
            "auth": { "status": "authenticated", "type": "chatgpt", "email": "dev@example.com" },
            "models": [
                { "slug": "gpt-5.5", "name": "GPT-5.5", "isDefault": true },
                { "slug": "gpt-5.5-mini", "name": "GPT-5.5 Mini" },
            ],
        }),
        json!({
            "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude Code",
            "enabled": true, "installed": true, "version": "2.4.1", "status": "ready",
            "auth": { "status": "authenticated", "label": "Claude Max Subscription" },
            "models": [
                { "slug": "claude-opus-5-5", "name": "Claude Opus 5.5", "shortName": "Opus 5.5", "isDefault": true },
                { "slug": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5", "shortName": "Sonnet 5.5" },
            ],
        }),
        json!({
            "instanceId": "antigravity", "driver": "antigravity", "displayName": "Antigravity",
            "enabled": false, "installed": false, "status": "disabled", "models": [],
        }),
    ]
    .into_iter()
    .map(|value| serde_json::from_value(value).expect("a fake provider"))
    .collect()
}

/// The id of the fake account the CLI is signed in to.
pub const SIGNED_IN: &str = "account-1";

/// Four Claude accounts around `now`: the one signed in, half used; one the
/// user named, whose weekly window is nearly full and resets in two days;
/// one at its limit for another hour; and one whose limits tern has not
/// seen.
pub fn claude_accounts(now: Timestamp) -> Vec<Account> {
    let checked = now.to_string();
    let resets = |hours: i64| (now + hours.hours()).to_string();
    [
        json!({
            "id": SIGNED_IN, "email": "work@example.com", "oauthAccount": {},
            "limits": { "checkedAt": checked, "windows": [
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 48.0, "resetsAt": resets(3) },
                { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 31.0, "resetsAt": resets(100) },
            ] },
        }),
        json!({
            "id": "account-2", "label": "Personal", "email": "me@example.com", "oauthAccount": {},
            "limits": { "checkedAt": checked, "windows": [
                { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 92.0, "resetsAt": resets(48) },
            ] },
        }),
        json!({
            "id": "account-3", "email": "jiwoo.lee@example.com", "oauthAccount": {},
            "limits": { "checkedAt": checked, "windows": [
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 100.0, "resetsAt": resets(1) },
            ] },
        }),
        json!({
            "id": "account-4", "email": "studio@example.org", "organization": "Example Studio",
            "oauthAccount": {},
        }),
    ]
    .into_iter()
    .map(|value| serde_json::from_value(value).expect("a fake account"))
    .collect()
}
