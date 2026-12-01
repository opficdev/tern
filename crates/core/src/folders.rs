//! Choosing a folder on the server's machine for a new project.
//!
//! Ported from the browse helpers in
//! `upstream/packages/client-runtime/src/state/projects.ts` and `filesystem.ts`.
//! Only `/` paths are handled: tern does not browse Windows servers.

use tern_protocol::filesystem::{BrowseEntry, BrowseResult};
use url::{Host, Url};

/// How the user picks a project's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    /// macOS's own folder picker, for a server on this Mac.
    Finder,
    /// A list of the server's folders, read over the connection.
    Server,
}

/// The picker for a server at `origin`. Only a loopback address is surely
/// this Mac; a LAN address, a tunnel or anything unreadable gets the
/// server's list, which works everywhere.
pub fn picker(origin: &str) -> Picker {
    let local = Url::parse(origin)
        .ok()
        .and_then(|url| {
            url.host().map(|host| match host {
                Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
                Host::Ipv4(address) => address.is_loopback(),
                Host::Ipv6(address) => address.is_loopback(),
            })
        })
        .unwrap_or(false);
    if local {
        Picker::Finder
    } else {
        Picker::Server
    }
}

/// Where a new browser starts, as upstream does with no base folder set.
pub const START: &str = "~/";

/// Whether the server can list `query`: an absolute path or one under home.
pub fn browsable(query: &str) -> bool {
    query.starts_with('/') || query == "~" || query.starts_with("~/")
}

/// The folder `query` lists: everything up to its last `/`.
pub fn directory(query: &str) -> &str {
    query.rfind('/').map_or(query, |index| &query[..=index])
}

/// The part of `query` after its last `/`, which narrows the listing.
pub fn leaf(query: &str) -> &str {
    query.rfind('/').map_or("", |index| &query[index + 1..])
}

/// The query that lists `folder`'s own folders.
pub fn inside(folder: &str) -> String {
    if folder.ends_with('/') {
        folder.to_owned()
    } else {
        format!("{folder}/")
    }
}

/// The folder above `path`, ending in `/`, or `None` at the top.
pub fn parent(path: &str) -> Option<String> {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix('/') {
        let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
        return match segments.len() {
            0 => None,
            1 => Some("/".to_owned()),
            count => Some(format!("/{}/", segments[..count - 1].join("/"))),
        };
    }
    let path = path.trim_end_matches('/');
    path.rfind('/').map(|index| path[..=index].to_owned())
}

/// The folders of `listing` to show for `leaf`: those whose names start with
/// it, ignoring case. Hidden folders show only once `leaf` starts with `.`.
pub fn visible<'a>(listing: &'a BrowseResult, leaf: &str) -> Vec<&'a BrowseEntry> {
    let show_hidden = leaf.starts_with('.');
    let leaf = leaf.to_lowercase();
    listing
        .entries
        .iter()
        .filter(|entry| show_hidden || !entry.name.starts_with('.'))
        .filter(|entry| entry.name.to_lowercase().starts_with(&leaf))
        .collect()
}

/// The folder "Add" adds: the folder listed when `query` ends in `/`, or the
/// folder whose name `query` ends with. `None` when it names neither.
pub fn chosen<'a>(query: &str, listing: &'a BrowseResult) -> Option<&'a str> {
    let leaf = leaf(query);
    if leaf.is_empty() {
        return Some(&listing.parent_path);
    }
    listing
        .entries
        .iter()
        .find(|entry| entry.name == leaf)
        .map(|entry| entry.full_path.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(parent: &str, names: &[&str]) -> BrowseResult {
        BrowseResult {
            parent_path: parent.to_owned(),
            entries: names
                .iter()
                .map(|name| BrowseEntry {
                    name: (*name).to_owned(),
                    full_path: format!("{parent}/{name}"),
                })
                .collect(),
        }
    }

    #[test]
    fn only_a_loopback_server_uses_finder() {
        for origin in [
            "ws://127.0.0.1:3773",
            "ws://127.8.0.1:3773",
            "ws://localhost:3773",
            "ws://[::1]:3773",
        ] {
            assert_eq!(picker(origin), Picker::Finder, "{origin}");
        }
        for origin in [
            "ws://192.168.0.7:3773",
            "wss://box.tail1234.ts.net",
            "wss://relay.example.com/tunnel",
            "not a url",
        ] {
            assert_eq!(picker(origin), Picker::Server, "{origin}");
        }
    }

    #[test]
    fn a_typed_path_splits_at_its_last_slash() {
        assert_eq!(directory("~/code/te"), "~/code/");
        assert_eq!(leaf("~/code/te"), "te");
        assert_eq!(directory("~/code/"), "~/code/");
        assert_eq!(leaf("~/code/"), "");
        assert_eq!(directory("~"), "~");
        assert_eq!(leaf("~"), "");
    }

    #[test]
    fn only_absolute_and_home_paths_are_listed() {
        assert!(browsable("/srv"));
        assert!(browsable("~"));
        assert!(browsable("~/code"));
        assert!(!browsable("code"));
        assert!(!browsable("~me"));
        assert!(!browsable(""));
    }

    #[test]
    fn going_into_a_folder_lists_it() {
        assert_eq!(inside("/Users/me/code"), "/Users/me/code/");
        assert_eq!(inside("/"), "/");
    }

    #[test]
    fn going_up_stops_at_the_root() {
        assert_eq!(parent("/Users/me/code").as_deref(), Some("/Users/me/"));
        assert_eq!(parent("/Users/me/code/").as_deref(), Some("/Users/me/"));
        assert_eq!(parent("/Users").as_deref(), Some("/"));
        assert_eq!(parent("/"), None);
        assert_eq!(parent("~/code").as_deref(), Some("~/"));
        assert_eq!(parent("~"), None);
    }

    #[test]
    fn the_leaf_narrows_the_folders_shown() {
        let listing = listing("/home/me", &[".config", "Code", "code-old", "docs"]);
        let names = |leaf| -> Vec<&str> {
            visible(&listing, leaf)
                .iter()
                .map(|entry| entry.name.as_str())
                .collect()
        };
        assert_eq!(names(""), ["Code", "code-old", "docs"]);
        assert_eq!(names("co"), ["Code", "code-old"]);
        assert_eq!(names("."), [".config"]);
    }

    #[test]
    fn add_takes_the_folder_listed_or_the_one_named() {
        let listing = listing("/home/me", &["code", "docs"]);
        assert_eq!(chosen("~/", &listing), Some("/home/me"));
        assert_eq!(chosen("~/docs", &listing), Some("/home/me/docs"));
        assert_eq!(chosen("~/do", &listing), None);
    }
}
