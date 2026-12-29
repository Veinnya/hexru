//! Expressions and types of a template: text to tree.

use super::{BinOp, Expr, Number, Step, Type};

const MAX_DEPTH: usize = 64;
/// Names are copied into every field found, so they are short.
pub(super) const MAX_NAME: usize = 64;

const RESERVED: [&str; 6] = ["here", "start", "index", "filesize", "find", "rfind"];

/// Operators from the loosest to the tightest.
const LEVELS: &[&[(&str, BinOp)]] = &[
    &[("||", BinOp::Or)],
    &[("&&", BinOp::And)],
    &[
        ("==", BinOp::Eq),
        ("!=", BinOp::Ne),
        ("<", BinOp::Lt),
        ("<=", BinOp::Le),
        (">", BinOp::Gt),
        (">=", BinOp::Ge),
    ],
    &[("|", BinOp::BitOr)],
    &[("&", BinOp::BitAnd)],
    &[("<<", BinOp::Shl), (">>", BinOp::Shr)],
    &[("+", BinOp::Add), ("-", BinOp::Sub)],
    &[("*", BinOp::Mul), ("/", BinOp::Div), ("%", BinOp::Rem)],
];
const COMPARISONS: usize = 2;

/// Longer symbols come before their prefixes.
const SYMBOLS: [&str; 24] = [
    "||", "&&", "==", "!=", "<=", ">=", "<<", ">>", "<", ">", "|", "&", "+", "-", "*", "/", "%",
    "!", "(", ")", "[", "]", ".", ",",
];

/// A name a field or group may have, reserved or not.
pub(super) fn is_word(text: &str) -> bool {
    !text.starts_with(|c: char| c.is_ascii_digit())
        && !text.is_empty()
        && text.chars().all(is_word_char)
}

pub(super) fn is_reserved(text: &str) -> bool {
    RESERVED.contains(&text)
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(super) fn parse_expr(text: &str) -> Result<Expr, String> {
    let mut parser = Parser {
        tokens: tokens(text)?,
        at: 0,
        nesting: 0,
    };
    let (expr, _) = parser.binary(0)?;
    match parser.tokens.get(parser.at) {
        None => Ok(expr),
        Some(token) => Err(format!("unexpected {token}")),
    }
}

pub(super) fn parse_type(text: &str) -> Result<Type, String> {
    let text = text.trim();
    let unknown = || format!("unknown type `{text}`");
    let (name, count) = match text.split_once('[') {
        Some((name, rest)) => {
            let count = rest.strip_suffix(']').ok_or_else(unknown)?;
            (name.trim_end(), Some(parse_expr(count)?))
        }
        None => (text, None),
    };
    let number = match name {
        "u8" => Number::U8,
        "u16" => Number::U16,
        "u24" => Number::U24,
        "u32" => Number::U32,
        "u64" => Number::U64,
        "i8" => Number::I8,
        "i16" => Number::I16,
        "i32" => Number::I32,
        "i64" => Number::I64,
        "f32" => Number::F32,
        "f64" => Number::F64,
        _ => {
            return match (name, count) {
                ("bytes", Some(n)) => Ok(Type::Bytes(n)),
                ("ascii", Some(n)) => Ok(Type::Ascii(n)),
                ("utf8", Some(n)) => Ok(Type::Utf8(n)),
                ("cstr", None) => Ok(Type::Cstr),
                _ => Err(unknown()),
            };
        }
    };
    Ok(match count {
        Some(n) => Type::Numbers(number, n),
        None => Type::Number(number),
    })
}

#[derive(Debug, PartialEq)]
enum Token {
    Int(i128),
    Text(Vec<u8>),
    Word(String),
    Symbol(&'static str),
}

impl std::fmt::Display for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Token::Int(n) => write!(f, "`{n}`"),
            Token::Text(_) => f.write_str("text"),
            Token::Word(w) => write!(f, "`{w}`"),
            Token::Symbol(s) => write!(f, "`{s}`"),
        }
    }
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        if c == '\'' || c == '"' {
            let (bytes, after) = quoted(&rest[1..], c)?;
            tokens.push(Token::Text(bytes));
            rest = after;
        } else if is_word_char(c) {
            let end = rest.find(|c| !is_word_char(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            tokens.push(if c.is_ascii_digit() {
                Token::Int(number(word)?)
            } else if word.len() > MAX_NAME {
                return Err(format!("a name is longer than {MAX_NAME} characters"));
            } else {
                Token::Word(word.into())
            });
            rest = after;
        } else {
            let symbol = SYMBOLS.into_iter().find(|s| rest.starts_with(s));
            let symbol = symbol.ok_or_else(|| format!("unexpected `{c}`"))?;
            tokens.push(Token::Symbol(symbol));
            rest = &rest[symbol.len()..];
        }
        rest = rest.trim_start();
    }
    Ok(tokens)
}

fn number(word: &str) -> Result<i128, String> {
    let parsed = match word.strip_prefix("0x") {
        Some(hex) => i128::from_str_radix(hex, 16),
        None => word.parse(),
    };
    parsed.map_err(|_| format!("`{word}` is not a number"))
}

/// The bytes of a text up to its closing quote, and what follows it.
fn quoted(text: &str, quote: char) -> Result<(Vec<u8>, &str), String> {
    let open = || "the text is not closed".to_string();
    let mut bytes = Vec::new();
    let mut chars = text.chars();
    loop {
        match chars.next().ok_or_else(open)? {
            c if c == quote => return Ok((bytes, chars.as_str())),
            '\\' => bytes.push(escape(&mut chars)?),
            c => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
}

fn escape(chars: &mut std::str::Chars) -> Result<u8, String> {
    Ok(match chars.next() {
        Some(c @ ('\\' | '\'' | '"')) => c as u8,
        Some('n') => b'\n',
        Some('r') => b'\r',
        Some('t') => b'\t',
        Some('0') => 0,
        Some('x') => {
            let mut digit = || chars.next().and_then(|c| c.to_digit(16));
            match (digit(), digit()) {
                (Some(high), Some(low)) => (high * 16 + low) as u8,
                _ => return Err("the escape `\\x` needs two hex digits".into()),
            }
        }
        Some(c) => return Err(format!("unknown escape `\\{c}`")),
        None => return Err("the text is not closed".into()),
    })
}

/// A subtree and its height, which is limited so that walking it is safe.
type Node = (Expr, usize);

fn too_deep() -> String {
    "the expression is too long or too deeply nested".into()
}

/// The height of a tree over subtrees of at most height `below`.
fn above(below: usize) -> Result<usize, String> {
    if below >= MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(below + 1)
}

fn node(expr: Expr, below: usize) -> Result<Node, String> {
    Ok((expr, above(below)?))
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    /// How many brackets and unary operators surround the current token.
    nesting: usize,
}

impl Parser {
    fn eat(&mut self, symbol: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Symbol(s)) if *s == symbol);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, symbol: &str) -> Result<(), String> {
        if self.eat(symbol) {
            Ok(())
        } else {
            Err(format!("missing `{symbol}`"))
        }
    }

    fn operator(&mut self, level: usize) -> Option<BinOp> {
        let ops = LEVELS.get(level)?;
        ops.iter().find(|(s, _)| self.eat(s)).map(|(_, op)| *op)
    }

    fn binary(&mut self, level: usize) -> Result<Node, String> {
        if level == LEVELS.len() {
            return self.unary();
        }
        let (mut expr, mut height) = self.binary(level + 1)?;
        while let Some(op) = self.operator(level) {
            let (right, other) = self.binary(level + 1)?;
            let both = Expr::Binary(op, Box::new(expr), Box::new(right));
            (expr, height) = node(both, height.max(other))?;
            if level == COMPARISONS {
                if self.operator(level).is_some() {
                    return Err("comparisons cannot be chained".into());
                }
                break;
            }
        }
        Ok((expr, height))
    }

    /// Runs `parse` one level of nesting further in.
    fn nested(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<Node, String>,
    ) -> Result<Node, String> {
        if self.nesting == MAX_DEPTH {
            return Err(too_deep());
        }
        self.nesting += 1;
        let result = parse(self);
        self.nesting -= 1;
        result
    }

    fn unary(&mut self) -> Result<Node, String> {
        let wrap: fn(Box<Expr>) -> Expr = if self.eat("!") {
            Expr::Not
        } else if self.eat("-") {
            Expr::Neg
        } else {
            return self.atom();
        };
        let (inner, height) = self.nested(Self::unary)?;
        node(wrap(Box::new(inner)), height)
    }

    fn atom(&mut self) -> Result<Node, String> {
        if self.eat("(") {
            let inner = self.nested(|p| p.binary(0))?;
            self.expect(")")?;
            return Ok(inner);
        }
        let token = self.tokens.get_mut(self.at);
        let expr = match token {
            Some(Token::Int(n)) => Expr::Int(*n),
            Some(Token::Text(bytes)) => Expr::Text(std::mem::take(bytes)),
            Some(Token::Word(word)) => {
                let word = std::mem::take(word);
                self.at += 1;
                return self.word(word);
            }
            Some(token) => return Err(format!("expected a value, not {token}")),
            None => return Err("expected a value".into()),
        };
        self.at += 1;
        Ok((expr, 0))
    }

    fn word(&mut self, word: String) -> Result<Node, String> {
        let expr = match word.as_str() {
            "here" => Expr::Here,
            "start" => Expr::Start,
            "index" => Expr::Index,
            "filesize" => Expr::FileSize,
            "find" => return self.find(false),
            "rfind" => return self.find(true),
            _ => return self.path(word),
        };
        Ok((expr, 0))
    }

    fn find(&mut self, backward: bool) -> Result<Node, String> {
        self.expect("(")?;
        let (text, first) = self.nested(|p| p.binary(0))?;
        self.expect(",")?;
        let (limit, second) = self.nested(|p| p.binary(0))?;
        self.expect(")")?;
        let find = Expr::Find {
            text: Box::new(text),
            limit: Box::new(limit),
            backward,
        };
        node(find, first.max(second))
    }

    fn path(&mut self, first: String) -> Result<Node, String> {
        let mut steps = vec![Step::Name(first)];
        let mut height = 0;
        loop {
            if self.eat(".") {
                match self.tokens.get_mut(self.at) {
                    Some(Token::Word(w)) if !is_reserved(w) => {
                        steps.push(Step::Name(std::mem::take(w)));
                    }
                    _ => return Err("expected a field name after `.`".into()),
                }
                self.at += 1;
            } else if self.eat("[") {
                let (index, inner) = self.nested(|p| p.binary(0))?;
                self.expect("]")?;
                height = height.max(above(inner)?);
                steps.push(Step::Index(index));
            } else {
                return Ok((Expr::Path(steps), height));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn int(n: i128) -> Expr {
        Expr::Int(n)
    }
    fn name(n: &str) -> Expr {
        Expr::Path(vec![Step::Name(n.into())])
    }
    fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
        Expr::Binary(op, Box::new(a), Box::new(b))
    }
    fn not(a: Expr) -> Expr {
        Expr::Not(Box::new(a))
    }
    fn neg(a: Expr) -> Expr {
        Expr::Neg(Box::new(a))
    }
    fn expr(s: &str) -> Expr {
        parse_expr(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn parses_values_and_names() {
        let step = |n: &str| Step::Name(n.into());
        for (s, want) in [
            ("42", int(42)),
            (" 0x1F ", int(31)),
            ("'IEND'", Expr::Text(b"IEND".to_vec())),
            (r#""a'b""#, Expr::Text(b"a'b".to_vec())),
            (
                r#"'PK\x03\x04\xff'"#,
                Expr::Text(b"PK\x03\x04\xff".to_vec()),
            ),
            (r#""\\\'\"\n\r\t\0""#, Expr::Text(b"\\'\"\n\r\t\0".to_vec())),
            ("'é'", Expr::Text("é".as_bytes().to_vec())),
            ("length", name("length")),
            ("_a1", name("_a1")),
            (
                "header.size",
                Expr::Path(vec![step("header"), step("size")]),
            ),
            (
                "sections[index - 1].offset",
                Expr::Path(vec![
                    step("sections"),
                    Step::Index(bin(BinOp::Sub, Expr::Index, int(1))),
                    step("offset"),
                ]),
            ),
            ("here", Expr::Here),
            ("start", Expr::Start),
            ("index", Expr::Index),
            ("filesize", Expr::FileSize),
            (
                "find('a', 16)",
                Expr::Find {
                    text: Box::new(Expr::Text(b"a".to_vec())),
                    limit: Box::new(int(16)),
                    backward: false,
                },
            ),
            (
                "rfind(sig, 2 * 8)",
                Expr::Find {
                    text: Box::new(name("sig")),
                    limit: Box::new(bin(BinOp::Mul, int(2), int(8))),
                    backward: true,
                },
            ),
        ] {
            assert_eq!(expr(s), want, "{s}");
        }
    }

    #[test]
    fn operators_bind_as_documented() {
        use BinOp::*;
        let (a, b, c) = (|| name("a"), || name("b"), || name("c"));
        for (s, want) in [
            ("1 + 2 * 3", bin(Add, int(1), bin(Mul, int(2), int(3)))),
            ("a & 1 == 0", bin(Eq, bin(BitAnd, a(), int(1)), int(0))),
            ("!a && b || c", bin(Or, bin(And, not(a()), b()), c())),
            ("a || b && c", bin(Or, a(), bin(And, b(), c()))),
            ("1 << 2 + 1", bin(Shl, int(1), bin(Add, int(2), int(1)))),
            ("-1 + 2", bin(Add, neg(int(1)), int(2))),
            ("a | b & c", bin(BitOr, a(), bin(BitAnd, b(), c()))),
            ("a & b >> c", bin(BitAnd, a(), bin(Shr, b(), c()))),
            ("a == b | c", bin(Eq, a(), bin(BitOr, b(), c()))),
            ("a < b && c", bin(And, bin(Lt, a(), b()), c())),
            ("(1 + 2) * 3", bin(Mul, bin(Add, int(1), int(2)), int(3))),
            ("1 - 2 - 3", bin(Sub, bin(Sub, int(1), int(2)), int(3))),
            ("a % b / c", bin(Div, bin(Rem, a(), b()), c())),
            ("!!-a", not(not(neg(a())))),
            ("a != b", bin(Ne, a(), b())),
            ("a <= b", bin(Le, a(), b())),
            ("a > b", bin(Gt, a(), b())),
            ("a >= b", bin(Ge, a(), b())),
        ] {
            assert_eq!(expr(s), want, "{s}");
        }
        for s in ["a < b < c", "a == b != c"] {
            let e = parse_expr(s).unwrap_err();
            assert!(e.contains("compar"), "{s}: {e}");
        }
    }

    #[test]
    fn refuses_bad_expressions() {
        let huge = "9".repeat(60);
        for (s, part) in [
            ("", "expected"),
            ("1 +", "expected"),
            ("(1", "`)`"),
            ("1)", "unexpected"),
            ("1 2", "unexpected"),
            ("a..b", "name"),
            ("a.here", "name"),
            ("a[1", "`]`"),
            ("here.x", "unexpected"),
            ("find('a')", "`,`"),
            ("find", "`(`"),
            ("'abc", "not closed"),
            (r#"'a\"#, "not closed"),
            (r#"'\q'"#, "escape"),
            (r#"'\x4'"#, "escape"),
            (r#"'\x+4'"#, "escape"),
            (&huge, "number"),
            ("0x", "number"),
            ("12ab", "number"),
            ("a = 1", "`=`"),
            ("é", "`é`"),
        ] {
            let e = parse_expr(s).unwrap_err();
            assert!(e.contains(part), "{s}: {e}");
        }
    }

    #[test]
    fn parses_types() {
        use Number::*;
        for (s, n) in [
            ("u8", U8),
            ("u16", U16),
            ("u24", U24),
            ("u32", U32),
            ("u64", U64),
            ("i8", I8),
            ("i16", I16),
            ("i32", I32),
            ("i64", I64),
            ("f32", F32),
            ("f64", F64),
        ] {
            assert_eq!(parse_type(s), Ok(Type::Number(n)), "{s}");
        }
        let four = || int(4);
        for (s, want) in [
            ("u16[4]", Type::Numbers(U16, four())),
            ("bytes[4]", Type::Bytes(four())),
            ("ascii[4]", Type::Ascii(four())),
            (
                "utf8[n[0] + 1]",
                Type::Utf8(bin(
                    BinOp::Add,
                    Expr::Path(vec![Step::Name("n".into()), Step::Index(int(0))]),
                    int(1),
                )),
            ),
            ("cstr", Type::Cstr),
        ] {
            assert_eq!(parse_type(s), Ok(want), "{s}");
        }
        for s in [
            "", "u12", "bytes", "cstr[1]", "u8[", "u8[]", "u8[1]x", "word[2]",
        ] {
            assert!(parse_type(s).is_err(), "{s}");
        }
    }

    #[test]
    fn deep_nesting_is_refused() {
        let n = 100_000;
        for s in [
            "(".repeat(n),
            "!".repeat(n) + "1",
            "-".repeat(n) + "1",
            "a[".repeat(n),
            "find(".repeat(n),
            "1".to_string() + &"+1".repeat(n),
        ] {
            let e = parse_expr(&s).unwrap_err();
            assert!(e.contains("too long or too deeply nested"), "{s:.20}: {e}");
        }
        let fits = "(".repeat(64) + "1" + &")".repeat(64);
        assert_eq!(expr(&fits), int(1));
        assert!(parse_expr(&format!("({fits})")).is_err());
        assert!(parse_expr(&("!".repeat(64) + "1")).is_ok());
        assert!(parse_expr(&("!".repeat(65) + "1")).is_err());
        assert!(parse_expr(&("1".to_string() + &"+1".repeat(64))).is_ok());
        assert!(parse_expr(&("1".to_string() + &"+1".repeat(65))).is_err());
        // Index steps of a path are side by side, not inside one another.
        assert!(parse_expr(&("a".to_string() + &"[0]".repeat(100))).is_ok());
        assert!(parse_expr(&("a".to_string() + &"[-1]".repeat(100))).is_ok());
    }

    fn token() -> impl Strategy<Value = &'static str> {
        proptest::sample::select(vec![
            "1", "0x", "a", "here", "find", "rfind", "'", "\"", "\\", "x4", "(", ")", "[", "]",
            ",", ".", "+", "-", "*", "/", "%", "<<", ">>", "&", "|", "==", "!=", "<", "<=", ">",
            ">=", "&&", "||", "!", "=", " ", "é",
        ])
    }

    proptest! {
        #[test]
        fn never_panics_on_tokens(tokens in proptest::collection::vec(token(), 0..300)) {
            let s = tokens.concat();
            let _ = parse_expr(&s);
            let _ = parse_type(&s);
            let _ = parse_type(&format!("u8[{s}]"));
        }

        #[test]
        fn never_panics_on_any_text(s in any::<String>()) {
            let _ = parse_expr(&s);
            let _ = parse_type(&s);
        }
    }
}
