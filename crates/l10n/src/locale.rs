//! The languages tern speaks, and which one the user reads.

/// A language tern's own text comes in. Text from the server or the agent
/// stays as it was written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    English,
    Korean,
}

impl Locale {
    /// The first of `preferred`, BCP 47 tags such as `ko-KR` in the user's
    /// order, that tern speaks, else English.
    pub fn resolve<'a>(preferred: impl IntoIterator<Item = &'a str>) -> Self {
        preferred
            .into_iter()
            .find_map(|tag| {
                let language = tag.split(['-', '_']).next()?;
                if language.eq_ignore_ascii_case("ko") {
                    Some(Locale::Korean)
                } else if language.eq_ignore_ascii_case("en") {
                    Some(Locale::English)
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_korean_region_reads_korean() {
        assert_eq!(Locale::resolve(["ko-KR"]), Locale::Korean);
        assert_eq!(Locale::resolve(["ko"]), Locale::Korean);
        assert_eq!(Locale::resolve(["ko-Kore-KR"]), Locale::Korean);
    }

    #[test]
    fn english_or_a_language_tern_does_not_speak_reads_english() {
        assert_eq!(Locale::resolve(["en-US"]), Locale::English);
        assert_eq!(Locale::resolve(["ja-JP"]), Locale::English);
        assert_eq!(Locale::resolve([]), Locale::English);
    }

    #[test]
    fn the_first_language_tern_speaks_wins() {
        assert_eq!(Locale::resolve(["ja-JP", "ko-KR", "en-US"]), Locale::Korean);
        assert_eq!(
            Locale::resolve(["fr-FR", "en-GB", "ko-KR"]),
            Locale::English
        );
        assert_eq!(Locale::resolve(["en-US", "ko-KR"]), Locale::English);
    }
}
