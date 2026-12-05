//! `filesystem.browse`: the folders under a partly typed path, for the
//! folder picker.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::wire::{Defect, ErrorValue, Fields};
use super::{Outcome, Reads, collation, node};

/// A link to an unresponsive network share must not hold up the local
/// entries beside it.
const SYMLINK_TARGET_STAT_TIMEOUT: Duration = Duration::from_secs(1);
/// A timed-out stat cannot be cancelled, so few run at once.
const MAX_PENDING_SYMLINK_TARGET_STATS: usize = 2;
static PENDING_SYMLINK_TARGET_STATS: AtomicUsize = AtomicUsize::new(0);

const PARTIAL_PATH_MAX_LENGTH: usize = 512;

struct Input<'a> {
    partial_path: &'a str,
    cwd: Option<&'a str>,
}

fn decode(payload: &Value) -> Option<Input<'_>> {
    let fields = Fields::of(payload)?;
    let partial_path = fields
        .trimmed_non_empty("partialPath")
        .filter(|path| super::wire::js_length(path) <= PARTIAL_PATH_MAX_LENGTH)?;
    let cwd = fields.optional_trimmed_non_empty("cwd")?;
    Some(Input { partial_path, cwd })
}

enum BrowseError {
    WindowsPathUnsupported,
    CurrentProjectRequired,
    ReadDirectory {
        parent_path: String,
        cause: std::io::Error,
    },
}

pub fn answer(reads: &Reads, payload: &Value) -> Outcome {
    let Some(input) = decode(payload) else {
        return Outcome::Unanswered;
    };
    let Some(home) = reads.home() else {
        return Outcome::Unanswered;
    };
    match browse(&input, home) {
        Some(Ok(value)) => Outcome::Value(value),
        Some(Err(error)) => Outcome::Failure(failure(&input, error)),
        None => Outcome::Unanswered,
    }
}

/// `None` when the answer would depend on upstream's working directory.
fn browse(input: &Input<'_>, home: &str) -> Option<Result<Value, BrowseError>> {
    let resolved = match resolve_target(input, home)? {
        Ok(resolved) => resolved,
        Err(error) => return Some(Err(error)),
    };
    let ends_with_separator =
        input.partial_path.ends_with(['/', '\\']) || input.partial_path == "~";
    let (parent_path, prefix) = if ends_with_separator {
        (resolved, String::new())
    } else {
        (node::dirname(&resolved), node::basename(&resolved))
    };
    let dirents = match super::read_dir(&parent_path) {
        Ok(dirents) => dirents,
        Err(error) if matches!(node::error_code(&error), "EACCES" | "EPERM") => Vec::new(),
        Err(cause) => {
            return Some(Err(BrowseError::ReadDirectory { parent_path, cause }));
        }
    };
    let show_hidden = ends_with_separator || prefix.starts_with('.');
    let lower_prefix = prefix.to_lowercase();
    let mut entries = Vec::new();
    let mut symlinks = Vec::new();
    for dirent in dirents {
        let name = dirent.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&lower_prefix)
            || (!show_hidden && name.starts_with('.'))
        {
            continue;
        }
        let full_path = node::join(&[&parent_path, &name]);
        match dirent.file_type() {
            Ok(kind) if kind.is_dir() => entries.push((name, full_path)),
            Ok(kind) if kind.is_symlink() => symlinks.push((name, full_path)),
            _ => {}
        }
    }
    for (name, full_path) in symlinks {
        if stat_is_directory(&full_path) {
            entries.push((name, full_path));
        }
    }
    entries.sort_by_cached_key(|(name, _)| collation::SortKey::new(name, true));
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|(name, full_path)| json!({ "name": name, "fullPath": full_path }))
        .collect();
    Some(Ok(json!({ "parentPath": parent_path, "entries": entries })))
}

fn resolve_target(input: &Input<'_>, home: &str) -> Option<Result<String, BrowseError>> {
    let partial = input.partial_path;
    if cfg!(not(windows)) && node::is_windows_absolute_path(partial) {
        return Some(Err(BrowseError::WindowsPathUnsupported));
    }
    if !node::is_explicit_relative_path(partial) {
        return node::resolve(&[&node::expand_home(partial, home)]).map(Ok);
    }
    let Some(cwd) = input.cwd else {
        return Some(Err(BrowseError::CurrentProjectRequired));
    };
    node::resolve(&[&node::expand_home(cwd, home), partial]).map(Ok)
}

/// Whether a link leads to a folder, giving up after a second and leaving
/// most of the threads to other work while a share hangs.
fn stat_is_directory(path: &str) -> bool {
    let pending = PENDING_SYMLINK_TARGET_STATS.fetch_add(1, Ordering::SeqCst);
    if pending >= MAX_PENDING_SYMLINK_TARGET_STATS {
        PENDING_SYMLINK_TARGET_STATS.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let owned = path.to_owned();
    std::thread::spawn(move || {
        let is_directory = std::fs::metadata(&owned).is_ok_and(|metadata| metadata.is_dir());
        PENDING_SYMLINK_TARGET_STATS.fetch_sub(1, Ordering::SeqCst);
        let _ = sender.send(is_directory);
    });
    receiver
        .recv_timeout(SYMLINK_TARGET_STAT_TIMEOUT)
        .unwrap_or(false)
}

fn failure(input: &Input<'_>, error: BrowseError) -> Value {
    let partial = input.partial_path;
    let from = input
        .cwd
        .map(|cwd| format!(" from '{cwd}'"))
        .unwrap_or_default();
    let message = format!("Failed to browse filesystem path '{partial}'{from}.");
    let base = ErrorValue::new("FilesystemBrowseError")
        .field("partialPath", partial)
        .maybe("cwd", input.cwd);
    match error {
        BrowseError::WindowsPathUnsupported => {
            let platform = std::env::consts::OS;
            let platform = if platform == "macos" {
                "darwin"
            } else {
                platform
            };
            base.field("failure", "windows_path_unsupported")
                .field("platform", platform)
                .field("message", message)
                .cause(&Defect::new(
                    "WorkspaceEntriesWindowsPathUnsupportedError",
                    format!(
                        "Windows-style workspace path '{partial}' is not supported on '{platform}'{from}."
                    ),
                ))
                .build()
        }
        BrowseError::CurrentProjectRequired => base
            .field("failure", "current_project_required")
            .field("message", message)
            .cause(&Defect::new(
                "WorkspaceEntriesCurrentProjectRequiredError",
                format!(
                    "A current project is required to browse relative workspace path '{partial}'."
                ),
            ))
            .build(),
        BrowseError::ReadDirectory { parent_path, cause } => {
            let missing = node::error_code(&cause) == "ENOENT";
            base.field("failure", "read_directory_failed")
                .field("parentPath", parent_path.clone())
                .maybe("pathMissing", missing.then_some(true))
                .field("message", message)
                .cause(
                    &Defect::new(
                        "WorkspaceEntriesReadDirectoryError",
                        format!(
                            "Failed to read workspace directory '{parent_path}' while browsing '{partial}'{from}."
                        ),
                    )
                    .caused_by(Defect::fs(&cause, "scandir", Some(&parent_path))),
                )
                .build()
        }
    }
}
