//! Which icon a file shows, and in what color, as upstream's file tree
//! draws them: Pierre's complete, colored set (`T3_PIERRE_ICONS` in
//! `upstream/apps/web/src/pierre-icons.ts`). A folder shows Pierre's
//! chevron instead.
//!
//! Upstream also draws a few icons of its own, such as for test files and
//! office documents. tern draws Pierre's icon for those, and keeps only
//! upstream's rules that pick one of Pierre's.

use crate::icon_tables::{COMPLETE_OVERRIDES, EXTENSIONS, FILE_NAMES};

pub use crate::icon_tables::TOKENS;

/// Upstream's own rules that pick one of Pierre's icons, by the file's whole
/// name, lowercased.
const UPSTREAM_FILE_NAMES: &[(&str, &str)] = &[
    (".oxfmtrc.json", "oxc"),
    (".oxfmtrc.jsonc", "oxc"),
    (".oxlintrc.jsonc", "oxc"),
    ("oxfmt.config.mts", "oxc"),
    ("oxfmt.config.ts", "oxc"),
    ("oxlint.config.mts", "oxc"),
    ("oxlint.config.ts", "oxc"),
    ("package.json", "npm"),
    ("tsconfig.json", "typescript"),
];

/// Upstream's own rules that pick one of Pierre's icons, by extension.
const UPSTREAM_EXTENSIONS: &[(&str, &str)] = &[("heic", "image"), ("heif", "image")];

fn find(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| (*entry).cmp(key))
        .ok()
        .map(|at| table[at].1)
}

/// The icon of the file called `name`, by Pierre's token for it, such as
/// `rust` or `default`.
pub fn token(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if let Some(token) = find(UPSTREAM_FILE_NAMES, &lower) {
        return token;
    }
    // "a.test.ts" tries "test.ts", then "ts".
    let candidates: Vec<&str> = lower
        .match_indices('.')
        .map(|(at, _)| &lower[at + 1..])
        .collect();
    if let Some(token) = candidates
        .iter()
        .find_map(|extension| find(UPSTREAM_EXTENSIONS, extension))
    {
        return token;
    }
    if let Some(token) = find(FILE_NAMES, &lower) {
        return token;
    }
    candidates
        .iter()
        .find_map(|extension| {
            find(COMPLETE_OVERRIDES, extension).or_else(|| find(EXTENSIONS, extension))
        })
        .unwrap_or("default")
}

/// The colors Pierre draws its icons in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hue {
    Blue,
    Cyan,
    Gray,
    Green,
    Indigo,
    Mauve,
    Orange,
    Pink,
    Purple,
    Red,
    Teal,
    Vermilion,
    Yellow,
}

impl Hue {
    /// The color as RGB, in the light theme and the dark one.
    pub fn rgb(self, dark: bool) -> u32 {
        let (light, night) = match self {
            Hue::Blue => (0x1a85d4, 0x69b1ff),
            Hue::Cyan => (0x1ca1c7, 0x68cdf2),
            Hue::Gray => (0x84848a, 0xadadb1),
            Hue::Green => (0x199f43, 0x5ecc71),
            Hue::Indigo => (0x693acf, 0x9d6afb),
            Hue::Mauve => (0x594c5b, 0x79697b),
            Hue::Orange => (0xd47628, 0xffa359),
            Hue::Pink => (0xd32a61, 0xff678d),
            Hue::Purple => (0xa631be, 0xd568ea),
            Hue::Red => (0xd52c36, 0xff6762),
            Hue::Teal => (0x17a5af, 0x64d1db),
            Hue::Vermilion => (0xff8c5b, 0xd5512f),
            Hue::Yellow => (0xd5a910, 0xffd452),
        };
        if dark { night } else { light }
    }
}

/// The color of the icon `token`, or `None` for one Pierre leaves in the
/// tree's muted text color.
pub fn hue(token: &str) -> Option<Hue> {
    Some(match token {
        "astro" | "database" | "vite" => Hue::Purple,
        "babel" | "browserslist" | "javascript" => Hue::Yellow,
        "bash" | "markdown" | "svgo" | "vue" => Hue::Green,
        "biome" | "c" | "cpp" | "docker" | "python" | "typescript" | "vscode" | "webpack" => {
            Hue::Blue
        }
        "bootstrap" | "css" | "eslint" | "terraform" | "wasm" => Hue::Indigo,
        "bun" => Hue::Mauve,
        "claude" | "html" | "json" | "rust" | "svg" | "swift" | "zig" | "zip" => Hue::Orange,
        "default" | "text" => Hue::Gray,
        "git" => Hue::Vermilion,
        "go" | "oxc" | "react" | "tailwind" => Hue::Cyan,
        "graphql" | "image" | "sass" => Hue::Pink,
        "mcp" | "prettier" | "table" => Hue::Teal,
        "npm" | "postcss" | "ruby" | "svelte" | "yml" => Hue::Red,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_for_their_search() {
        for table in [
            FILE_NAMES,
            EXTENSIONS,
            COMPLETE_OVERRIDES,
            UPSTREAM_FILE_NAMES,
            UPSTREAM_EXTENSIONS,
        ] {
            assert!(table.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }
    }

    #[test]
    fn a_file_gets_the_icon_upstream_draws() {
        assert_eq!(token("main.rs"), "rust");
        assert_eq!(token("App.TSX"), "react");
        assert_eq!(token("index.ts"), "typescript");
        // The longest extension that has an icon wins.
        assert_eq!(token("page.mdx.tsx"), "markdown");
        assert_eq!(token("styles.scss"), "sass");
        // A whole name beats the extension.
        assert_eq!(token("Dockerfile"), "docker");
        assert_eq!(token("vite.config.ts"), "vite");
        // Upstream's own rules come first.
        assert_eq!(token("package.json"), "npm");
        assert_eq!(token("tsconfig.json"), "typescript");
        assert_eq!(token("photo.HEIC"), "image");
        assert_eq!(token("notes"), "default");
        assert_eq!(token("archive.unknown"), "default");
    }

    #[test]
    fn every_icon_a_rule_picks_is_drawn() {
        for (_, token) in FILE_NAMES
            .iter()
            .chain(EXTENSIONS)
            .chain(COMPLETE_OVERRIDES)
            .chain(UPSTREAM_FILE_NAMES)
            .chain(UPSTREAM_EXTENSIONS)
        {
            assert!(TOKENS.contains(token), "{token}");
        }
        assert!(TOKENS.contains(&"default"));
    }
}
