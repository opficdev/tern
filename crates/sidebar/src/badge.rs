//! A project's badge: a short mark from its name, on a color picked from
//! its name, so a project looks the same wherever it shows.
//!
//! Ported from `upstream/packages/shared/src/projectMonogram.ts` and
//! `projectColor` in `upstream/apps/web/src/projectIdentity.ts`. Upstream
//! first brings the name to NFKC form, which changes only compatibility
//! characters such as full-width letters; tern reads the name as it is.

use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory as _};
use unicode_script::{Script, UnicodeScript as _};

/// How many colors a badge can take, in upstream's order: gray, red,
/// orange, amber, yellow, lime, green, emerald, teal, cyan, sky, blue,
/// indigo, violet, purple, fuchsia, pink, rose.
pub const COLORS: usize = 18;

fn group(c: char) -> GeneralCategoryGroup {
    c.general_category_group()
}

fn is_word_char(c: char) -> bool {
    matches!(
        group(c),
        GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number
    )
}

/// The words of `name`: runs that start with a letter or digit and go on
/// through letters, digits and marks.
fn words(name: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start = None;
    for (index, c) in name.char_indices() {
        let continues = is_word_char(c) || group(c) == GeneralCategoryGroup::Mark;
        match start {
            Some(_) if continues => {}
            Some(from) => {
                words.push(&name[from..index]);
                start = is_word_char(c).then_some(index);
            }
            None if is_word_char(c) => start = Some(index),
            None => {}
        }
    }
    if let Some(from) = start {
        words.push(&name[from..]);
    }
    words
}

/// The glyphs of `word`: each character with the marks after it.
fn glyphs(word: &str) -> Vec<&str> {
    let mut glyphs = Vec::new();
    let mut start = 0;
    for (index, c) in word.char_indices().skip(1) {
        if group(c) != GeneralCategoryGroup::Mark {
            glyphs.push(&word[start..index]);
            start = index;
        }
    }
    if !word.is_empty() {
        glyphs.push(&word[start..]);
    }
    glyphs
}

/// Whether one glyph of `glyph`'s script already reads as a compact mark,
/// as an ideograph or a Hangul syllable does.
fn reads_alone(glyph: &str) -> bool {
    glyph.chars().next().is_some_and(|c| {
        let scripts = c.script_extension();
        [
            Script::Han,
            Script::Hiragana,
            Script::Katakana,
            Script::Hangul,
        ]
        .into_iter()
        .any(|script| scripts.contains_script(script))
    })
}

/// The mark on `name`'s badge: the first glyph of its first word, then the
/// first digit after it, else the first glyph of its last word, else the
/// last glyph of its only word, in capitals. A name with nothing to take
/// is "PR"; a Chinese, Japanese or Korean first glyph stands alone.
pub fn monogram(name: &str) -> String {
    let words = words(name.trim());
    let Some(first_word) = words.first() else {
        return "PR".into();
    };
    let first_glyphs = glyphs(first_word);
    let first = first_glyphs[0];
    if reads_alone(first) {
        return first.into();
    }
    let digit = first_glyphs[1..].iter().copied().find(|glyph| {
        glyph
            .chars()
            .any(|c| group(c) == GeneralCategoryGroup::Number)
    });
    let second = digit
        .or_else(|| {
            if words.len() > 1 {
                words.last().and_then(|word| glyphs(word).first().copied())
            } else {
                first_glyphs.last().copied()
            }
        })
        .unwrap_or(first);
    let upper = format!("{first}{second}").to_uppercase();
    glyphs(&upper).into_iter().take(2).collect()
}

/// Which of the [`COLORS`] `name`'s badge takes.
pub fn color(name: &str) -> usize {
    let lower = name.trim().to_lowercase();
    let seed = if lower.is_empty() { "project" } else { &lower };
    seed.chars()
        .fold(0, |index, c| (index * 31 + c as usize) % COLORS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monogram_takes_a_first_glyph_and_a_second_one() {
        assert_eq!(monogram("tern"), "TN");
        assert_eq!(monogram("review-bot"), "RB");
        assert_eq!(monogram("  Pull requests  "), "PR");
        // A digit in the first word wins the second place.
        assert_eq!(monogram("i18n"), "I1");
        assert_eq!(monogram("i18n tools"), "I1");
        // One letter makes a one-letter mark.
        assert_eq!(monogram("x"), "XX");
        assert_eq!(monogram("é-mail"), "ÉM");
    }

    #[test]
    fn a_name_with_nothing_to_take_is_pr() {
        assert_eq!(monogram(""), "PR");
        assert_eq!(monogram("--- !!"), "PR");
    }

    #[test]
    fn an_ideograph_or_a_syllable_stands_alone() {
        assert_eq!(monogram("터미널 앱"), "터");
        assert_eq!(monogram("東京 tools"), "東");
    }

    #[test]
    fn the_color_follows_the_name_and_ignores_case() {
        assert_eq!(color("tern"), color("TERN"));
        assert_eq!(color(" tern "), color("tern"));
        assert_eq!(color(""), color("project"));
        // As upstream's hash, ((116 * 31 + 101) * 31 + 114) * 31 + 110,
        // reduced mod 18 at each step: amber.
        assert_eq!(color("tern"), 3);
        // Teal.
        assert_eq!(color("i18n"), 8);
    }
}
