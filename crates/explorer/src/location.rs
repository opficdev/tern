//! Where the Files tab is: no place, a file it previews, or a folder the
//! user went up to by its breadcrumbs, as upstream's `FilePreviewPanel`
//! keeps it with `FileBreadcrumbs` (`fileBreadcrumbs`,
//! `retainedBreadcrumbTrail` and `breadcrumbPathOf` in
//! `upstream/apps/web/src/components/files/filePath.ts`). Going up keeps
//! the crumbs below the folder, dimmed, so the way back down shows.

/// A place in the tab, by its path from the tree's root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    path: String,
    /// The deepest place the crumbs show, kept while the user goes up.
    trail: String,
    /// Whether the trail ends at a file.
    trail_file: bool,
}

/// What a crumb is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrumbKind {
    /// The tree's root, named after the project.
    Root,
    Folder,
    File,
}

/// One crumb of the path the tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    /// From the root; `""` for the root.
    pub path: String,
    pub kind: CrumbKind,
    /// The place the tab shows.
    pub current: bool,
    /// Below the place the tab shows, kept from where the user came up.
    pub descendant: bool,
}

impl Location {
    /// The file at `path`, previewed.
    pub fn file(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            trail: path.to_owned(),
            trail_file: true,
        }
    }

    /// The path the tab shows.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the tab shows a folder, which the tree shows in place of a
    /// preview.
    pub fn is_folder(&self) -> bool {
        !(self.trail_file && self.path == self.trail)
    }

    /// The place a click on the crumb at `path` goes: the folder, keeping
    /// the crumbs below it when it is one of them, or back down to the
    /// file the trail ends at.
    pub fn go_to(&self, path: &str) -> Self {
        let on_trail =
            path.is_empty() || path == self.trail || self.trail.starts_with(&format!("{path}/"));
        if on_trail {
            Self {
                path: path.to_owned(),
                trail: self.trail.clone(),
                trail_file: self.trail_file,
            }
        } else {
            Self {
                path: path.to_owned(),
                trail: path.to_owned(),
                trail_file: false,
            }
        }
    }

    /// The crumbs: the root under `root_name`, then each part of the trail.
    pub fn crumbs(&self, root_name: &str) -> Vec<Crumb> {
        let parts: Vec<&str> = self
            .trail
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        let mut crumbs = vec![Crumb {
            label: root_name.to_owned(),
            path: String::new(),
            kind: CrumbKind::Root,
            current: false,
            descendant: false,
        }];
        for (at, part) in parts.iter().enumerate() {
            crumbs.push(Crumb {
                label: (*part).to_owned(),
                path: parts[..=at].join("/"),
                kind: if at + 1 == parts.len() && self.trail_file {
                    CrumbKind::File
                } else {
                    CrumbKind::Folder
                },
                current: false,
                descendant: false,
            });
        }
        let current = crumbs
            .iter()
            .position(|crumb| crumb.path == self.path)
            .unwrap_or(crumbs.len() - 1);
        for (at, crumb) in crumbs.iter_mut().enumerate() {
            crumb.current = at == current;
            crumb.descendant = at > current;
        }
        crumbs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(location: &Location) -> Vec<String> {
        location
            .crumbs("tern")
            .iter()
            .map(|crumb| {
                let mark = if crumb.current {
                    "*"
                } else if crumb.descendant {
                    "~"
                } else {
                    ""
                };
                format!("{mark}{}", crumb.label)
            })
            .collect()
    }

    #[test]
    fn a_file_shows_the_root_its_folders_and_itself() {
        let location = Location::file("crates/explorer/src/tree.rs");
        assert!(!location.is_folder());
        assert_eq!(
            shown(&location),
            ["tern", "crates", "explorer", "src", "*tree.rs"]
        );
        let crumbs = location.crumbs("tern");
        assert_eq!(crumbs[0].kind, CrumbKind::Root);
        assert_eq!(crumbs[2].path, "crates/explorer");
        assert_eq!(crumbs[4].kind, CrumbKind::File);
    }

    #[test]
    fn going_up_keeps_the_way_back_down() {
        let file = Location::file("crates/explorer/src/tree.rs");
        let up = file.go_to("crates");
        assert!(up.is_folder());
        assert_eq!(up.path(), "crates");
        assert_eq!(
            shown(&up),
            ["tern", "*crates", "~explorer", "~src", "~tree.rs"]
        );
        // Back down to the file it came from.
        let down = up.go_to("crates/explorer/src/tree.rs");
        assert_eq!(down, file);
        // The root is on every trail.
        assert_eq!(
            shown(&file.go_to("")),
            ["*tern", "~crates", "~explorer", "~src", "~tree.rs"]
        );
    }

    #[test]
    fn going_somewhere_else_starts_a_new_trail() {
        let up = Location::file("crates/explorer/src/tree.rs").go_to("crates");
        let other = up.go_to("docs");
        assert!(other.is_folder());
        assert_eq!(shown(&other), ["tern", "*docs"]);
        // A folder whose name starts like one on the trail is not on it.
        let sibling = Location::file("crates/explorer/src/tree.rs").go_to("crates/file");
        assert_eq!(shown(&sibling), ["tern", "crates", "*file"]);
    }
}
