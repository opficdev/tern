//! Text helpers that keep JavaScript's view of a string: offsets and lengths
//! in UTF-16 code units, as the answers carry them.

use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// Image extensions a project icon may have, as upstream lists them.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    ".avif", ".bmp", ".gif", ".ico", ".heic", ".heif", ".jpeg", ".jpg", ".png", ".svg", ".tif",
    ".tiff", ".webp", ".icns",
];

/// `isProjectFaviconPath`.
pub fn is_image_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// fff's glob for image files, every letter matched in either case.
pub fn image_search_constraint() -> String {
    let extensions: Vec<String> = IMAGE_EXTENSIONS
        .iter()
        .map(|extension| {
            extension[1..]
                .chars()
                .map(|c| {
                    if c.is_ascii_lowercase() {
                        format!("[{c}{}]", c.to_ascii_uppercase())
                    } else {
                        c.to_string()
                    }
                })
                .collect()
        })
        .collect();
    format!("**/*.{{{}}}", extensions.join(","))
}

/// A query that fff reads as one path: no whitespace, starting with `/` or
/// ending with `/` (not a glob or escape).
pub fn is_lone_fuzzy_path(query: &str) -> bool {
    let trimmed = super::super::wire::js_trim(query);
    !trimmed.chars().any(char::is_whitespace)
        && (trimmed.starts_with('/')
            || (trimmed.ends_with('/') && !trimmed.starts_with(['*', '!', '\\'])))
}

/// Upstream's `scoreSubsequenceMatch`: lower is closer, `None` when the
/// query is not a subsequence of the value. Indexes count UTF-16 units.
pub fn score_subsequence_match(value: &str, query: &str) -> Option<f64> {
    if query.is_empty() {
        return Some(0.0);
    }
    let value: Vec<u16> = value.encode_utf16().collect();
    let query: Vec<u16> = query.encode_utf16().collect();
    let code_point_at = |units: &[u16], index: usize| -> Option<u32> {
        let first = *units.get(index)?;
        if (0xd800..0xdc00).contains(&first)
            && let Some(second) = units.get(index + 1)
            && (0xdc00..0xe000).contains(second)
        {
            return Some(
                0x10000 + ((u32::from(first) - 0xd800) << 10) + (u32::from(*second) - 0xdc00),
            );
        }
        Some(u32::from(first))
    };
    let mut query_index = 0usize;
    let mut query_code_point = code_point_at(&query, 0);
    let mut first_match: Option<usize> = None;
    let mut previous_match: Option<usize> = None;
    let mut gap_penalty = 0usize;
    let mut value_index = 0usize;
    while value_index < value.len() {
        let value_code_point = code_point_at(&value, value_index)?;
        let step = if value_code_point > 0xffff { 2 } else { 1 };
        if Some(value_code_point) == query_code_point {
            first_match.get_or_insert(value_index);
            if let Some(previous) = previous_match {
                gap_penalty += value_index - previous - 1;
            }
            previous_match = Some(value_index + step - 1);
            query_index += step;
            if query_index == query.len() {
                let first = first_match.unwrap_or(0);
                let last = previous_match.unwrap_or(0);
                let span_penalty = (last - first + 1) as f64 - query.len() as f64;
                let length_penalty = 64f64.min(value.len() as f64 - query.len() as f64);
                return Some(
                    first as f64 * 2.0 + gap_penalty as f64 * 3.0 + span_penalty + length_penalty,
                );
            }
            query_code_point = code_point_at(&query, query_index);
        }
        value_index += step;
    }
    None
}

/// A line as UTF-16 units, to measure and cut it as JavaScript does.
pub struct Utf16Line {
    units: Vec<u16>,
}

impl Utf16Line {
    pub fn new(line: &str) -> Self {
        Self {
            units: line.encode_utf16().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    fn code_point_at(&self, index: usize) -> Option<char> {
        let first = *self.units.get(index)?;
        let second = self.units.get(index + 1).copied();
        char::decode_utf16([first].into_iter().chain(second))
            .next()?
            .ok()
    }

    fn code_point_before(&self, index: usize) -> Option<char> {
        if index == 0 {
            return None;
        }
        let previous = self.units[index - 1];
        let start = if (0xdc00..0xe000).contains(&previous) && index >= 2 {
            index - 2
        } else {
            index - 1
        };
        self.code_point_at(start)
    }

    /// Upstream's whole-word check: each end of the range is the start or
    /// end of the line, or has a non-word character on one side.
    pub fn is_whole_word(&self, start: usize, end: usize) -> bool {
        if end <= start {
            return false;
        }
        let is_word = |c: Option<char>| c.is_some_and(is_word_character);
        let left = start == 0
            || !is_word(self.code_point_before(start))
            || !is_word(self.code_point_at(start));
        let right = end >= self.len()
            || !is_word(self.code_point_at(end))
            || !is_word(self.code_point_before(end));
        left && right
    }
}

/// `[\p{Letter}\p{Mark}\p{Number}_]`.
fn is_word_character(c: char) -> bool {
    c == '_'
        || matches!(
            c.general_category_group(),
            GeneralCategoryGroup::Letter
                | GeneralCategoryGroup::Mark
                | GeneralCategoryGroup::Number
        )
}

/// The string length of a lossily decoded UTF-8 prefix, as
/// `Buffer.subarray(0, n).toString().length` measures it.
pub fn utf16_len_of_prefix(bytes: &[u8], byte_offset: usize) -> usize {
    let end = byte_offset.min(bytes.len());
    super::super::node::utf16_len(&String::from_utf8_lossy(&bytes[..end]))
}

/// A string cut to `max` UTF-16 units, one less where the cut would split a
/// surrogate pair.
pub fn cut_utf16(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// The UTF-16 offset of a byte offset that falls on a character boundary.
pub fn utf16_offset(text: &str, byte_offset: usize) -> usize {
    super::super::node::utf16_len(&text[..byte_offset])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_scores_match_upstreams() {
        assert_eq!(score_subsequence_match("abc", ""), Some(0.0));
        assert_eq!(score_subsequence_match("abc", "abc"), Some(0.0));
        assert_eq!(score_subsequence_match("xabc", "abc"), Some(2.0 + 1.0));
        assert_eq!(
            score_subsequence_match("a-b-c", "abc"),
            Some(6.0 + 2.0 + 2.0)
        );
        assert_eq!(score_subsequence_match("abc", "abd"), None);
        assert_eq!(score_subsequence_match("a😀b", "😀"), Some(2.0 + 2.0));
    }

    #[test]
    fn whole_words_end_where_word_characters_do() {
        let line = Utf16Line::new("say hello_world (hello) 세계hello");
        assert!(!line.is_whole_word(4, 9));
        assert!(line.is_whole_word(17, 22));
        assert!(!line.is_whole_word(26, 31));
        assert!(Utf16Line::new("hello").is_whole_word(0, 5));
    }

    #[test]
    fn lengths_and_cuts_count_utf16_units() {
        assert_eq!(utf16_len_of_prefix("é😀".as_bytes(), 2), 1);
        assert_eq!(utf16_len_of_prefix("é😀".as_bytes(), 6), 3);
        assert_eq!(utf16_len_of_prefix("é".as_bytes(), 1), 1);
        assert_eq!(cut_utf16("ab😀", 3), "ab");
        assert_eq!(cut_utf16("ab😀", 4), "ab😀");
        assert!(image_search_constraint().starts_with("**/*.{[aA][vV][iI][fF],"));
        assert!(is_lone_fuzzy_path("src/"));
        assert!(!is_lone_fuzzy_path("*.rs/"));
        assert!(!is_lone_fuzzy_path("a b/"));
    }
}
