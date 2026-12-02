//! Finding a file of the project on screen by its path.
//!
//! Ported from `upstream/apps/web/src/components/files/ProjectFilePicker.logic.ts`
//! and `useProjectPathSearch` in `upstream/apps/web/src/state/queries.ts`. The
//! server ranks the files; this keeps its order, marks the letters that
//! matched, and shortens the folders rows show.

use tern_protocol::project::{EntryKind, ProjectEntry, SEARCH_ENTRIES_QUERY_MAX_LENGTH};

/// The files to ask the server for, which is also the most rows listed.
pub const RESULT_LIMIT: u32 = 200;

/// How long typing must pause before the query goes to the server.
pub const DEBOUNCE_MS: u64 = 120;

/// The longest folder a row shows, in characters.
pub const FOLDER_MAX_CHARS: usize = 56;

/// What to ask the server for `query`: trimmed and cut to the length it takes.
pub fn server_query(query: &str) -> String {
    query
        .trim()
        .chars()
        .take(SEARCH_ENTRIES_QUERY_MAX_LENGTH)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A file to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    /// Relative to the project's folder.
    pub path: String,
    pub name: String,
    /// The letters of `name` the query matched, as char offsets.
    pub name_matches: Vec<usize>,
    /// The folder it is in, shortened to fit a row, or empty at the top.
    pub folder: String,
}

/// The query's letters as matched: leading `@`, `.` and `/` dropped, as the
/// server drops them, without case or spaces.
fn query_chars(query: &str) -> Vec<char> {
    query
        .trim()
        .trim_start_matches(['@', '.', '/'])
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Where the query's letters appear in `value` in order, as char offsets, or
/// `None` when they do not.
pub fn match_letters(value: &str, query: &[char]) -> Option<Vec<usize>> {
    let mut matched = Vec::new();
    let mut wanted = query.iter().peekable();
    if wanted.peek().is_none() {
        return Some(matched);
    }
    for (index, c) in value.chars().enumerate() {
        // A letter that lowercases to more than one ("İ") matches as all of them.
        for lower in c.to_lowercase() {
            if wanted.peek() == Some(&&lower) {
                wanted.next();
                if matched.last() != Some(&index) {
                    matched.push(index);
                }
                if wanted.peek().is_none() {
                    return Some(matched);
                }
            }
        }
    }
    None
}

/// The files among `entries` to list for `query`, in the server's order.
/// `fresh` says the server answered this query: its matches stay even
/// without the letters in order. Older entries show while the answer comes,
/// keeping those that still match.
pub fn matches(entries: &[ProjectEntry], query: &str, fresh: bool) -> Vec<FileMatch> {
    let query = query_chars(query);
    entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::File)
        .filter(|entry| fresh || match_letters(&entry.path, &query).is_some())
        .take(RESULT_LIMIT as usize)
        .map(|entry| {
            let (folder, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
            FileMatch {
                path: entry.path.clone(),
                name: name.to_owned(),
                name_matches: match_letters(name, &query).unwrap_or_default(),
                folder: shorten_folder(folder, FOLDER_MAX_CHARS),
            }
        })
        .collect()
}

/// `folder` in at most `max` characters: its first part and as many of its
/// last parts as fit, with `…` for those between. A last part too long on its
/// own keeps its end.
pub fn shorten_folder(folder: &str, max: usize) -> String {
    let length = |text: &str| text.chars().count();
    if length(folder) <= max {
        return folder.to_owned();
    }
    let parts: Vec<&str> = folder.split('/').collect();
    let first = parts[0];
    // The last parts that fit after "first/…/".
    let mut tail: Vec<&str> = Vec::new();
    let mut used = length(first) + 2;
    for part in parts[1..].iter().rev() {
        let extra = 1 + length(part);
        if used + extra > max {
            break;
        }
        used += extra;
        tail.insert(0, part);
    }
    if !tail.is_empty() {
        return format!("{first}/…/{}", tail.join("/"));
    }
    // Not even the first part beside the last one: the end of the folder.
    let last = parts.last().copied().unwrap_or(folder);
    let kept: String = {
        let chars: Vec<char> = last.chars().collect();
        let keep = max.saturating_sub(2).min(chars.len());
        chars[chars.len() - keep..].iter().collect()
    };
    if length(&kept) == length(last) {
        format!("…/{kept}")
    } else {
        format!("…{kept}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> ProjectEntry {
        ProjectEntry {
            path: path.into(),
            kind: EntryKind::File,
            ignored: false,
        }
    }

    #[test]
    fn marks_the_letters_in_order() {
        let query = query_chars("tsfl");
        assert_eq!(
            match_letters("TestFlags.tsx", &query),
            Some(vec![0, 2, 4, 5])
        );
        assert_eq!(match_letters("Flags.ts", &query), None);
        // A letter that lowercases to two matches as both.
        assert_eq!(
            match_letters("İ-logo.svg", &query_chars("i̇l")),
            Some(vec![0, 2])
        );
        assert_eq!(
            match_letters("notes/📁-🔥.md", &query_chars("🔥")),
            Some(vec![8])
        );
    }

    #[test]
    fn drops_the_path_prefixes_the_server_drops() {
        assert_eq!(
            query_chars(" @./src /app "),
            ['s', 'r', 'c', '/', 'a', 'p', 'p']
        );
        assert_eq!(server_query(&format!("  {}  ", "x".repeat(300))).len(), 256);
    }

    #[test]
    fn keeps_the_server_order_and_only_files() {
        let entries = [
            file("src/zeta.rs"),
            ProjectEntry {
                path: "src".into(),
                kind: EntryKind::Directory,
                ignored: false,
            },
            file("README.md"),
        ];
        let listed = matches(&entries, "", true);
        let paths: Vec<_> = listed.iter().map(|found| found.path.as_str()).collect();
        assert_eq!(paths, ["src/zeta.rs", "README.md"]);
        assert_eq!(listed[0].name, "zeta.rs");
        assert_eq!(listed[0].folder, "src");
        assert_eq!(listed[1].folder, "");
    }

    #[test]
    fn older_answers_keep_only_what_still_matches() {
        let entries = [file("src/main.rs"), file("docs/ui.md")];
        // The server's own answer stays whole, matched or not.
        assert_eq!(matches(&entries, "mainx", true).len(), 2);
        let stale = matches(&entries, "uimd", false);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].path, "docs/ui.md");
        assert_eq!(stale[0].name_matches, [0, 1, 3, 4]);
    }

    #[test]
    fn shortens_long_folders_in_the_middle() {
        assert_eq!(shorten_folder("src/app", 20), "src/app");
        assert_eq!(
            shorten_folder("apps/web/src/components/files/office", 30),
            "apps/…/components/files/office"
        );
        assert_eq!(
            shorten_folder("apps/web/src/components/files/office", 20),
            "apps/…/files/office"
        );
        // The first part and the last do not fit together: the last one's end.
        assert_eq!(
            shorten_folder("a-very-long-first-part/another-long-last-part", 24),
            "…/another-long-last-part"
        );
        assert_eq!(
            shorten_folder("root/an-extremely-long-folder-name-here", 12),
            "…-name-here"
        );
        for max in 4..40 {
            let shortened = shorten_folder("apps/web/src/components/files/office", max);
            assert!(shortened.chars().count() <= max, "{shortened} for {max}");
        }
    }
}
