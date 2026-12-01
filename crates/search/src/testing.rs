//! A fake project's files and a text search over them, for examples that
//! run without a server. Behind the `testing` feature.

use tern_protocol::project::{ContentMatch, MatchRange, SearchContentsInput, SearchContentsResult};

/// The fake project's folder.
pub const FOLDER: &str = "/work/tern";

/// The fake project's files, by path from its folder, and their lines. Only
/// ASCII, so a byte offset is the UTF-16 offset the server sends.
const FILES: &[(&str, &[&str])] = &[
    (
        "src/main.rs",
        &[
            "mod palette;",
            "mod search;",
            "",
            "fn main() {",
            "    let query = std::env::args().nth(1).unwrap_or_default();",
            "    search::run(&query);",
            "}",
        ],
    ),
    (
        "src/search.rs",
        &[
            "/// Prints the lines that hold the query.",
            "pub fn run(query: &str) {",
            "    for line in LINES.iter().filter(|line| line.contains(query)) {",
            "        println!(\"{line}\");",
            "    }",
            "}",
        ],
    ),
    (
        "README.md",
        &[
            "# tern",
            "",
            "Search the text of a project's files with Cmd-Shift-F.",
            "Open the command palette with Cmd-K.",
        ],
    ),
];

/// The lines of the fake project that hold `input`'s query, as a server
/// answers. Whole words and regular expressions match as plain text.
pub fn contents(input: &SearchContentsInput) -> SearchContentsResult {
    let fold = |text: &str| {
        if input.case_sensitive {
            text.to_owned()
        } else {
            text.to_lowercase()
        }
    };
    let query = fold(&input.query);
    let mut matches = Vec::new();
    for (path, lines) in FILES {
        for (index, line) in lines.iter().enumerate() {
            let folded = fold(line);
            let ranges: Vec<MatchRange> = folded
                .match_indices(&query)
                .map(|(start, found)| MatchRange {
                    start,
                    end: start + found.len(),
                })
                .collect();
            if !ranges.is_empty() {
                matches.push(ContentMatch {
                    path: (*path).to_owned(),
                    line_number: index as u32 + 1,
                    line_content: (*line).to_owned(),
                    match_ranges: ranges,
                });
            }
        }
    }
    let truncated = matches.len() > input.limit as usize;
    matches.truncate(input.limit as usize);
    SearchContentsResult {
        matches,
        truncated,
        regex_fallback_error: None,
    }
}
