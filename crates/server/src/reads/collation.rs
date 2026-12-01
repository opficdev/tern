//! `String.prototype.localeCompare` as Node's ICU orders file names under
//! the root collation: punctuation, then digits, then letters; accents and
//! then case only break ties (lowercase first); with `numeric`, a run of
//! digits compares by its value.

use std::cmp::Ordering;

/// Characters that sort before digits, in the order the root collation
/// gives them.
const PUNCTUATION: &str = "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Primary {
    Punctuation(usize),
    /// Digits: with `numeric`, a whole run by value (leading zeros dropped,
    /// so longer is larger).
    Number(usize, Vec<u8>),
    Letter(char),
    /// Other characters in code point order, Hangul ahead of Han as in the
    /// root collation.
    Other(u8, char),
}

#[derive(PartialEq, Eq)]
struct Element {
    primary: Primary,
    /// The accent, as an index into the base letter's variants.
    secondary: u8,
    /// 0 lowercase, 1 uppercase.
    tertiary: u8,
}

#[cfg(test)]
fn compare(left: &str, right: &str, numeric: bool) -> Ordering {
    SortKey::new(left, numeric).cmp(&SortKey::new(right, numeric))
}

/// A string's collation elements, made once so a long list sorts without
/// making them again for every comparison.
#[derive(PartialEq, Eq)]
pub struct SortKey(Vec<Element>);

impl SortKey {
    pub fn new(text: &str, numeric: bool) -> Self {
        Self(elements(text, numeric))
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let (left, right) = (&self.0, &other.0);
        let by = |level: &dyn Fn(&Element, &Element) -> Ordering| {
            for (a, b) in left.iter().zip(right) {
                let order = level(a, b);
                if order != Ordering::Equal {
                    return order;
                }
            }
            Ordering::Equal
        };
        by(&|a, b| a.primary.cmp(&b.primary))
            .then(left.len().cmp(&right.len()))
            .then_with(|| by(&|a, b| a.secondary.cmp(&b.secondary)))
            .then_with(|| by(&|a, b| a.tertiary.cmp(&b.tertiary)))
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn elements(text: &str, numeric: bool) -> Vec<Element> {
    let chars: Vec<char> = text.chars().collect();
    let mut elements = Vec::with_capacity(chars.len());
    let mut index = 0;
    while index < chars.len() {
        let char = chars[index];
        if char.is_ascii_digit() {
            let end = if numeric {
                chars[index..]
                    .iter()
                    .position(|c| !c.is_ascii_digit())
                    .map_or(chars.len(), |offset| index + offset)
            } else {
                index + 1
            };
            let digits: Vec<u8> = chars[index..end]
                .iter()
                .map(|c| *c as u8 - b'0')
                .skip_while(|digit| *digit == 0)
                .collect();
            elements.push(Element {
                primary: Primary::Number(digits.len(), digits),
                secondary: 0,
                tertiary: 0,
            });
            index = end;
            continue;
        }
        elements.push(element(char));
        index += 1;
    }
    elements
}

fn element(char: char) -> Element {
    if let Some(position) = PUNCTUATION.chars().position(|c| c == char) {
        return Element {
            primary: Primary::Punctuation(position),
            secondary: 0,
            tertiary: 0,
        };
    }
    let tertiary = u8::from(char.is_uppercase());
    let lower = char.to_lowercase().next().unwrap_or(char);
    let (base, secondary) = fold_accent(lower);
    let primary = if base.is_ascii_lowercase() {
        Primary::Letter(base)
    } else if ('\u{ac00}'..='\u{d7a3}').contains(&base) || ('\u{1100}'..='\u{11ff}').contains(&base)
    {
        Primary::Other(1, base)
    } else if ('\u{4e00}'..='\u{9fff}').contains(&base) || ('\u{3400}'..='\u{4dbf}').contains(&base)
    {
        Primary::Other(2, base)
    } else {
        Primary::Other(0, base)
    };
    Element {
        primary,
        secondary,
        tertiary,
    }
}

/// A Latin letter's base letter and which accent it carries.
fn fold_accent(char: char) -> (char, u8) {
    const VARIANTS: &[(char, &str)] = &[
        ('a', "áàâåäãą"),
        ('c', "ćĉčç"),
        ('e', "éèêěëėę"),
        ('i', "íìîïį"),
        ('n', "ńňñ"),
        ('o', "óòôöőõø"),
        ('s', "śŝšş"),
        ('u', "úùûůüűų"),
        ('y', "ýÿ"),
        ('z', "źžż"),
    ];
    for (base, variants) in VARIANTS {
        if let Some(position) = variants.chars().position(|c| c == char) {
            return (*base, position as u8 + 1);
        }
    }
    (char, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str], numeric: bool) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        names.sort_by(|left, right| compare(left, right, numeric));
        names
    }

    #[test]
    fn orders_names_as_node_does() {
        assert_eq!(
            sorted(
                &["b", "B", "a", "_x", ".git", "10", "9", "A", "é", "e", "f"],
                true
            ),
            ["_x", ".git", "9", "10", "a", "A", "b", "B", "e", "é", "f"]
        );
        assert_eq!(
            sorted(&["file10", "file9", "file09"], true),
            ["file9", "file09", "file10"]
        );
        assert_eq!(sorted(&["file10", "file9"], false), ["file10", "file9"]);
        assert_eq!(
            sorted(&["a/b", "a-b", "ab", "a.b"], false),
            ["a-b", "a.b", "a/b", "ab"]
        );
    }
}
