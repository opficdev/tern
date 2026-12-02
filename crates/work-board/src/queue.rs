//! The queue of work to come, which the coordinating thread keeps in
//! `~/Library/Application Support/tern/queue.json`, beside tern's settings.
//! The format is in `docs/work-board.md`.
//!
//! tern only reads the file. A missing file is an empty queue; a file tern
//! cannot read says so in one line, so the coordinator sees its mistake.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;

/// The version of the format tern reads.
pub const VERSION: u64 = 1;

/// How often tern looks at the file for a change.
pub const POLL: Duration = Duration::from_secs(1);

/// Where the queue lives.
pub fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/queue.json"))
}

/// A piece of work in the queue.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    pub title: String,
    /// What sort of work it is, such as `server`, `ui` or `bug`.
    #[serde(default)]
    pub kind: Option<String>,
    /// A line more about it.
    #[serde(default)]
    pub note: Option<String>,
    /// The group it is listed under, such as a slot a thread will take.
    #[serde(default)]
    pub slot: Option<String>,
}

/// The queue as tern read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Queue {
    /// No file, or one with no items: nothing to show.
    #[default]
    Empty,
    Items(Vec<Item>),
    /// The file is there, but tern cannot read it.
    Unreadable(Problem),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Not JSON, or not in the format.
    Invalid,
    /// Written in a newer version of the format than tern reads.
    Newer(u64),
}

#[derive(Deserialize)]
struct Header {
    version: u64,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    items: Vec<Item>,
}

impl Queue {
    /// The queue `text` holds. An item with a blank title is left out, and
    /// a blank kind, note or slot counts as none.
    pub fn parse(text: &str) -> Self {
        let Ok(header) = serde_json::from_str::<Header>(text) else {
            return Self::Unreadable(Problem::Invalid);
        };
        if header.version > VERSION {
            return Self::Unreadable(Problem::Newer(header.version));
        }
        if header.version < VERSION {
            return Self::Unreadable(Problem::Invalid);
        }
        let Ok(file) = serde_json::from_str::<File>(text) else {
            return Self::Unreadable(Problem::Invalid);
        };
        let items: Vec<Item> = file.items.into_iter().filter_map(tidy).collect();
        if items.is_empty() {
            Self::Empty
        } else {
            Self::Items(items)
        }
    }

    /// The queue in the file at `path`: empty when there is none.
    pub fn read(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::Empty,
            Err(_) => Self::Unreadable(Problem::Invalid),
        }
    }

    pub fn items(&self) -> &[Item] {
        match self {
            Self::Items(items) => items,
            _ => &[],
        }
    }

    /// The items by slot: each slot where its first item is, holding its
    /// items in the file's order. Items with no slot are a group of their
    /// own the same way.
    pub fn slots(&self) -> Vec<Slot<'_>> {
        let mut slots: Vec<Slot<'_>> = Vec::new();
        for item in self.items() {
            let name = item.slot.as_deref();
            match slots.iter_mut().find(|slot| slot.name == name) {
                Some(slot) => slot.items.push(item),
                None => slots.push(Slot {
                    name,
                    items: vec![item],
                }),
            }
        }
        slots
    }
}

/// The items under one slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot<'a> {
    /// `None` for the items with no slot.
    pub name: Option<&'a str>,
    pub items: Vec<&'a Item>,
}

fn tidy(item: Item) -> Option<Item> {
    let words = |text: Option<String>| {
        text.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let title = item.title.trim().to_owned();
    (!title.is_empty()).then(|| Item {
        title,
        kind: words(item.kind),
        note: words(item.note),
        slot: words(item.slot),
    })
}

/// Tells when the queue's file changed, by its time and size, so tern reads
/// it only then.
#[derive(Debug, Clone, Default)]
pub struct Watch {
    seen: Option<Option<(SystemTime, u64)>>,
}

impl Watch {
    /// Whether the file at `path` changed since the last look. The first
    /// look counts as a change.
    pub fn changed(&mut self, path: &Path) -> bool {
        let now = std::fs::metadata(path)
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
        let changed = self.seen != Some(now);
        self.seen = Some(now);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str, slot: Option<&str>) -> Item {
        Item {
            title: title.into(),
            kind: None,
            note: None,
            slot: slot.map(Into::into),
        }
    }

    #[test]
    fn items_keep_the_files_order_and_their_fields() {
        let queue = Queue::parse(
            r#"{"version": 1, "items": [
                {"title": "MCP and skills", "kind": "ui", "note": "after the board", "slot": "next"},
                {"title": "Scheduled tasks", "future": true},
                {"title": "Port the git service", "kind": "server"}
            ], "updatedBy": "coordinator"}"#,
        );
        assert_eq!(
            queue,
            Queue::Items(vec![
                Item {
                    title: "MCP and skills".into(),
                    kind: Some("ui".into()),
                    note: Some("after the board".into()),
                    slot: Some("next".into()),
                },
                item("Scheduled tasks", None),
                Item {
                    kind: Some("server".into()),
                    ..item("Port the git service", None)
                },
            ])
        );
    }

    #[test]
    fn blank_words_count_as_none_and_a_blank_title_drops_its_item() {
        let queue = Queue::parse(
            r#"{"version": 1, "items": [
                {"title": "  "},
                {"title": " Fix the scroll jump ", "kind": "", "note": " ", "slot": "\t"}
            ]}"#,
        );
        assert_eq!(queue, Queue::Items(vec![item("Fix the scroll jump", None)]));
    }

    #[test]
    fn a_queue_with_nothing_in_it_shows_nothing() {
        assert_eq!(Queue::parse(r#"{"version": 1, "items": []}"#), Queue::Empty);
        assert_eq!(Queue::parse(r#"{"version": 1}"#), Queue::Empty);
        assert_eq!(
            Queue::parse(r#"{"version": 1, "items": [{"title": ""}]}"#),
            Queue::Empty
        );
    }

    #[test]
    fn a_missing_file_is_an_empty_queue() {
        let missing = std::env::temp_dir().join("tern-work-board-no-such-queue.json");
        assert_eq!(Queue::read(&missing), Queue::Empty);
    }

    #[test]
    fn a_file_tern_cannot_read_says_why() {
        let invalid = Queue::Unreadable(Problem::Invalid);
        assert_eq!(Queue::parse(""), invalid);
        assert_eq!(Queue::parse("not json"), invalid);
        assert_eq!(Queue::parse(r#"{"items": []}"#), invalid);
        assert_eq!(Queue::parse(r#"{"version": "1", "items": []}"#), invalid);
        assert_eq!(Queue::parse(r#"{"version": 0, "items": []}"#), invalid);
        assert_eq!(Queue::parse(r#"{"version": 1, "items": {}}"#), invalid);
        assert_eq!(
            Queue::parse(r#"{"version": 1, "items": [{"kind": "ui"}]}"#),
            invalid
        );
        assert_eq!(
            Queue::parse(r#"{"version": 1, "items": [{"title": 3}]}"#),
            invalid
        );
        assert_eq!(
            Queue::parse(r#"{"version": 2, "items": "anything"}"#),
            Queue::Unreadable(Problem::Newer(2))
        );
    }

    #[test]
    fn slots_group_items_where_each_slot_first_shows() {
        let queue = Queue::Items(vec![
            item("a", Some("now")),
            item("b", None),
            item("c", Some("later")),
            item("d", Some("now")),
            item("e", None),
        ]);
        let slots: Vec<(Option<&str>, Vec<&str>)> = queue
            .slots()
            .iter()
            .map(|slot| {
                (
                    slot.name,
                    slot.items.iter().map(|item| item.title.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            slots,
            [
                (Some("now"), vec!["a", "d"]),
                (None, vec!["b", "e"]),
                (Some("later"), vec!["c"]),
            ]
        );
        assert!(Queue::Empty.slots().is_empty());
    }
}
