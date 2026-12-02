//! The server settings file, `userdata/settings.json`, as own mode keeps it.
//!
//! The file holds only what differs from the defaults, as upstream writes it.
//! The settings clients see are the defaults recorded from upstream
//! (`baseline/settings-defaults.json`) with the file laid over them. Own mode
//! applies the changes tern makes, exactly as upstream's
//! `applyServerSettingsPatch` does, and refuses the rest until a client
//! needs them; `docs/server-orchestration.md` lists what is left out.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

const DEFAULTS: &str = include_str!("baseline/settings-defaults.json");

/// Patch keys own mode applies. Upstream's patch has many more; those are
/// refused, so no change is half applied.
const APPLIED: &[&str] = &["promptSuggestionsEnabled", "setModelFavorites"];

/// The maps that hold a project's overrides: the entry itself, and the
/// per-setting maps upstream still writes beside it
/// (`deriveLegacyProjectOverrides`).
const PROJECT_OVERRIDE_MAPS: &[&str] = &[
    "projectSettingsOverrides",
    "projectScriptOverrides",
    "projectAutoPullOverrides",
    "projectAgentBrowserAccessOverrides",
];

/// How long the file must stay quiet before a change on disk is read, since
/// one save can arrive as several events, as upstream waits too.
const SETTLE: Duration = Duration::from_millis(100);

pub struct Settings {
    path: PathBuf,
    defaults: Map<String, Value>,
    /// The file as last read. `Err` holds why it could not be read, and
    /// then the defaults are served and writes are refused, as upstream does.
    file: Mutex<Result<Map<String, Value>, String>>,
    /// The settings as last sent to subscribers.
    last: Mutex<Value>,
    changes: broadcast::Sender<Value>,
    writing: tokio::sync::Mutex<()>,
}

/// `server.updateSettings`'s input.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInput {
    #[serde(default)]
    patch: Map<String, Value>,
    #[serde(default)]
    provider_instance_mutation: Option<Mutation>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum Mutation {
    Create {
        #[serde(rename = "instanceId")]
        instance_id: String,
        instance: Value,
    },
    Upsert {
        #[serde(rename = "instanceId")]
        instance_id: String,
        instance: Value,
    },
    Remove {
        #[serde(rename = "instanceId")]
        instance_id: String,
    },
}

#[derive(Deserialize)]
struct FavoriteChange {
    provider: String,
    model: String,
    favorite: bool,
}

impl Settings {
    /// Reads the file at `path`, which may not exist yet.
    pub fn open(path: impl Into<PathBuf>) -> Arc<Self> {
        let path = path.into();
        let defaults = match serde_json::from_str(DEFAULTS) {
            Ok(Value::Object(defaults)) => defaults,
            _ => unreachable!("the recorded defaults are an object"),
        };
        let file = read(&path);
        let settings = Arc::new(Self {
            path,
            defaults,
            file: Mutex::new(file),
            last: Mutex::new(Value::Null),
            changes: broadcast::channel(16).0,
            writing: tokio::sync::Mutex::new(()),
        });
        *settings.last.lock().expect("last lock") = settings.current();
        settings
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The settings as clients see them.
    pub fn current(&self) -> Value {
        let file = self.file.lock().expect("file lock");
        let mut settings = Value::Object(self.defaults.clone());
        if let Ok(file) = &*file {
            merge(&mut settings, &Value::Object(file.clone()));
        }
        if let Some(Value::Object(instances)) = settings.get_mut("providerInstances") {
            for instance in instances.values_mut() {
                fold_enabled(instance);
            }
        }
        settings
    }

    /// The settings after each change, from the moment of subscribing.
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.changes.subscribe()
    }

    /// Applies `server.updateSettings`. The error is a `ServerSettingsError`
    /// as upstream encodes it.
    pub async fn update(&self, input: &Value) -> Result<Value, Value> {
        let _writing = self.writing.lock().await;
        // Read again first, so an edit made on disk since is kept.
        let file = read(&self.path);
        *self.file.lock().expect("file lock") = file.clone();
        let mut file = file.map_err(|cause| self.error("read-file", Some(cause), None))?;
        let input: UpdateInput = serde_json::from_value(input.clone())
            .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
        if let Some(key) = input
            .patch
            .keys()
            .find(|key| !APPLIED.contains(&key.as_str()))
        {
            return Err(self.error(
                "normalize",
                Some(format!("tern-server does not apply {key} yet")),
                None,
            ));
        }
        let current = self.current();

        if let Some(enabled) = input.patch.get("promptSuggestionsEnabled") {
            self.set(&mut file, "promptSuggestionsEnabled", enabled.clone());
        }
        if let Some(changes) = input.patch.get("setModelFavorites") {
            let changes: Vec<FavoriteChange> = serde_json::from_value(changes.clone())
                .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
            let favorites = apply_favorites(&current["favorites"], &changes);
            self.set(&mut file, "favorites", favorites);
        }
        if let Some(mutation) = input.provider_instance_mutation {
            let instances = current["providerInstances"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let mut stored = match file.remove("providerInstances") {
                Some(Value::Object(stored)) => stored,
                _ => Map::new(),
            };
            match mutation {
                Mutation::Create {
                    instance_id,
                    instance,
                } => {
                    if instances.contains_key(&instance_id) {
                        return Err(self.error(
                            "create-provider-instance",
                            None,
                            Some(&instance_id),
                        ));
                    }
                    stored.insert(instance_id, instance);
                }
                Mutation::Upsert {
                    instance_id,
                    instance,
                } => {
                    stored.insert(instance_id, instance);
                }
                Mutation::Remove { instance_id } => {
                    stored.remove(&instance_id);
                }
            }
            for instance in stored.values_mut() {
                fold_enabled(instance);
            }
            self.set(&mut file, "providerInstances", Value::Object(stored));
        }

        write(&self.path, &file)
            .map_err(|cause| self.error("write-file", Some(cause.to_string()), None))?;
        *self.file.lock().expect("file lock") = Ok(file);
        let settings = self.current();
        self.publish(settings.clone());
        Ok(settings)
    }

    /// Drops a deleted project's overrides, as upstream's project delete
    /// does (`deletedProjectOverridePatch`): the entry goes, with the
    /// per-setting maps upstream derives from it, unless it keeps a worktree
    /// cleanup rule for the project's deleted threads, which then stays with
    /// no provider instances. Best effort, as upstream: a failure is logged
    /// and the delete stands.
    pub async fn clear_project_overrides(&self, project_id: &str) {
        let _writing = self.writing.lock().await;
        let mut file = match read(&self.path) {
            Ok(file) => file,
            Err(cause) => {
                tracing::warn!(
                    project_id,
                    cause,
                    "cannot clear a deleted project's overrides"
                );
                return;
            }
        };
        let keeps_cleanup = file
            .get("projectSettingsOverrides")
            .and_then(|overrides| overrides.get(project_id))
            .is_some_and(|entry| entry.get("worktreeCleanup").is_some());
        let mut changed = false;
        if keeps_cleanup {
            let entry = &mut file["projectSettingsOverrides"][project_id];
            if entry.get("providerInstances") != Some(&json!({})) {
                entry["providerInstances"] = json!({});
                changed = true;
            }
        } else {
            for key in PROJECT_OVERRIDE_MAPS {
                let Some(Value::Object(map)) = file.get_mut(*key) else {
                    continue;
                };
                if map.remove(project_id).is_none() {
                    continue;
                }
                changed = true;
                if map.is_empty() {
                    file.remove(*key);
                }
            }
        }
        if !changed {
            return;
        }
        if let Err(cause) = write(&self.path, &file) {
            tracing::warn!(project_id, %cause, "cannot clear a deleted project's overrides");
            return;
        }
        *self.file.lock().expect("file lock") = Ok(file);
        self.publish(self.current());
    }

    /// Reads the file again after a change on disk, and tells subscribers
    /// when the settings changed.
    pub fn reload(&self) {
        *self.file.lock().expect("file lock") = read(&self.path);
        self.publish(self.current());
    }

    /// Follows changes other programs make to the file until the returned
    /// watcher is dropped.
    pub fn watch(self: &Arc<Self>) -> notify::Result<notify::RecommendedWatcher> {
        use notify::Watcher;
        let dir = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        std::fs::create_dir_all(&dir).map_err(notify::Error::io)?;
        let name = self.path.file_name().map(ToOwned::to_owned);
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && event
                        .paths
                        .iter()
                        .any(|path| path.file_name() == name.as_deref())
                {
                    let _ = sender.send(());
                }
            })?;
        watcher.watch(&dir, notify::RecursiveMode::NonRecursive)?;
        let settings = Arc::downgrade(self);
        tokio::spawn(async move {
            while events.recv().await.is_some() {
                // Wait for the burst to end.
                while let Ok(Some(())) = tokio::time::timeout(SETTLE, events.recv()).await {}
                let Some(settings) = settings.upgrade() else {
                    return;
                };
                let _writing = settings.writing.lock().await;
                settings.reload();
            }
        });
        Ok(watcher)
    }

    fn publish(&self, settings: Value) {
        let mut last = self.last.lock().expect("last lock");
        if *last != settings {
            *last = settings.clone();
            let _ = self.changes.send(settings);
        }
    }

    /// Stores `value` under `key` in the file, or drops the key when the
    /// value is the default, as upstream strips defaults before it writes.
    fn set(&self, file: &mut Map<String, Value>, key: &str, value: Value) {
        if self.defaults.get(key) == Some(&value) {
            file.remove(key);
        } else {
            file.insert(key.to_owned(), value);
        }
    }

    fn error(&self, operation: &str, cause: Option<String>, instance: Option<&str>) -> Value {
        let mut error = json!({
            "_tag": "ServerSettingsError",
            "settingsPath": self.path,
            "operation": operation,
        });
        if let Some(instance) = instance {
            error["providerInstanceId"] = json!(instance);
        }
        if let Some(cause) = cause {
            error["cause"] = json!(cause);
        }
        error
    }
}

/// The file's settings, `{}` when it does not exist.
fn read(path: &Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.to_string()),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(&text) {
        Ok(Value::Object(file)) => Ok(file),
        Ok(_) => Err("settings.json does not hold an object".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Writes the file as upstream does: two-space JSON and a newline, through a
/// temporary file renamed over it, so a reader never sees half of it.
fn write(path: &Path, file: &Map<String, Value>) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut text = serde_json::to_string_pretty(file).expect("settings serialize");
    text.push('\n');
    let temporary = dir.join(format!(
        ".settings.json.{}.{}.tmp",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    let result = (|| {
        let mut handle = std::fs::File::create(&temporary)?;
        handle.write_all(text.as_bytes())?;
        handle.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Lays `over` on `base`: objects merge key by key, anything else replaces.
fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, over) => *base = over.clone(),
    }
}

/// Upstream's `foldProviderInstanceEnabledFlags`: an `enabled` flag inside an
/// instance's config moves up to the instance, and either flag set to false
/// wins.
fn fold_enabled(instance: &mut Value) {
    let Some(instance) = instance.as_object_mut() else {
        return;
    };
    let Some(Value::Object(config)) = instance.get_mut("config") else {
        return;
    };
    let Some(Value::Bool(config_enabled)) = config.get("enabled").cloned() else {
        return;
    };
    config.remove("enabled");
    let enabled = match instance.get("enabled") {
        Some(Value::Bool(false)) => false,
        _ if !config_enabled => false,
        Some(Value::Bool(enabled)) => *enabled,
        _ => config_enabled,
    };
    instance.insert("enabled".into(), Value::Bool(enabled));
}

/// Upstream's `setModelFavorites`: each change says the state it wants, and
/// a new favorite goes last.
fn apply_favorites(current: &Value, changes: &[FavoriteChange]) -> Value {
    let mut favorites: Vec<Value> = current.as_array().cloned().unwrap_or_default();
    let same = |favorite: &Value, change: &FavoriteChange| {
        favorite["provider"] == change.provider && favorite["model"] == change.model
    };
    for change in changes {
        let exists = favorites.iter().any(|favorite| same(favorite, change));
        if change.favorite {
            if !exists {
                favorites.push(json!({ "provider": change.provider, "model": change.model }));
            }
        } else {
            favorites.retain(|favorite| !same(favorite, change));
        }
    }
    Value::Array(favorites)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> (tempfile::TempDir, Arc<Settings>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path().join("userdata/settings.json"));
        (dir, settings)
    }

    fn file(settings: &Settings) -> Value {
        serde_json::from_str(&std::fs::read_to_string(settings.path()).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn a_missing_file_reads_as_the_defaults() {
        let (_dir, settings) = settings();
        let current = settings.current();
        assert_eq!(current["promptSuggestionsEnabled"], json!(false));
        assert_eq!(current["favorites"], Value::Null);
        assert_eq!(current["providerInstances"], json!({}));
        assert_eq!(current, Value::Object(settings.defaults.clone()));
    }

    #[tokio::test]
    async fn the_file_keeps_only_what_differs_from_the_defaults() {
        let (_dir, settings) = settings();
        let on = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap();
        assert_eq!(on["promptSuggestionsEnabled"], json!(true));
        assert_eq!(file(&settings), json!({ "promptSuggestionsEnabled": true }));
        let text = std::fs::read_to_string(settings.path()).unwrap();
        assert_eq!(text, "{\n  \"promptSuggestionsEnabled\": true\n}\n");

        settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": false } }))
            .await
            .unwrap();
        assert_eq!(file(&settings), json!({}));
    }

    #[tokio::test]
    async fn favorites_follow_each_change_in_order() {
        let (_dir, settings) = settings();
        let change = |provider: &str, model: &str, favorite: bool| json!({ "provider": provider, "model": model, "favorite": favorite });
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("claudeAgent", "opus", true),
                change("codex", "gpt", true),
                change("claudeAgent", "opus", true),
            ] } }))
            .await
            .unwrap();
        assert_eq!(
            after["favorites"],
            json!([
                { "provider": "claudeAgent", "model": "opus" },
                { "provider": "codex", "model": "gpt" },
            ])
        );
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("claudeAgent", "opus", false),
                change("claudeAgent", "opus", true),
            ] } }))
            .await
            .unwrap();
        assert_eq!(
            after["favorites"],
            json!([
                { "provider": "codex", "model": "gpt" },
                { "provider": "claudeAgent", "model": "opus" },
            ])
        );
        // An emptied list differs from the default `null`, as upstream keeps it.
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("codex", "gpt", false),
                change("claudeAgent", "opus", false),
            ] } }))
            .await
            .unwrap();
        assert_eq!(after["favorites"], json!([]));
        assert_eq!(file(&settings), json!({ "favorites": [] }));
    }

    #[tokio::test]
    async fn provider_instances_are_created_replaced_and_removed() {
        let (_dir, settings) = settings();
        let instance = json!({ "driver": "claudeAgent", "displayName": "Work" });
        let create = json!({
            "patch": {},
            "providerInstanceMutation": {
                "operation": "create", "instanceId": "claude_work", "instance": instance,
            },
        });
        let after = settings.update(&create).await.unwrap();
        assert_eq!(after["providerInstances"]["claude_work"], instance);

        let again = settings.update(&create).await.unwrap_err();
        assert_eq!(again["operation"], json!("create-provider-instance"));
        assert_eq!(again["providerInstanceId"], json!("claude_work"));

        // A config flag moves up to the instance, and false wins.
        let after = settings
            .update(&json!({
                "patch": {},
                "providerInstanceMutation": {
                    "operation": "upsert", "instanceId": "claude_work",
                    "instance": { "driver": "claudeAgent", "enabled": true, "config": { "enabled": false, "home": "~/.claude-work" } },
                },
            }))
            .await
            .unwrap();
        assert_eq!(
            after["providerInstances"]["claude_work"],
            json!({ "driver": "claudeAgent", "enabled": false, "config": { "home": "~/.claude-work" } })
        );
        assert_eq!(
            file(&settings)["providerInstances"]["claude_work"]["enabled"],
            json!(false)
        );

        settings
            .update(&json!({
                "patch": {},
                "providerInstanceMutation": { "operation": "remove", "instanceId": "claude_work" },
            }))
            .await
            .unwrap();
        assert_eq!(file(&settings), json!({}));
    }

    #[tokio::test]
    async fn other_changes_are_refused_and_nothing_is_written() {
        let (_dir, settings) = settings();
        let error = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true, "defaultRuntimeMode": "auto" } }))
            .await
            .unwrap_err();
        assert_eq!(error["_tag"], json!("ServerSettingsError"));
        assert_eq!(error["operation"], json!("normalize"));
        assert!(!settings.path().exists());
    }

    #[tokio::test]
    async fn a_file_it_cannot_read_serves_the_defaults_and_refuses_writes() {
        let (_dir, settings) = settings();
        std::fs::create_dir_all(settings.path().parent().unwrap()).unwrap();
        std::fs::write(settings.path(), "{ not json").unwrap();
        let error = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap_err();
        assert_eq!(error["operation"], json!("read-file"));
        assert_eq!(settings.current(), Value::Object(settings.defaults.clone()));
        assert_eq!(
            std::fs::read_to_string(settings.path()).unwrap(),
            "{ not json"
        );
    }

    #[tokio::test]
    async fn an_update_keeps_what_was_edited_on_disk_and_reaches_subscribers() {
        let (_dir, settings) = settings();
        let mut changes = settings.subscribe();
        std::fs::create_dir_all(settings.path().parent().unwrap()).unwrap();
        std::fs::write(settings.path(), r#"{ "defaultRuntimeMode": "auto" }"#).unwrap();
        let after = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap();
        assert_eq!(after["defaultRuntimeMode"], json!("auto"));
        assert_eq!(
            file(&settings),
            json!({ "defaultRuntimeMode": "auto", "promptSuggestionsEnabled": true })
        );
        assert_eq!(changes.recv().await.unwrap(), after);
    }

    #[tokio::test]
    async fn a_change_on_disk_reaches_subscribers_once() {
        let (_dir, settings) = settings();
        let _watcher = settings.watch().unwrap();
        let mut changes = settings.subscribe();
        std::fs::write(settings.path(), r#"{ "promptSuggestionsEnabled": true }"#).unwrap();
        let changed = tokio::time::timeout(Duration::from_secs(10), changes.recv())
            .await
            .expect("the change is seen")
            .unwrap();
        assert_eq!(changed["promptSuggestionsEnabled"], json!(true));
        // Writing the same settings again sends nothing.
        std::fs::write(settings.path(), "{\"promptSuggestionsEnabled\":true}\n").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), changes.recv())
                .await
                .is_err()
        );
    }
}
