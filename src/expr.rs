//! Offset expressions such as `0x100+4*2`, `-16`, `end` and `50%`.

pub struct ExprCtx {
    pub cursor: u64,
    pub len: u64,
}

const MAX_DEPTH: usize = 64;

/// Evaluates an offset. A leading `+` or `-` is relative to the cursor, and
/// results past the end land on the last byte.
pub fn eval(input: &str, ctx: &ExprCtx) -> Result<u64, String> {
    let value = evaluate(input, ctx.cursor, Some(ctx.len))?;
    if value < 0 {
        return Err("that is before the start of the file".into());
    }
    let last = ctx.len.saturating_sub(1);
    Ok(u64::try_from(value).unwrap_or(u64::MAX).min(last))
}

/// Evaluates an offset counted from the start, which may be past the end.
/// Without a length, as for a pipe, `end` and `%` are errors.
pub fn eval_unclamped(input: &str, len: Option<u64>) -> Result<u64, String> {
    let value = evaluate(input, 0, len)?;
    if value < 0 {
        return Err("that is before the start of the file".into());
    }
    Ok(u64::try_from(value).unwrap_or(u64::MAX))
}

/// Evaluates a signed amount such as a shift, in a file of `len` bytes. A
/// leading sign counts from zero and nothing is clamped.
pub fn eval_signed(input: &str, len: u64) -> Result<i64, String> {
    let value = evaluate(input, 0, Some(len))?;
    i64::try_from(value).map_err(|_| too_large())
}

fn evaluate(input: &str, cursor: u64, len: Option<u64>) -> Result<i128, String> {
    let mut p = Parser {
        rest: input.trim(),
        len,
        depth: 0,
    };
    let value = if p.rest.starts_with(['+', '-']) {
        p.sum(cursor.into())?
    } else {
        let first = p.product()?;
        p.sum(first)?
    };
    if !p.rest.is_empty() {
        return Err(format!("unexpected `{}`", p.rest));
    }
    Ok(value)
}

struct Parser<'a> {
    rest: &'a str,
    len: Option<u64>,
    depth: usize,
}

impl Parser<'_> {
    fn len(&self) -> Result<u64, String> {
        let unknown = "`end` and `%` cannot be used: the size is not known";
        self.len.ok_or_else(|| unknown.into())
    }

    fn eat(&mut self, c: char) -> bool {
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest.trim_start();
                true
            }
            None => false,
        }
    }

    fn sum(&mut self, mut acc: i128) -> Result<i128, String> {
        loop {
            let next = if self.eat('+') {
                acc.checked_add(self.product()?)
            } else if self.eat('-') {
                acc.checked_sub(self.product()?)
            } else {
                return Ok(acc);
            };
            acc = next.ok_or_else(too_large)?;
        }
    }

    fn product(&mut self) -> Result<i128, String> {
        let mut acc = self.atom()?;
        loop {
            let next = if self.eat('*') {
                acc.checked_mul(self.atom()?)
            } else if self.eat('/') {
                let by = self.atom()?;
                if by == 0 {
                    return Err("division by zero".into());
                }
                acc.checked_div(by)
            } else {
                return Ok(acc);
            };
            acc = next.ok_or_else(too_large)?;
        }
    }

    fn atom(&mut self) -> Result<i128, String> {
        if self.eat('(') {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err("too many nested parentheses".into());
            }
            let first = self.product()?;
            let value = self.sum(first)?;
            if !self.eat(')') {
                return Err("missing `)`".into());
            }
            self.depth -= 1;
            return Ok(value);
        }
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest.trim_start();
        if word == "end" {
            return Ok(self.len()?.saturating_sub(1).into());
        }
        let number = match word.strip_prefix("0x") {
            Some(hex) => i128::from_str_radix(hex, 16),
            None => word.parse(),
        };
        let number = number.map_err(|_| match word {
            "" => "expected an offset".to_string(),
            _ => format!("`{word}` is not an offset or a command"),
        })?;
        if self.eat('%') {
            let scaled = number.checked_mul(self.len()?.into());
            return scaled.map(|n| n / 100).ok_or_else(too_large);
        }
        Ok(number)
    }
}

fn too_large() -> String {
    "the result is too large".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Result<u64, String> {
        eval(
            s,
            &ExprCtx {
                cursor: 100,
                len: 1000,
            },
        )
    }

    #[test]
    fn evaluates() {
        for (s, want) in [
            ("0x10", 16),
            ("10", 10),
            ("+0x10", 116),
            ("-4", 96),
            ("end", 999),
            ("end-9", 990),
            ("50%", 500),
            ("0x100+4*2", 264),
            (" ( 1 + 2 ) * 3 ", 9),
            ("20-5-5", 10),
            ("100/8", 12),
            ("5000", 999),
        ] {
            assert_eq!(at(s), Ok(want), "{s}");
        }
        assert_eq!(eval("end", &ExprCtx { cursor: 0, len: 0 }), Ok(0));
    }

    #[test]
    fn unclamped_offsets_and_unknown_sizes() {
        assert_eq!(eval_unclamped("5000", Some(1000)), Ok(5000));
        assert_eq!(eval_unclamped("50%", Some(1000)), Ok(500));
        assert_eq!(eval_unclamped("0x10*2", None), Ok(32));
        for s in ["end", "50%", "end-4"] {
            let e = eval_unclamped(s, None).unwrap_err();
            assert!(e.contains("size is not known"), "{s}: {e}");
        }
        assert!(eval_unclamped("-1", Some(9)).is_err());
    }

    #[test]
    fn signed_expressions() {
        for (s, want) in [
            ("4", 4),
            ("+4", 4),
            ("-0x10", -16),
            ("2*8", 16),
            ("end", 999),
        ] {
            assert_eq!(eval_signed(s, 1000), Ok(want), "{s}");
        }
        for s in ["", "junk", "0x8000000000000000", "-0x8000000000000001"] {
            assert!(eval_signed(s, 1000).is_err(), "{s}");
        }
    }

    #[test]
    fn rejects() {
        assert!(eval("-1", &ExprCtx { cursor: 0, len: 9 }).is_err());
        let huge = "9".repeat(60);
        let product = ["0xffffffffffffffff"; 3].join("*");
        let deep = "(".repeat(100_000);
        for s in [
            "", "1/0", "junk", "1 2", "(1", "1+", "0x", "1)", &huge, &product, &deep,
        ] {
            assert!(at(s).is_err(), "{s:.20}");
        }
    }
}
