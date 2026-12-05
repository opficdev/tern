//! Gitignore-syntax matching for `.ignore` files, which Git cannot evaluate,
//! ported from upstream's `IgnorePatterns`. Each pattern runs as an NFA over
//! the path's UTF-8 bytes, so a pattern such as `a*a*a*…b` cannot stall it.
//! POSIX `[:class:]` names are not supported, as upstream does not.

use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Byte(u8),
    One,
    Class {
        negated: bool,
        ranges: Vec<(u8, u8)>,
    },
    Star,
    Any,
    /// A leading or inner `**` segment: nothing, or anything ending in `/`.
    Folders,
}

#[derive(Debug)]
struct Pattern {
    tokens: Vec<Token>,
    negated: bool,
    folder_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignored,
    Included,
}

#[derive(Debug)]
pub struct IgnoreFile {
    patterns: Vec<Pattern>,
}

impl IgnoreFile {
    pub fn parse(contents: &str) -> Self {
        Self {
            patterns: contents.split('\n').filter_map(parse_line).collect(),
        }
    }

    /// The last pattern that matches decides; `None` when none does.
    pub fn decide(&self, relative_path: &str, is_folder: bool) -> Option<Decision> {
        let path = relative_path.as_bytes();
        self.patterns
            .iter()
            .rev()
            .filter(|pattern| !pattern.folder_only || is_folder)
            .find(|pattern| matches(&pattern.tokens, path))
            .map(|pattern| {
                if pattern.negated {
                    Decision::Included
                } else {
                    Decision::Ignored
                }
            })
    }
}

fn parse_class(bytes: &[u8], start: usize) -> Option<(Token, usize)> {
    let mut index = start + 1;
    let negated = matches!(bytes.get(index), Some(b'!' | b'^'));
    if negated {
        index += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while index < bytes.len() {
        let mut byte = bytes[index];
        if byte == b']' && !first {
            return Some((Token::Class { negated, ranges }, index));
        }
        if byte == b'\\' && index + 1 < bytes.len() {
            index += 1;
            byte = bytes[index];
        }
        if bytes.get(index + 1) == Some(&b'-')
            && index + 2 < bytes.len()
            && bytes[index + 2] != b']'
        {
            index += 2;
            let mut last = bytes[index];
            if last == b'\\' && index + 1 < bytes.len() {
                index += 1;
                last = bytes[index];
            }
            ranges.push((byte, last));
        } else {
            ranges.push((byte, byte));
        }
        index += 1;
        first = false;
    }
    None
}

fn parse_line(raw: &str) -> Option<Pattern> {
    let mut line = raw.strip_suffix('\r').unwrap_or(raw).to_owned();
    // Trailing spaces are dropped unless escaped; `\\ ` escapes the
    // backslash, not the space.
    while line.ends_with(' ') {
        let bytes = line.as_bytes();
        let backslashes = bytes[..bytes.len() - 1]
            .iter()
            .rev()
            .take_while(|byte| **byte == b'\\')
            .count();
        if backslashes % 2 == 1 {
            break;
        }
        line.pop();
    }
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let negated = line.starts_with('!');
    if negated || line.starts_with("\\!") || line.starts_with("\\#") {
        line.remove(0);
    }
    let folder_only = line.ends_with('/') && !line.ends_with("\\/");
    if folder_only {
        line.pop();
    }
    if line.is_empty() {
        return None;
    }
    // Every character but the last: a pattern with an inner `/` is anchored.
    let anchored =
        line[..line.len() - line.chars().next_back().map_or(0, char::len_utf8)].contains('/');
    if let Some(rest) = line.strip_prefix('/') {
        line = rest.to_owned();
    }

    let bytes = line.as_bytes();
    let mut tokens = if anchored {
        Vec::new()
    } else {
        vec![Token::Folders]
    };
    // A `[` that never closes leaves every later `[` unclosed too.
    let mut classes_close = true;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'*' && bytes.get(index + 1) == Some(&b'*') {
            let at_segment_start = index == 0 || bytes[index - 1] == b'/';
            let next = bytes.get(index + 2);
            if at_segment_start && next == Some(&b'/') {
                tokens.push(Token::Folders);
                index += 3;
                continue;
            }
            if at_segment_start && next.is_none() {
                tokens.push(Token::Any);
                index += 2;
                continue;
            }
        }
        match byte {
            b'*' => tokens.push(Token::Star),
            b'?' => tokens.push(Token::One),
            b'[' => {
                let parsed = if classes_close {
                    parse_class(bytes, index)
                } else {
                    None
                };
                match parsed {
                    Some((token, end)) => {
                        tokens.push(token);
                        index = end;
                    }
                    None => {
                        classes_close = false;
                        tokens.push(Token::Byte(byte));
                    }
                }
            }
            b'\\' if index + 1 < bytes.len() => {
                index += 1;
                tokens.push(Token::Byte(bytes[index]));
            }
            _ => tokens.push(Token::Byte(byte)),
        }
        index += 1;
    }
    Some(Pattern {
        tokens,
        negated,
        folder_only,
    })
}

/// A state is a token position; a `Folders` token that has consumed part of
/// a segment is `Partial`, since it may only finish after the next `/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    At(usize),
    Partial(usize),
}

fn matches(tokens: &[Token], path: &[u8]) -> bool {
    let add = |set: &mut BTreeSet<State>, mut position: usize| {
        // Wildcards also match nothing, so reaching one reaches the next.
        while position <= tokens.len() && set.insert(State::At(position)) {
            match tokens.get(position) {
                Some(Token::Star | Token::Any | Token::Folders) => position += 1,
                _ => return,
            }
        }
    };
    let mut states = BTreeSet::new();
    add(&mut states, 0);
    for &byte in path {
        let mut next = BTreeSet::new();
        for state in &states {
            let position = match state {
                State::At(position) | State::Partial(position) => *position,
            };
            let Some(token) = tokens.get(position) else {
                continue;
            };
            match token {
                Token::Byte(expected) => {
                    if *expected == byte {
                        add(&mut next, position + 1);
                    }
                }
                Token::One => {
                    if byte != b'/' {
                        add(&mut next, position + 1);
                    }
                }
                Token::Class { negated, ranges } => {
                    let in_range = ranges
                        .iter()
                        .any(|(first, last)| *first <= byte && byte <= *last);
                    if byte != b'/' && in_range != *negated {
                        add(&mut next, position + 1);
                    }
                }
                Token::Star => {
                    if byte != b'/' {
                        add(&mut next, position);
                    }
                }
                Token::Any => add(&mut next, position),
                Token::Folders => {
                    if byte == b'/' {
                        add(&mut next, position);
                    } else {
                        next.insert(State::Partial(position));
                    }
                }
            }
        }
        if next.is_empty() {
            return false;
        }
        states = next;
    }
    states.contains(&State::At(tokens.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(file: &str, path: &str, folder: bool) -> Option<Decision> {
        IgnoreFile::parse(file).decide(path, folder)
    }

    #[test]
    fn patterns_match_as_git_matches_them() {
        assert_eq!(decide("vendor/", "vendor", true), Some(Decision::Ignored));
        assert_eq!(decide("vendor/", "vendor", false), None);
        assert_eq!(decide("vendor/", "a/vendor", true), Some(Decision::Ignored));
        assert_eq!(decide("/vendor", "a/vendor", true), None);
        assert_eq!(decide("a/b", "x/a/b", false), None);
        assert_eq!(
            decide("*.log", "deep/x.log", false),
            Some(Decision::Ignored)
        );
        assert_eq!(
            decide("*.log\n!keep.log", "keep.log", false),
            Some(Decision::Included)
        );
        assert_eq!(
            decide("**/build", "a/b/build", true),
            Some(Decision::Ignored)
        );
        assert_eq!(decide("a/**/z", "a/z", false), Some(Decision::Ignored));
        assert_eq!(decide("a/**/z", "a/b/c/z", false), Some(Decision::Ignored));
        assert_eq!(decide("a/**/bar", "a/xbar", false), None);
        assert_eq!(decide("a/**", "a/b/c", false), Some(Decision::Ignored));
        assert_eq!(
            decide("f[0-9].txt", "f7.txt", false),
            Some(Decision::Ignored)
        );
        assert_eq!(decide("f[!0-9].txt", "f7.txt", false), None);
        assert_eq!(decide("[[x", "[[x", false), Some(Decision::Ignored));
        assert_eq!(decide("\\#hash", "#hash", false), Some(Decision::Ignored));
        assert_eq!(decide("# comment\n\n", "comment", false), None);
        assert_eq!(decide("trail\\ ", "trail ", false), Some(Decision::Ignored));
        assert_eq!(decide("trail  ", "trail", false), Some(Decision::Ignored));
        assert_eq!(decide("?", "é", false), None);
    }

    #[test]
    fn a_long_pattern_runs_in_linear_time() {
        let pattern = format!("{}b", "a*".repeat(40));
        let path = "a".repeat(200);
        assert_eq!(decide(&pattern, &path, false), None);
    }
}
