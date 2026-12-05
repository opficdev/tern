//! The No project's folders, ported from `project/ManagedProjectFolders.ts`
//! (`scratchFolderRoot`, `folderForThread`) and `@t3tools/shared/path`
//! (`foldLatinDiacritics`): each No project thread works in a folder of its own, directly in
//! `<base dir>/scratch`.
//!
//! A database copied from another base dir keeps that base's scratch folders. Own mode moves
//! what it finds there into its own scratch when it opens (`repoint_worktree`, and the project
//! side in `tern-server-projects`), and never writes under the other base.

use std::io;
use std::path::{Path, PathBuf};

use icu_normalizer::DecomposingNormalizerBorrowed;
use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::json;

use super::decide::{Event, Plan, Refusal};
use super::launch::commit_internal;
use super::{Threads, thread};

/// `scratchFolderRoot`: where the No project's threads keep their folders, for the base dir
/// whose `userdata` is `state_dir`.
pub fn scratch_root(state_dir: &Path) -> Option<PathBuf> {
    Some(state_dir.parent()?.join("scratch"))
}

/// Latin letters NFKD leaves whole (ł, ø, ß) or splits with a spacing mark (Ŀ, ŉ).
const LATIN_FOLDS: &[(char, &str)] = &[
    ('Ŀ', "L"),
    ('ŀ', "l"),
    ('ŉ', "n"),
    ('Đ', "D"),
    ('đ', "d"),
    ('Ð', "D"),
    ('ð', "d"),
    ('ß', "ss"),
    ('ẞ', "SS"),
    ('Ł', "L"),
    ('ł', "l"),
    ('Ø', "O"),
    ('ø', "o"),
    ('Æ', "AE"),
    ('æ', "ae"),
    ('Œ', "OE"),
    ('œ', "oe"),
    ('Þ', "TH"),
    ('þ', "th"),
    ('Ħ', "H"),
    ('ħ', "h"),
    ('ı', "i"),
    ('ĸ', "q"),
    ('Ŋ', "N"),
    ('ŋ', "n"),
    ('Ŧ', "T"),
    ('ŧ', "t"),
];

/// `foldLatinDiacritics`: accented Latin letters folded to ASCII; other scripts pass through.
fn fold_latin_diacritics(text: &str) -> String {
    let folded: String = text
        .chars()
        .map(|letter| {
            LATIN_FOLDS
                .iter()
                .find(|(from, _)| *from == letter)
                .map_or_else(|| letter.to_string(), |(_, to)| (*to).to_owned())
        })
        .collect();
    DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(&folded)
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

/// `folderWords`: up to five ASCII words of the text, at most 48 characters.
fn folder_words(text: &str) -> String {
    let lower = fold_latin_diacritics(text).to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .take(5)
        .collect();
    let joined = words.join("-");
    // ASCII only, so a byte slice is a character slice.
    joined[..joined.len().min(48)]
        .trim_end_matches('-')
        .to_owned()
}

/// `folderForThread`: claims a new folder for a No project thread directly in `root`, named for
/// the day, the first words of `text` and the thread's id. A non-recursive create claims a name
/// atomically, so a racer moves on to the next one.
pub fn folder_for_thread(root: &Path, thread_id: &str, text: &str) -> io::Result<PathBuf> {
    let date = super::thread::iso(Timestamp::now().as_millisecond());
    let date = &date[..10];
    let words = folder_words(text);
    let id: String = thread_id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let folder_for = |id_part: &str| {
        let parts: Vec<&str> = [date, words.as_str(), id_part]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        root.join(parts.join("-"))
    };
    std::fs::create_dir_all(root)?;
    let full = folder_for(&id);
    for attempt in 1.. {
        let folder = match attempt {
            1 => folder_for(&id[id.len().saturating_sub(8)..]),
            2 => full.clone(),
            _ => {
                let uuid = uuid::Uuid::new_v4().to_string();
                PathBuf::from(format!("{}-{}", full.display(), &uuid[..8]))
            }
        };
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("the attempts never end")
}

/// The thread's recorded folder moved from `from` to `to`, as a `thread.metadata-updated`
/// event. It keeps the thread's `updatedAt`, since nobody worked in the thread.
fn repoint(
    transaction: &Transaction<'_>,
    thread_id: &str,
    from: &str,
    to: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut thread = match thread::read(transaction, thread_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is deleted."
        ))));
    }
    if thread.text("worktreePath") != Some(from) {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} worktree changed before the metadata update could be applied."
        ))));
    }
    thread.set("worktreePath", json!(to));
    let Ok(payload) = thread.encode() else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: super::thread::iso(Timestamp::now().as_millisecond()),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

impl Threads {
    /// Moves a thread's recorded folder from `from` to `to` (`thread.metadata.update`, as the
    /// server dispatches it), unless the thread is deleted or works elsewhere by now. It only
    /// writes the database; the folder's files are the caller's.
    pub fn repoint_worktree(&self, thread_id: &str, from: &str, to: &str) -> Result<(), String> {
        let command_id = format!("server:scratch-folder:{}", uuid::Uuid::new_v4());
        self.db
            .write(|transaction| {
                let plan = repoint(transaction, thread_id, from, to)?;
                commit_internal(
                    transaction,
                    &command_id,
                    thread_id,
                    "thread.metadata.update",
                    plan,
                )
            })
            .map_err(|error| error.to_string())?
            .map(|_| ())
    }
}
