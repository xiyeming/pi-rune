//! Shared literal / regex matching and replacement for file find bars and project content search.
//!
//! Both surfaces use the same rules: literal queries escape regex syntax, regex queries support
//! `$1` / `${name}` replacement expansion, matching runs on UTF-8 byte ranges over the whole text
//! (multi-line `^`/`$` enabled, `.` does not cross newlines), and empty matches advance safely.

use regex::{Regex, RegexBuilder};

/// Matching options shared by file and project search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

/// One match as a byte range in the searched text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Match {
    pub start: usize,
    pub end: usize,
}

/// A compiled query. Invalid regexes report the regex crate's message to show inline.
pub struct Matcher {
    regex: Regex,
    regex_mode: bool,
}

impl Matcher {
    pub fn new(query: &str, opts: Options) -> Result<Self, String> {
        if query.is_empty() {
            return Err(String::new());
        }
        let body = if opts.regex { query.to_owned() } else { regex::escape(query) };
        let pattern = if opts.whole_word { format!(r"(?u:\b(?:{body})\b)") } else { body };
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .multi_line(true)
            .size_limit(16 * 1024 * 1024)
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self { regex, regex_mode: opts.regex })
    }

    pub fn regex_mode(&self) -> bool {
        self.regex_mode
    }

    /// All matches in `text`, capped at `limit` (0 means unlimited).
    pub fn find_all(&self, text: &str, limit: usize) -> Vec<Match> {
        let mut out = Vec::new();
        for m in self.regex.find_iter(text) {
            out.push(Match { start: m.start(), end: m.end() });
            if limit > 0 && out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Next match at/after byte `from`, optionally wrapping to the start.
    pub fn next_from(&self, text: &str, from: usize, wrap: bool) -> Option<Match> {
        let from = from.min(text.len());
        let found = self
            .regex
            .find_iter(text)
            .map(|m| Match { start: m.start(), end: m.end() })
            .find(|m| m.start >= from);
        if found.is_some() || !wrap {
            return found;
        }
        self.regex.find_iter(text).next().map(|m| Match { start: m.start(), end: m.end() })
    }

    /// Previous match strictly before byte `from`, optionally wrapping to the last match.
    pub fn prev_from(&self, text: &str, from: usize, wrap: bool) -> Option<Match> {
        let mut last = None;
        let mut before = None;
        for m in self.regex.find_iter(text) {
            let item = Match { start: m.start(), end: m.end() };
            if m.start() < from {
                before = Some(item);
            }
            last = Some(item);
        }
        if before.is_some() || !wrap {
            return before;
        }
        last
    }

    /// Replacement text for one match, expanding `$1` / `${name}` in regex mode only.
    pub fn replacement_for(&self, text: &str, at: Match, replacement: &str) -> String {
        if !self.regex_mode {
            return replacement.to_owned();
        }
        let mut out = String::new();
        for caps in self.regex.captures_iter(text) {
            let Some(m) = caps.get(0) else { continue };
            if m.start() == at.start && m.end() == at.end {
                caps.expand(replacement, &mut out);
                return out;
            }
            if m.start() > at.start {
                break;
            }
        }
        replacement.to_owned()
    }

    /// Replaces the match at `at` (clamped to valid UTF-8 boundaries). Returns the new text and the
    /// replacement's byte length.
    pub fn replace_at(&self, text: &str, at: Match, replacement: &str) -> Option<(String, usize)> {
        if at.start > at.end || at.end > text.len() || !text.is_char_boundary(at.start) || !text.is_char_boundary(at.end) {
            return None;
        }
        // Only replace a range that still matches the pattern.
        if !self.regex.find_iter(text).any(|m| m.start() == at.start && m.end() == at.end) {
            return None;
        }
        let expanded = self.replacement_for(text, at, replacement);
        let mut out = String::with_capacity(text.len() - (at.end - at.start) + expanded.len());
        out.push_str(&text[..at.start]);
        out.push_str(&expanded);
        out.push_str(&text[at.end..]);
        Some((out, expanded.len()))
    }

    /// Replaces every match. Returns the new text and how many matches were replaced.
    pub fn replace_all(&self, text: &str, replacement: &str) -> (String, usize) {
        if !self.regex_mode {
            let matches = self.find_all(text, 0);
            if matches.is_empty() {
                return (text.to_owned(), 0);
            }
            let mut out = String::with_capacity(text.len());
            let mut last = 0;
            for m in &matches {
                out.push_str(&text[last..m.start]);
                out.push_str(replacement);
                last = m.end;
            }
            out.push_str(&text[last..]);
            return (out, matches.len());
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0usize;
        let mut count = 0usize;
        for caps in self.regex.captures_iter(text) {
            let Some(m) = caps.get(0) else { continue };
            if m.start() < last {
                continue;
            }
            out.push_str(&text[last..m.start()]);
            caps.expand(replacement, &mut out);
            last = m.end();
            count += 1;
        }
        out.push_str(&text[last..]);
        (out, count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(regex: bool, case_sensitive: bool, whole_word: bool) -> Options {
        Options { regex, case_sensitive, whole_word }
    }

    #[test]
    fn literal_and_regex_matching_share_semantics() {
        let text = "Hello hello HELLO\nworld";
        let literal = Matcher::new("hello", opts(false, false, false)).unwrap();
        assert_eq!(literal.find_all(text, 0).len(), 3);
        let case = Matcher::new("hello", opts(false, true, false)).unwrap();
        assert_eq!(case.find_all(text, 0).len(), 1);
        let word = Matcher::new("hello", opts(false, false, true)).unwrap();
        assert_eq!(word.find_all(text, 0).len(), 3);
        let regex = Matcher::new(r"h(e|a)llo", opts(true, false, false)).unwrap();
        assert_eq!(regex.find_all(text, 0).len(), 3);
        assert!(Matcher::new("(", opts(true, false, false)).is_err());
        assert!(Matcher::new("", opts(false, false, false)).is_err());
    }

    #[test]
    fn navigation_wraps_and_handles_empty_regex_matches() {
        let m = Matcher::new("a", opts(false, false, false)).unwrap();
        let text = "banana";
        let first = m.next_from(text, 0, true).unwrap();
        assert_eq!(first, Match { start: 1, end: 2 });
        let last = m.prev_from(text, 6, true).unwrap();
        assert_eq!(last.start, 5);
        assert_eq!(m.next_from("banana", 6, true).unwrap().start, 1);
        // Zero-width regex advances instead of looping forever.
        let zero = Matcher::new("^", opts(true, false, false)).unwrap();
        let matches = zero.find_all("a\nb\n", 0);
        assert_eq!(matches.len(), 3);
        let (out, count) = zero.replace_all("a\nb", ">");
        assert_eq!(count, 2);
        assert_eq!(out, ">a\n>b");
    }

    #[test]
    fn regex_replace_expands_captures_and_literal_keeps_dollar() {
        let m = Matcher::new(r"(\w+)=(\d+)", opts(true, false, false)).unwrap();
        let text = "a=1 b=22";
        let (out, count) = m.replace_all(text, "$2:$1");
        assert_eq!((out.as_str(), count), ("1:a 22:b", 2));
        let literal = Matcher::new("a", opts(false, false, false)).unwrap();
        let (out, _) = literal.replace_all("a a", "$1");
        assert_eq!(out, "$1 $1");
        let first = m.find_all(text, 1)[0];
        let (one, _) = m.replace_at(text, first, "${2}-${1}").unwrap();
        assert_eq!(one, "1-a b=22");
    }
}
