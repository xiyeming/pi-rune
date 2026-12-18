//! Lightweight log syntax highlighting for the file viewer.
//!
//! Rune's built-in lexers deliberately treat `.log` as plain text (`lang_for_path` maps `log` to
//! an empty language). Application logs are still structured enough to colour usefully: an ISO
//! timestamp, a level (`INFO` / `WARN` / `ERROR` ...), a bracketed thread tag, and the JSON or
//! `key=value` payload after it. This small scanner emits `runes_kit` highlight ranges for those
//! tokens without adding a lexer dependency.

use rune_kit::syntax::{Highlight, Syntax};

/// Whether `path` is a log file the log highlighter should colour. Matches `.log`, `.logs`, and
/// rotated files such as `app.log.1` / `app.2026-12-18.log`.
pub fn is_log_path(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    name.ends_with(".log") || name.ends_with(".logs") || name.contains(".log.")
}

/// Synchronous highlighter work is bounded like Rune's built-in one: Parley has a hard style-run
/// ceiling per laid-out document, and a multi-megabyte log with tens of thousands of highlighted
/// tokens would otherwise panic ("too many styles") in the editor's wrap measurement. Past this
/// budget the rest of the file renders in the default ink.
const MAX_SCAN_BYTES: usize = 512 * 1024;
const MAX_HIGHLIGHTS: usize = 12_000;

/// Highlights timestamps, levels, thread tags, JSON strings/keys, numbers, booleans and
/// `key=value` keys in `code`. Returned ranges are sorted, non-overlapping and on char boundaries,
/// bounded to the first 512 KiB / 12k tokens so huge logs stay safe in the non-virtualized editor.
pub fn highlights(code: &str) -> Vec<Highlight> {
    let mut out = Vec::new();
    let limit = code.len().min(MAX_SCAN_BYTES);
    let mut start = 0usize;
    let bytes = code.as_bytes();
    while start < limit && out.len() < MAX_HIGHLIGHTS {
        let end = code[start..].find('\n').map_or(code.len(), |i| start + i);
        let line_end = end.min(limit);
        highlight_line(code, start, line_end, &mut out);
        if out.len() >= MAX_HIGHLIGHTS || end >= limit || end >= code.len() || bytes.get(end) != Some(&b'\n') {
            break;
        }
        start = end + 1;
    }
    out.truncate(MAX_HIGHLIGHTS);
    out
}

fn push(out: &mut Vec<Highlight>, start: usize, end: usize, kind: Syntax) {
    if start < end && out.len() < MAX_HIGHLIGHTS {
        out.push((start..end, kind.into()));
    }
}

fn highlight_line(code: &str, start: usize, end: usize, out: &mut Vec<Highlight>) {
    let line = &code[start..end];
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < line.len() {
        // Timestamp at a token boundary: `2026-12-18 11:14:50.024` or `11:14:50,024`.
        if (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes[i].is_ascii_digit()
            && let Some(len) = timestamp_len(&line[i..])
        {
            push(out, start + i, start + i + len, Syntax::Number);
            i += len;
            continue;
        }
        // Log level word, case-insensitive, on token boundaries.
        if (i == 0 || !is_word_byte(bytes[i - 1]))
            && is_word_start(bytes[i])
            && let Some((len, kind)) = level_at(&line[i..])
        {
            push(out, start + i, start + i + len, kind);
            i += len;
            continue;
        }
        // Quoted string: property when followed by `:`, otherwise a string.
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let mut j = i + 1;
            let mut escaped = false;
            while j < line.len() {
                let b = bytes[j];
                if escaped {
                    escaped = false;
                    j += 1;
                } else if b == b'\\' {
                    escaped = true;
                    j += 1;
                } else if b == quote {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            let mut k = j;
            while k < line.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            let kind = if bytes.get(k) == Some(&b':') { Syntax::Property } else { Syntax::String };
            push(out, start + i, start + j, kind);
            i = j;
            continue;
        }
        // Bracketed thread/component tag (`[msg-dispatch-2]`), as Rails/Python-style logs print.
        if bytes[i] == b'['
            && let Some(close) = line[i + 1..].find(']')
        {
            let end_tag = i + 1 + close;
            let inner = &line[i + 1..end_tag];
            if !inner.is_empty()
                && inner.len() <= 48
                && !inner.contains(char::is_whitespace)
                && !inner.contains('"')
            {
                push(out, start + i + 1, start + end_tag, Syntax::Type);
                i = end_tag + 1;
                continue;
            }
        }
        // Number token.
        if bytes[i].is_ascii_digit()
            && (i == 0 || !is_word_byte(bytes[i - 1]))
        {
            let mut j = i + 1;
            while j < line.len()
                && (bytes[j].is_ascii_digit()
                    || matches!(bytes[j], b'.' | b':' | b'-' | b'+')
                        && bytes.get(j + 1).is_some_and(|b| b.is_ascii_digit()))
            {
                j += 1;
            }
            push(out, start + i, start + j, Syntax::Number);
            i = j;
            continue;
        }
        // Identifier: `key=` / `key:` gets Property, booleans/null get Keyword, other bare words
        // stay in the default ink (log prose is not code).
        if is_word_start(bytes[i]) && (i == 0 || !is_word_byte(bytes[i - 1])) {
            let mut j = i + 1;
            while j < line.len() && (is_word_byte(bytes[j]) || bytes[j] == b'-') {
                j += 1;
            }
            let word = &line[i..j];
            let mut k = j;
            while k < line.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                k += 1;
            }
            let next = bytes.get(k).copied();
            let kind = if matches!(next, Some(b'=') | Some(b':')) {
                Some(Syntax::Property)
            } else if matches!(word, "true" | "false" | "null" | "True" | "False" | "None") {
                Some(Syntax::Keyword)
            } else {
                None
            };
            if let Some(kind) = kind {
                push(out, start + i, start + j, kind);
            }
            i = j;
            continue;
        }
        // Advance a whole UTF-8 character: byte-stepping could leave `i` inside a multi-byte
        // character, where slicing `&line[i..]` panics.
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn level_at(s: &str) -> Option<(usize, Syntax)> {
    // Longest names first so `WARN` is not read as a prefix of `WARNING` (and `INFO` inside
    // `INFOBAR` is rejected by the boundary check below).
    for (name, kind) in [
        ("CRITICAL", Syntax::Keyword),
        ("WARNING", Syntax::Type),
        ("NOTICE", Syntax::Function),
        ("ERROR", Syntax::Keyword),
        ("FATAL", Syntax::Keyword),
        ("TRACE", Syntax::Comment),
        ("DEBUG", Syntax::Comment),
        ("INFO", Syntax::Function),
        ("WARN", Syntax::Type),
    ] {
        if s.len() >= name.len()
            && s.as_bytes()[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            && !s.as_bytes().get(name.len()).copied().is_some_and(is_word_byte)
        {
            return Some((name.len(), kind));
        }
    }
    None
}

fn timestamp_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    // HH:MM:SS(.mmm)?
    let time_len = |b: &[u8]| -> Option<usize> {
        if b.len() >= 8
            && b[..2].iter().all(u8::is_ascii_digit)
            && b[2] == b':'
            && b[3..5].iter().all(u8::is_ascii_digit)
            && b[5] == b':'
            && b[6..8].iter().all(u8::is_ascii_digit)
        {
            let mut n = 8;
            if b.len() > 9 && matches!(b[8], b'.' | b',') && b[9].is_ascii_digit() {
                n = 10;
                while n < b.len() && b[n].is_ascii_digit() {
                    n += 1;
                }
            }
            Some(n)
        } else {
            None
        }
    };
    // Date part YYYY-MM-DD followed by T/space and a time.
    if b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b.get(10).is_some_and(|&c| c == b' ' || c == b'T')
    {
        let mut n = 11;
        let rest = &b[n..];
        let t = time_len(rest)?;
        n += t;
        // Optional timezone `Z` or `+08:00`.
        if b.get(n) == Some(&b'Z') {
            n += 1;
        } else if matches!(b.get(n), Some(b'+') | Some(b'-'))
            && b.len() > n + 5
            && b[n + 1..n + 3].iter().all(u8::is_ascii_digit)
            && b[n + 3] == b':'
            && b[n + 4..n + 6].iter().all(u8::is_ascii_digit)
        {
            n += 6;
        }
        return Some(n);
    }
    time_len(b)
}

/// Test helper: the source text covered by a highlight.
#[cfg(test)]
fn slice_for<'a>(code: &'a str, range: &std::ops::Range<usize>) -> &'a str {
    &code[range.clone()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune_kit::syntax::Paint;

    fn kinds(code: &str) -> Vec<(&str, Syntax)> {
        highlights(code)
            .into_iter()
            .filter_map(|(range, paint)| match paint {
                Paint::Kind(kind) => Some((slice_for(code, &range), kind)),
                Paint::Color(_) => None,
            })
            .collect()
    }

    #[test]
    fn recognises_log_paths_and_rotations() {
        assert!(is_log_path("backend/logs/rywz.log"));
        assert!(is_log_path("app.LOG"));
        assert!(is_log_path("app.log.1"));
        assert!(is_log_path("logs/app.2026-12-18.log"));
        assert!(!is_log_path("src/main.rs"));
        assert!(!is_log_path("logs/readme.txt"));
    }

    #[test]
    fn highlights_timestamps_levels_tags_and_json_payload_fields() {
        let line = "2026-12-18 11:14:50.024 [msg-dispatch-2] INFO railway.report - count=4 payload=[{\"device_id\":\"SH001\",\"enabled\":true,\"n\":12}]";
        let got = kinds(line);
        let has = |text: &str, kind: Syntax| got.iter().any(|(t, k)| *t == text && *k == kind);
        assert!(has("2026-12-18 11:14:50.024", Syntax::Number), "{got:?}");
        assert!(has("msg-dispatch-2", Syntax::Type), "{got:?}");
        assert!(has("INFO", Syntax::Function), "{got:?}");
        assert!(has("count", Syntax::Property), "{got:?}");
        assert!(has("payload", Syntax::Property), "{got:?}");
        assert!(has("\"device_id\"", Syntax::Property), "{got:?}");
        assert!(has("\"SH001\"", Syntax::String), "{got:?}");
        assert!(has("true", Syntax::Keyword), "{got:?}");
        assert!(has("12", Syntax::Number), "{got:?}");
    }

    #[test]
    fn levels_are_case_insensitive_and_boundary_checked() {
        let got = kinds("2026-01-02T03:04:05Z error INFOBAR warn");
        assert!(got.iter().any(|(t, k)| *t == "error" && *k == Syntax::Keyword), "{got:?}");
        assert!(got.iter().any(|(t, k)| *t == "warn" && *k == Syntax::Type), "{got:?}");
        assert!(!got.iter().any(|(t, _)| *t == "INFOBAR"), "{got:?}");
    }

    #[test]
    fn huge_logs_are_bounded_for_parleys_style_budget() {
        let line = "2026-12-18 11:14:50.024 [main] WARN  com.railway.Report - message payload=[{\"device_id\":\"SH001\",\"enabled\":true,\"n\":12}]\n";
        let code = line.repeat(40_000);
        let ranges = highlights(&code);
        assert!(!ranges.is_empty());
        assert!(ranges.len() <= MAX_HIGHLIGHTS, "too many highlight ranges: {}", ranges.len());
        let last = ranges.last().unwrap().0.end;
        assert!(last <= MAX_SCAN_BYTES, "highlight past scan budget: {last}");
    }

    #[test]
    fn ranges_are_sorted_valid_and_non_overlapping() {
        let code = "2026-12-18 11:14:50.024 [x] ERROR {\"k\":\"v\",\"n\":-1.5,\"ok\":false}\nplain line 你好\n";
        let ranges = highlights(code);
        let mut last = 0;
        for (range, _) in &ranges {
            assert!(range.start >= last, "{ranges:?}");
            assert!(range.start < range.end && range.end <= code.len(), "{range:?}");
            assert!(code.is_char_boundary(range.start) && code.is_char_boundary(range.end));
            last = range.end;
        }
    }
}
