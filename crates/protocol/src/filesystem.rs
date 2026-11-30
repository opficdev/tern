//! Browsing folders on the server's machine.
//!
//! Ported from `FilesystemBrowse*` in `upstream/packages/contracts/src/filesystem.ts`.

use serde::{Deserialize, Serialize};

/// Takes a [`BrowseInput`] and returns a [`BrowseResult`].
pub const FILESYSTEM_BROWSE: &str = "filesystem.browse";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseInput {
    /// An absolute path or one under `~/`. Ending it with `/` lists that
    /// folder. Otherwise the server lists its parent, keeping the folders
    /// whose names start with the last part.
    pub partial_path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseResult {
    /// The folder listed, as an absolute path.
    pub parent_path: String,
    /// Its folders, by name.
    pub entries: Vec<BrowseEntry>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseEntry {
    pub name: String,
    pub full_path: String,
}
