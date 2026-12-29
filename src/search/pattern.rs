//! Search pattern syntax.

use crate::inspect::Endian;
use regex::bytes::{Regex, RegexBuilder};
use std::fmt::Write;
use std::ops::Range;

/// Longest regex match guaranteed to be found across a chunk boundary.
const REGEX_LOOKAHEAD: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Pattern {
    regex: Regex,
    /// Match length, when every match has the same one.
    fixed: Option<usize>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PatternError {
    #[error("the pattern is empty")]
    Empty,
    #[error("hex needs two digits per byte, not `{0}`")]
    BadHex(String),
    #[error("`{value}` is not a valid {kind}")]
    BadNumber { kind: String, value: String },
    #[error("bad regex: {0}")]
    BadRegex(String),
}

/// Parses hex with `?` wildcards, `"text"`, `w"utf-16"`, `/regex/` or
/// `u32:1234`-style numbers.
pub fn parse(input: &str, endian: Endian) -> Result<Pattern, PatternError> {
    let input = input.trim();
    if let Some(text) = input.strip_prefix('"') {
        return literal(text.strip_suffix('"').unwrap_or(text).as_bytes());
    }
    if let Some(text) = input.strip_prefix("w\"") {
        let text = text.strip_suffix('"').unwrap_or(text);
        let bytes: Vec<u8> = text
            .encode_utf16()
            .flat_map(|u| match endian {
                Endian::Little => u.to_le_bytes(),
                Endian::Big => u.to_be_bytes(),
            })
            .collect();
        return literal(&bytes);
    }
    if let Some(source) = input.strip_prefix('/') {
        let source = source.strip_suffix('/').unwrap_or(source);
        if source.is_empty() {
            return Err(PatternError::Empty);
        }
        return build(source, None);
    }
    if let Some((kind, value)) = input.split_once(':') {
        return number(kind.trim(), value.trim(), endian);
    }
    hex(input)
}

fn hex(input: &str) -> Result<Pattern, PatternError> {
    let mut source = String::new();
    let mut len = 0;
    for token in input.split_whitespace() {
        let digits: Vec<char> = token.chars().collect();
        let valid = |c: &char| *c == '?' || c.is_ascii_hexdigit();
        if digits.len() % 2 != 0 || !digits.iter().all(valid) {
            return Err(PatternError::BadHex(token.into()));
        }
        for pair in digits.chunks(2) {
            let (hi, lo) = (pair[0].to_digit(16), pair[1].to_digit(16));
            // Writing to a String cannot fail.
            let _ = match (hi, lo) {
                (Some(h), Some(l)) => write!(source, r"\x{h:x}{l:x}"),
                (Some(h), None) => write!(source, r"[\x{h:x}0-\x{h:x}f]"),
                (None, Some(l)) => {
                    source.push('[');
                    for h in 0..16 {
                        let _ = write!(source, r"\x{h:x}{l:x}");
                    }
                    source.push(']');
                    Ok(())
                }
                (None, None) => write!(source, r"[\x00-\xff]"),
            };
            len += 1;
        }
    }
    if len == 0 {
        return Err(PatternError::Empty);
    }
    build(&source, Some(len))
}

fn number(kind: &str, value: &str, endian: Endian) -> Result<Pattern, PatternError> {
    let bad = || PatternError::BadNumber {
        kind: kind.into(),
        value: value.into(),
    };
    let (negative, digits) = match value.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, value),
    };
    let int = match digits.strip_prefix("0x") {
        Some(d) => i128::from_str_radix(d, 16),
        None => digits.parse(),
    }
    .map(|n| if negative { -n } else { n });

    macro_rules! int {
        ($t:ty) => {
            <$t>::try_from(int.map_err(|_| bad())?)
                .map_err(|_| bad())?
                .to_be_bytes()
                .to_vec()
        };
    }
    let mut bytes = match kind {
        "u8" => int!(u8),
        "i8" => int!(i8),
        "u16" => int!(u16),
        "i16" => int!(i16),
        "u32" => int!(u32),
        "i32" => int!(i32),
        "u64" => int!(u64),
        "i64" => int!(i64),
        "f32" => value
            .parse::<f32>()
            .map_err(|_| bad())?
            .to_be_bytes()
            .to_vec(),
        "f64" => value
            .parse::<f64>()
            .map_err(|_| bad())?
            .to_be_bytes()
            .to_vec(),
        _ => {
            return Err(PatternError::BadNumber {
                kind: "number type (use u8 to u64, i8 to i64, f32 or f64)".into(),
                value: kind.into(),
            });
        }
    };
    if endian == Endian::Little {
        bytes.reverse();
    }
    literal(&bytes)
}

fn literal(bytes: &[u8]) -> Result<Pattern, PatternError> {
    if bytes.is_empty() {
        return Err(PatternError::Empty);
    }
    let source: String = bytes.iter().map(|b| format!(r"\x{b:02x}")).collect();
    build(&source, Some(bytes.len()))
}

fn build(source: &str, fixed: Option<usize>) -> Result<Pattern, PatternError> {
    let regex = RegexBuilder::new(source)
        .unicode(false)
        .dot_matches_new_line(true)
        .build()
        .map_err(|e| {
            // The last line holds the reason; the rest is an ASCII drawing.
            let text = e.to_string();
            let last = text.lines().last().unwrap_or_default();
            PatternError::BadRegex(last.trim_start_matches("error: ").into())
        })?;
    Ok(Pattern { regex, fixed })
}

impl Pattern {
    /// Bytes past a chunk that must be visible to finish a match in it.
    pub(super) fn lookahead(&self) -> usize {
        self.fixed.map_or(REGEX_LOOKAHEAD, |n| n - 1)
    }

    /// Whether all matches have the same length.
    pub fn is_fixed(&self) -> bool {
        self.fixed.is_some()
    }

    /// The first non-empty match starting at `from` or later.
    pub(super) fn find_at(&self, hay: &[u8], mut from: usize) -> Option<Range<usize>> {
        while from <= hay.len() {
            let m = self.regex.find_at(hay, from)?;
            if !m.is_empty() {
                return Some(m.range());
            }
            from = m.end() + 1;
        }
        None
    }

    /// Where to look for the match after `m`. Fixed-length matches may
    /// overlap; regex matches may not, which keeps scanning linear.
    pub(super) fn after(&self, m: &Range<usize>) -> usize {
        if self.fixed.is_some() {
            m.start + 1
        } else {
            m.end
        }
    }
}

/// All matches in `bytes`, for highlighting what is on screen.
pub fn matches_in(p: &Pattern, bytes: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(m) = p.find_at(bytes, from) {
        from = p.after(&m);
        out.push(m);
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use Endian::{Big, Little};

    fn hits(p: &str, e: Endian, hay: &[u8]) -> Vec<Range<usize>> {
        matches_in(&parse(p, e).unwrap(), hay)
    }

    #[test]
    fn hex_with_wildcards() {
        assert_eq!(hits("7f 45", Little, b"\x00\x7fE"), [1..3]);
        assert_eq!(hits("7F45", Little, b"\x00\x7fE"), [1..3]);
        assert_eq!(hits("7f ?? 4?", Little, b"\x7f\n\x4f \x7f\x00\x50"), [0..3]);
        assert_eq!(hits("?f", Little, b"\x0f\xf0\xff"), [0..1, 2..3]);
    }

    #[test]
    fn text_and_utf16() {
        assert_eq!(hits("\"a.b\"", Little, b"axb a.b"), [4..7]);
        assert_eq!(hits("\"\u{e9}\"", Little, "x\u{e9}".as_bytes()), [1..3]);
        assert_eq!(hits("w\"hi\"", Little, b"h\0i\0"), [0..4]);
        assert_eq!(hits("w\"hi\"", Big, b"h\0i\0"), Vec::<Range<usize>>::new());
        assert_eq!(hits("w\"hi\"", Big, b"\0h\0i"), [0..4]);
    }

    #[test]
    fn regex_is_bytewise() {
        assert_eq!(hits(r"/a\xff+b/", Little, b"-a\xff\xffb"), [1..5]);
        assert_eq!(hits("/z*/", Little, b"aazz"), [2..4]);
    }

    #[test]
    fn numbers_follow_endianness() {
        assert_eq!(hits("u32:1234", Little, &1234u32.to_le_bytes()), [0..4]);
        assert_eq!(hits("u32:0x4d2", Big, &1234u32.to_be_bytes()), [0..4]);
        assert_eq!(hits("i16:-5", Little, &(-5i16).to_le_bytes()), [0..2]);
        assert_eq!(hits("f32:1.5", Big, &1.5f32.to_be_bytes()), [0..4]);
        assert_eq!(hits("f64:1.5", Little, &1.5f64.to_le_bytes()), [0..8]);
    }

    #[test]
    fn bad_patterns_are_errors() {
        for bad in [
            "", "  ", "7", "zz", "7 f", "u8:300", "u8:-1", "u9:1", "/(/", "//", "\"\"",
        ] {
            assert!(parse(bad, Little).is_err(), "{bad:?}");
        }
    }
}
