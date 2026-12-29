//! Text formats for copying and pasting bytes.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFormat {
    Hex,
    Text,
    CArray,
}

pub fn format(bytes: &[u8], f: CopyFormat) -> String {
    // One buffer, since selections can be many megabytes.
    let join = |prefix: &str, sep: &str| {
        let mut out = String::with_capacity(bytes.len() * (prefix.len() + sep.len() + 2));
        for (i, b) in bytes.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            out.push_str(prefix);
            for digit in [b >> 4, b & 15] {
                out.extend(char::from_digit(digit.into(), 16));
            }
        }
        out
    };
    match f {
        CopyFormat::Hex => join("", " "),
        CopyFormat::CArray => format!("{{ {} }}", join("0x", ", ")),
        CopyFormat::Text => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Reads pasted text as hex digits or a C array, or as raw text.
pub fn parse_paste(text: &str, as_text: bool) -> Result<Vec<u8>, String> {
    if as_text {
        return Ok(text.as_bytes().to_vec());
    }
    let separator = |c: char| c.is_whitespace() || matches!(c, ',' | ';' | '{' | '}');
    let mut out = Vec::new();
    for token in text.split(separator).filter(|t| !t.is_empty()) {
        let digits = token.strip_prefix("0x").unwrap_or(token);
        let bad = || {
            let shown: String = token.chars().take(12).collect();
            format!("cannot paste as hex: `{shown}` is not whole bytes")
        };
        if digits.is_empty() || digits.len() % 2 != 0 {
            return Err(bad());
        }
        for pair in digits.as_bytes().chunks(2) {
            let hex = |b: u8| (b as char).to_digit(16);
            let (Some(hi), Some(lo)) = (hex(pair[0]), hex(pair[1])) else {
                return Err(bad());
            };
            out.push((hi << 4 | lo) as u8);
        }
    }
    if out.is_empty() {
        return Err("there is nothing to paste".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format(&[0x7f, 0x45], CopyFormat::Hex), "7f 45");
        assert_eq!(format(&[0x7f, 0x45], CopyFormat::CArray), "{ 0x7f, 0x45 }");
        assert_eq!(format(b"hi\xff", CopyFormat::Text), "hi\u{fffd}");
    }

    #[test]
    fn parses_hex_styles() {
        for s in [
            "7f45",
            "7f 45",
            "0x7f, 0x45",
            "{ 0x7f, 0x45 }",
            "7F\n45\n",
            "{0x7f,0x45};",
        ] {
            assert_eq!(parse_paste(s, false), Ok(vec![0x7f, 0x45]), "{s}");
        }
        assert_eq!(parse_paste("hello", true), Ok(b"hello".to_vec()));
    }

    #[test]
    fn rejects_bad_hex() {
        for s in ["7f4", "hello", "", " ", "7f 4", "\u{e9}\u{e9}", "0x"] {
            assert!(parse_paste(s, false).is_err(), "{s}");
        }
    }

    #[test]
    fn round_trips() {
        let all: Vec<u8> = (0..=255).collect();
        for f in [CopyFormat::Hex, CopyFormat::CArray] {
            assert_eq!(parse_paste(&format(&all, f), false), Ok(all.clone()));
        }
    }
}
