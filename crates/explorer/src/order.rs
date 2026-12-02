//! The order of a folder's children, as Pierre's `defaultChildrenComparator`
//! sorts them: folders first, then names that start with a dot, then by
//! name with case ignored, compared as JavaScript's `localeCompare` does.

use std::cmp::Ordering;

/// Compares two children of one folder by name and kind.
pub fn compare(a: &str, a_folder: bool, b: &str, b_folder: bool) -> Ordering {
    b_folder
        .cmp(&a_folder)
        .then_with(|| b.starts_with('.').cmp(&a.starts_with('.')))
        .then_with(|| collate(&a.to_lowercase(), &b.to_lowercase()))
        // Pierre keeps the server's order for names that differ only in
        // case; tern puts capitals first so the order does not change as
        // the listing does.
        .then_with(|| a.cmp(b))
}

/// `localeCompare` in the root locale, as far as names need it: spaces,
/// then punctuation and symbols in the Unicode collation's order, then
/// digits, then letters.
fn collate(a: &str, b: &str) -> Ordering {
    a.chars().map(weight).cmp(b.chars().map(weight))
}

/// The ASCII punctuation and symbols in the order the Unicode collation's
/// root locale puts them.
const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn weight(c: char) -> (u8, u32) {
    if c.is_whitespace() {
        (0, c as u32)
    } else if let Some(at) = PUNCTUATION.find(c) {
        (1, at as u32)
    } else if c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_ascii()) {
        (2, c as u32)
    } else if c.is_numeric() {
        (3, c as u32)
    } else {
        (4, c as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[(&str, bool)]) -> Vec<String> {
        let mut names = names.to_vec();
        names.sort_by(|a, b| compare(a.0, a.1, b.0, b.1));
        names.into_iter().map(|(name, _)| name.to_owned()).collect()
    }

    #[test]
    fn folders_then_dot_names_then_names_without_case() {
        assert_eq!(
            sorted(&[
                ("README.md", false),
                ("src", true),
                (".gitignore", false),
                ("Cargo.toml", false),
                (".github", true),
                ("assets", true),
                ("build.rs", false),
            ]),
            [
                ".github",
                "assets",
                "src",
                ".gitignore",
                "build.rs",
                "Cargo.toml",
                "README.md"
            ]
        );
    }

    #[test]
    fn punctuation_and_digits_sort_before_letters_as_locale_compare_does() {
        assert_eq!(
            sorted(&[
                ("ab", false),
                ("a-b", false),
                ("a_b", false),
                ("a1", false),
                ("a.b", false),
            ]),
            ["a_b", "a-b", "a.b", "a1", "ab"]
        );
        // Numbers are not compared as numbers.
        assert_eq!(
            sorted(&[("9.txt", false), ("10.txt", false)]),
            ["10.txt", "9.txt"]
        );
        // Names that differ only in case keep one order.
        assert_eq!(
            sorted(&[("readme", false), ("README", false)]),
            ["README", "readme"]
        );
    }
}
