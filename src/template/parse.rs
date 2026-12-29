//! TOML to `Template`.

use super::expr::{MAX_NAME, is_reserved, is_word, parse_expr, parse_type};
use super::{Entry, Expr, Group, Kind, Match, Mistake, Repeat, Template, Type};
use crate::config::theme::{Lines, Problem};
use crate::inspect::Endian;
use std::collections::BTreeMap;
use std::ops::Range;
use toml::Spanned;
use toml::de::{DeInteger, DeTable, DeValue};

const MAX_GROUP_DEPTH: usize = 32;

const FIELD: &[&str] = &["name", "type", "hex", "values", "if", "at"];
const GROUP: &[&str] = &[
    "name", "fields", "if", "at", "repeat", "until", "size", "endian", "show",
];
const BUNDLE: &[&str] = &["fields", "if", "at"];
const SKIP: &[&str] = &["skip", "if"];
const ENDIAN: &[&str] = &["endian", "if"];

type Value<'a> = Spanned<DeValue<'a>>;

impl Template {
    /// Reads a template, or finds every mistake in it, in line order.
    pub fn parse(text: &str) -> Result<Template, Vec<Mistake>> {
        let lines = Lines::new(text);
        let mistake = |p: Problem| Mistake {
            line: lines.of(p.span.start),
            text: p.text,
        };
        let root = DeTable::parse(text).map_err(|e| {
            vec![mistake(Problem {
                span: e.span().unwrap_or(0..0),
                text: e.message().to_string(),
            })]
        })?;
        let mut reader = Reader {
            lines: &lines,
            problems: Vec::new(),
            depth: 0,
        };
        let template = reader.root(root.get_ref());
        if reader.problems.is_empty() {
            return Ok(template);
        }
        // Tables do not keep the order of their keys.
        reader.problems.sort_by_key(|p| p.span.start);
        Err(reader.problems.into_iter().map(mistake).collect())
    }
}

struct Reader<'l> {
    lines: &'l Lines,
    problems: Vec<Problem>,
    /// How many groups surround the entry being read.
    depth: usize,
}

impl Reader<'_> {
    fn problem(&mut self, span: Range<usize>, text: impl Into<String>) {
        let text = text.into();
        self.problems.push(Problem { span, text });
    }

    fn keys(&mut self, table: &DeTable, known: &[&str], what: &str) {
        for (key, _) in table {
            let name = key.get_ref().as_ref();
            if known.contains(&name) {
                continue;
            }
            let elsewhere = [FIELD, GROUP, SKIP].iter().any(|k| k.contains(&name));
            let text = if elsewhere && !what.is_empty() {
                format!("`{name}` does not belong to {what}")
            } else {
                format!("unknown key `{name}`")
            };
            self.problem(key.span(), text);
        }
    }

    fn root(&mut self, root: &DeTable) -> Template {
        self.keys(root, &["match", "endian", "fields"], "");
        let matches = root.get("match").map(|v| self.matches(v));
        let endian = root.get("endian").and_then(|v| self.endian(v));
        let body = root.get("fields").map(|v| self.entries(v));
        // A file caught empty or half saved must not replace a good one. Said
        // only if nothing else is wrong, which would be the better clue.
        if body.is_none() && self.problems.is_empty() {
            self.problem(0..0, "`fields` is missing");
        }
        Template {
            matches: matches.unwrap_or_default(),
            endian: endian.unwrap_or_default(),
            body: body.unwrap_or_default(),
        }
    }

    /// The tables of an array, reporting whatever is not one.
    fn tables<T>(
        &mut self,
        name: &str,
        value: &Value,
        mut read: impl FnMut(&mut Self, &DeTable, Range<usize>) -> Option<T>,
    ) -> Vec<T> {
        let Some(array) = value.get_ref().as_array() else {
            self.problem(value.span(), format!("{name} must be a list"));
            return Vec::new();
        };
        let mut items = Vec::new();
        for item in array.iter() {
            match item.get_ref().as_table() {
                Some(table) => items.extend(read(self, table, item.span())),
                None => self.problem(item.span(), format!("{name} must hold tables")),
            }
        }
        items
    }

    fn matches(&mut self, value: &Value) -> Vec<Match> {
        self.tables("match", value, |reader, table, span| {
            reader.keys(table, &["at", "bytes"], "");
            let offset = match table.get("at") {
                Some(at) => reader.offset(at),
                None => Some(0),
            };
            let Some(value) = table.get("bytes") else {
                reader.problem(span, "a match needs `bytes`");
                return None;
            };
            let bytes = value.get_ref().as_str().and_then(masked_bytes);
            if bytes.is_none() {
                let want = "bytes: expected pairs of hex digits or `?`";
                reader.problem(value.span(), want);
            }
            Some(Match {
                offset: offset?,
                bytes: bytes?,
            })
        })
    }

    fn offset(&mut self, value: &Value) -> Option<u64> {
        let n = value.get_ref().as_integer().and_then(integer);
        let offset = n.and_then(|n| u64::try_from(n).ok());
        if offset.is_none() {
            self.problem(value.span(), "at: expected an offset from 0");
        }
        offset
    }

    fn entries(&mut self, value: &Value) -> Vec<Entry> {
        self.tables("fields", value, Self::entry)
    }

    fn entry(&mut self, table: &DeTable, span: Range<usize>) -> Option<Entry> {
        let kinds: Vec<_> = ["type", "fields", "skip"]
            .into_iter()
            .filter(|k| table.contains_key(*k))
            .collect();
        let cond = self.optional(table, "if");
        // Where `at` does not belong, `keys` says so as well.
        let at = self.optional(table, "at");
        let kind = match kinds[..] {
            [one, other, ..] => {
                self.keys(table, &[FIELD, GROUP, SKIP].concat(), "");
                self.problem(
                    span,
                    format!("an entry cannot have both `{one}` and `{other}`"),
                );
                self.check_kinds(table);
                return None;
            }
            ["type"] => self.field(table, span.clone()),
            ["fields"] if table.contains_key("name") => self.group(table, span.clone()),
            ["fields"] => {
                self.keys(table, BUNDLE, "a group without a name");
                table.get("fields").map(|v| Kind::Bundle(self.entries(v)))
            }
            ["skip"] => {
                self.keys(table, SKIP, "a move");
                self.optional(table, "skip").map(Kind::Skip)
            }
            _ if table.contains_key("endian") => {
                self.keys(table, ENDIAN, "a byte order");
                let endian = table.get("endian").and_then(|v| self.endian(v));
                endian.map(Kind::Endian)
            }
            _ => {
                self.keys(table, &[FIELD, GROUP, SKIP].concat(), "");
                let want = "an entry needs `type`, `fields`, `skip` or `endian`";
                self.problem(span, want);
                self.check_kinds(table);
                return None;
            }
        };
        Some(Entry {
            line: self.lines.of(span.start),
            cond,
            at,
            kind: kind?,
        })
    }

    /// Reads the values of a confused entry, for the mistakes they have
    /// whichever kind was meant.
    fn check_kinds(&mut self, table: &DeTable) {
        for (key, value) in table {
            match key.get_ref().as_ref() {
                "name" => drop(self.spelled(value)),
                "type" => drop(self.ty(value)),
                "fields" => drop(self.entries(value)),
                "skip" | "size" | "show" | "until" => drop(self.expr(key.get_ref(), value)),
                "repeat" => drop(self.times(value)),
                "endian" => drop(self.endian(value)),
                "hex" => drop(self.hex(value)),
                "values" => drop(self.values(value)),
                _ => {}
            }
        }
    }

    fn ty(&mut self, value: &Value) -> Option<Type> {
        let parsed = match value.get_ref().as_str() {
            Some(text) => parse_type(text),
            None => Err("expected a type in quotes".into()),
        };
        parsed
            .map_err(|e| self.problem(value.span(), format!("type: {e}")))
            .ok()
    }

    fn field(&mut self, table: &DeTable, span: Range<usize>) -> Option<Kind> {
        self.keys(table, FIELD, "a field");
        let name = self.name(table, span);
        let ty = table.get("type").and_then(|v| self.ty(v));
        let numeric = matches!(ty, None | Some(Type::Number(_) | Type::Numbers(..)));
        for key in ["hex", "values"] {
            if let Some(value) = table.get(key)
                && !numeric
            {
                self.problem(value.span(), format!("{key}: only numbers have it"));
            }
        }
        let hex = table.get("hex").and_then(|v| self.hex(v));
        let values = table.get("values").map(|v| self.values(v));
        Some(Kind::Field {
            name: name?,
            ty: ty?,
            hex: hex.unwrap_or_default(),
            values: values.unwrap_or_default(),
        })
    }

    fn hex(&mut self, value: &Value) -> Option<bool> {
        let hex = value.get_ref().as_bool();
        if hex.is_none() {
            self.problem(value.span(), "hex: expected true or false");
        }
        hex
    }

    fn values(&mut self, value: &Value) -> Vec<(i128, String)> {
        let Some(table) = value.get_ref().as_table() else {
            self.problem(value.span(), "values must be a table");
            return Vec::new();
        };
        // In the order written, so that the second of two is the one reported.
        let mut pairs: Vec<_> = table.iter().collect();
        pairs.sort_by_key(|(key, _)| key.span().start);
        let mut values = BTreeMap::new();
        for (key, value) in pairs {
            let Some(number) = signed(key.get_ref()) else {
                let text = format!("values: `{}` is not a number", key.get_ref());
                self.problem(key.span(), text);
                continue;
            };
            let Some(name) = value.get_ref().as_str() else {
                self.problem(value.span(), "values: a name must be a string");
                continue;
            };
            if values.insert(number, name.to_string()).is_some() {
                self.problem(key.span(), format!("values: {number} is named twice"));
            }
        }
        values.into_iter().collect()
    }

    fn group(&mut self, table: &DeTable, span: Range<usize>) -> Option<Kind> {
        self.keys(table, GROUP, "a group");
        let name = self.name(table, span.clone());
        let repeat = self.repeat(table);
        let size = self.optional(table, "size");
        let endian = table.get("endian").and_then(|v| self.endian(v));
        let show = self.optional(table, "show");
        if self.depth == MAX_GROUP_DEPTH {
            self.problem(span, "groups are nested too deeply");
            return None;
        }
        self.depth += 1;
        let body = table.get("fields").map(|v| self.entries(v));
        self.depth -= 1;
        Some(Kind::Group(Group {
            name: name?,
            repeat,
            size,
            endian,
            show,
            body: body?,
        }))
    }

    fn repeat(&mut self, table: &DeTable) -> Repeat {
        let until = self.optional(table, "until");
        let to_end = |until| Repeat::ToEnd { until };
        let repeat = match table.get("repeat") {
            None if table.contains_key("until") => return to_end(until),
            None => return Repeat::Once,
            Some(value) => value,
        };
        match self.times(repeat) {
            Repeat::ToEnd { .. } => to_end(until),
            times => {
                if let Some(until) = table.get("until")
                    && !repeat.get_ref().is_bool()
                {
                    let text = "until: cannot be used with a number of repeats";
                    self.problem(until.span(), text);
                }
                times
            }
        }
    }

    /// What `repeat` says by itself.
    fn times(&mut self, value: &Value) -> Repeat {
        match value.get_ref() {
            DeValue::Boolean(true) => Repeat::ToEnd { until: None },
            DeValue::Boolean(false) => {
                let want = "repeat: expected true, a number or an expression";
                self.problem(value.span(), want);
                Repeat::Once
            }
            _ => {
                let times = self.expr("repeat", value);
                times.map_or(Repeat::Once, Repeat::Times)
            }
        }
    }

    fn name(&mut self, table: &DeTable, span: Range<usize>) -> Option<String> {
        let Some(value) = table.get("name") else {
            self.problem(span, "a field needs a `name`");
            return None;
        };
        self.spelled(value)
    }

    fn spelled(&mut self, value: &Value) -> Option<String> {
        let text = match value.get_ref().as_str() {
            // Before the others, which repeat the name.
            Some(name) if name.chars().count() > MAX_NAME => {
                format!("name: longer than {MAX_NAME} characters")
            }
            Some(name) if is_reserved(name) => format!("name: `{name}` is reserved"),
            Some(name) if is_word(name) => return Some(name.into()),
            Some(name) => {
                format!("name: `{name}` must be letters, digits and `_`, not starting with a digit")
            }
            None => "name: expected a string".into(),
        };
        self.problem(value.span(), text);
        None
    }

    fn endian(&mut self, value: &Value) -> Option<Endian> {
        match value.get_ref().as_str() {
            Some("little") => Some(Endian::Little),
            Some("big") => Some(Endian::Big),
            _ => {
                let want = "endian: expected \"little\" or \"big\"";
                self.problem(value.span(), want);
                None
            }
        }
    }

    fn optional(&mut self, table: &DeTable, key: &str) -> Option<Expr> {
        table.get(key).and_then(|v| self.expr(key, v))
    }

    fn expr(&mut self, key: &str, value: &Value) -> Option<Expr> {
        let parsed = match value.get_ref() {
            DeValue::Integer(n) => integer(n)
                .map(Expr::Int)
                .ok_or_else(|| "the number is too large".into()),
            DeValue::String(text) => parse_expr(text),
            _ => Err("expected a number or an expression in quotes".into()),
        };
        parsed
            .map_err(|e| self.problem(value.span(), format!("{key}: {e}")))
            .ok()
    }
}

fn integer(n: &DeInteger) -> Option<i128> {
    i128::from_str_radix(&n.as_str().replace('_', ""), n.radix()).ok()
}

/// A key of `values`: a decimal or `0x` number, perhaps negative.
fn signed(key: &str) -> Option<i128> {
    let (sign, rest) = match key.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", key),
    };
    let (radix, digits) = match rest.strip_prefix("0x") {
        Some(digits) => (16, digits),
        None => (10, rest),
    };
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    i128::from_str_radix(&format!("{sign}{digits}"), radix).ok()
}

/// Bytes such as `7f 4? ??` as values and masks.
fn masked_bytes(text: &str) -> Option<Vec<(u8, u8)>> {
    let nibble = |c: char| match c {
        '?' => Some((0, 0)),
        _ => c.to_digit(16).map(|d| (d as u8, 0xf)),
    };
    let mut bytes = Vec::new();
    for token in text.split_whitespace() {
        let mut digits = token.chars();
        while let Some(high) = digits.next() {
            let (high, low) = (nibble(high)?, nibble(digits.next()?)?);
            bytes.push((high.0 << 4 | low.0, high.1 << 4 | low.1));
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::template::Number;
    use proptest::prelude::*;

    const EXAMPLE: &str = r#"match = [{ at = 0, bytes = "89 50 4e 47 0d 0a 1a 0a" }]
endian = "big"

[[fields]]
name = "signature"
type = "bytes[8]"

[[fields]]
name = "chunks"
until = 'type == "IEND"'
show = "type"
fields = [
  { name = "length", type = "u32" },
  { name = "type", type = "ascii[4]" },
  { if = 'type == "IHDR"', fields = [
    { name = "width", type = "u32" },
    { name = "height", type = "u32" },
    { name = "depth", type = "u8" },
    { name = "colour", type = "u8", values = { 0 = "grey", 2 = "RGB", 3 = "palette", 6 = "RGBA" } },
    { skip = "length - 10" },
  ] },
  { name = "data", type = "bytes[length]", if = 'type != "IHDR"' },
  { name = "crc", type = "u32", hex = true },
]
"#;

    fn template(text: &str) -> Template {
        Template::parse(text).unwrap_or_else(|m| panic!("{text}: {m:?}"))
    }

    #[test]
    fn fields_must_be_given() {
        for text in ["", "# half saved", "endian = 'big'"] {
            let found = mistakes(text);
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert_eq!((found[0].line, &*found[0].text), (1, "`fields` is missing"));
        }
        assert!(Template::parse("fields = []").is_ok());
    }

    fn mistakes(text: &str) -> Vec<Mistake> {
        match Template::parse(text) {
            Ok(t) => panic!("{text:.200}: {t:?}"),
            Err(m) => m,
        }
    }

    fn e(text: &str) -> Expr {
        parse_expr(text).unwrap()
    }

    fn entry(line: u32, kind: Kind) -> Entry {
        Entry {
            line,
            cond: None,
            at: None,
            kind,
        }
    }

    fn field(name: &str, ty: Type) -> Kind {
        Kind::Field {
            name: name.into(),
            ty,
            hex: false,
            values: Vec::new(),
        }
    }

    fn group(name: &str, body: Vec<Entry>) -> Group {
        Group {
            name: name.into(),
            repeat: Repeat::Once,
            size: None,
            endian: None,
            show: None,
            body,
        }
    }

    fn one(text: &str) -> Entry {
        let mut t = template(&format!("fields = [{text}]"));
        assert_eq!(t.body.len(), 1, "{text}");
        t.body.remove(0)
    }

    #[test]
    fn parses_the_example_of_the_design() {
        let t = template(EXAMPLE);
        let signature = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        assert_eq!(
            t.matches,
            [Match {
                offset: 0,
                bytes: signature.map(|b| (b, 0xff)).to_vec(),
            }]
        );
        assert_eq!(t.endian, Endian::Big);
        assert_eq!(t.body.len(), 2);
        assert_eq!(t.body[0].line, 4);
        assert_eq!(t.body[0].kind, field("signature", Type::Bytes(e("8"))));
        assert_eq!(t.body[1].line, 8);
        let Kind::Group(chunks) = &t.body[1].kind else {
            panic!("{:?}", t.body[1]);
        };
        assert_eq!(chunks.name, "chunks");
        assert_eq!(
            chunks.repeat,
            Repeat::ToEnd {
                until: Some(e("type == 'IEND'"))
            }
        );
        assert_eq!(chunks.show, Some(e("type")));
        assert_eq!(chunks.body.len(), 5);
        assert_eq!(chunks.body[0].line, 13);
        let Kind::Bundle(header) = &chunks.body[2].kind else {
            panic!("{:?}", chunks.body[2]);
        };
        assert_eq!(chunks.body[2].cond, Some(e("type == 'IHDR'")));
        let Kind::Field { values, .. } = &header[3].kind else {
            panic!("{:?}", header[3]);
        };
        let names = [(0, "grey"), (2, "RGB"), (3, "palette"), (6, "RGBA")];
        assert_eq!(values, &names.map(|(n, s)| (n, s.to_string())));
        assert_eq!(header[4].kind, Kind::Skip(e("length - 10")));
    }

    #[test]
    fn parses_every_entry() {
        let u8 = || Type::Number(Number::U8);
        assert_eq!(
            one("{ name = 'a', type = 'u8' }"),
            entry(1, field("a", u8()))
        );
        assert_eq!(
            one("{ name = 'a', type = 'u8', hex = true, values = { 0x06 = 'six', -1 = 'none' } }"),
            entry(
                1,
                Kind::Field {
                    name: "a".into(),
                    ty: u8(),
                    hex: true,
                    values: vec![(-1, "none".into()), (6, "six".into())],
                }
            )
        );
        assert_eq!(
            one("{ name = 'a', type = 'u8', if = 'x == 1', at = 0x10 }"),
            Entry {
                line: 1,
                cond: Some(e("x == 1")),
                at: Some(Expr::Int(16)),
                kind: field("a", u8()),
            }
        );
        assert_eq!(
            one("{ name = 'a', type = 'u8', if = 0, at = 'here + 1' }"),
            Entry {
                line: 1,
                cond: Some(Expr::Int(0)),
                at: Some(e("here + 1")),
                kind: field("a", u8()),
            }
        );
        assert_eq!(
            one("{ name = 'g', fields = [] }"),
            entry(1, Kind::Group(group("g", vec![])))
        );
        assert_eq!(
            one(
                "{ name = 'g', fields = [], repeat = 3, size = 'n', endian = 'big', show = \"'x'\" }"
            ),
            entry(
                1,
                Kind::Group(Group {
                    repeat: Repeat::Times(Expr::Int(3)),
                    size: Some(e("n")),
                    endian: Some(Endian::Big),
                    show: Some(Expr::Text(b"x".to_vec())),
                    ..group("g", vec![])
                })
            )
        );
        let repeated = |keys: &str| {
            let entry = one(&format!("{{ name = 'g', fields = [], {keys} }}"));
            let Kind::Group(g) = entry.kind else {
                panic!("{keys}");
            };
            g.repeat
        };
        assert_eq!(repeated("repeat = 'n * 2'"), Repeat::Times(e("n * 2")));
        assert_eq!(repeated("repeat = true"), Repeat::ToEnd { until: None });
        let until = Repeat::ToEnd {
            until: Some(e("index == 2")),
        };
        assert_eq!(repeated("until = 'index == 2'"), until);
        assert_eq!(repeated("repeat = true, until = 'index == 2'"), until);
        assert_eq!(
            one("{ fields = [], at = 4 }"),
            Entry {
                line: 1,
                cond: None,
                at: Some(Expr::Int(4)),
                kind: Kind::Bundle(vec![]),
            }
        );
        assert_eq!(one("{ skip = 2 }"), entry(1, Kind::Skip(Expr::Int(2))));
        assert_eq!(
            one("{ endian = 'little' }"),
            entry(1, Kind::Endian(Endian::Little))
        );
    }

    #[test]
    fn parses_the_top_level() {
        let t = template("fields = []");
        assert!(t.matches.is_empty() && t.body.is_empty());
        assert_eq!(t.endian, Endian::Little);
        let t = template(
            "match = [{ bytes = '4? ?A ??ff' }, { at = 0x101, bytes = '75' }]\nfields = []",
        );
        let first = vec![(0x40, 0xf0), (0x0a, 0x0f), (0, 0), (0xff, 0xff)];
        assert_eq!(
            t.matches,
            [
                Match {
                    offset: 0,
                    bytes: first,
                },
                Match {
                    offset: 257,
                    bytes: vec![(0x75, 0xff)],
                },
            ]
        );
    }

    #[test]
    fn parses_nested_array_headers() {
        let t = template(
            "[[fields]]\nname = 'a'\n[[fields.fields]]\nname = 'b'\n[[fields.fields.fields]]\nname = 'c'\ntype = 'u8'\n",
        );
        let c = entry(5, field("c", Type::Number(Number::U8)));
        let b = entry(3, Kind::Group(group("b", vec![c])));
        assert_eq!(t.body, [entry(1, Kind::Group(group("a", vec![b])))]);
    }

    #[test]
    fn reports_the_line() {
        // Each entry is put on line 3.
        let entry = |text: &str| format!("fields = [\n\n{text},\n]");
        let cases = [
            ("endian = 'big'\nx = = 1\n".into(), 2, "extra `=`"),
            (entry("{ name = 'a', type = 'u9' }"), 3, "u9"),
            (
                entry("{ name = 'a', type = 'u8', colour = 1 }"),
                3,
                "unknown key `colour`",
            ),
            ("\nbogus = 1".into(), 2, "unknown key `bogus`"),
            (
                "match = [\n{ bytes = '00', size = 1 }]".into(),
                2,
                "unknown key `size`",
            ),
            (entry("{ name = 'a', type = 'u8', if = '1 +' }"), 3, "if: "),
            (entry("{ name = 'a', type = 'u8', if = true }"), 3, "if: "),
            (entry("{ skip = \"'abc\" }"), 3, "not closed"),
            (entry("{ skip = \"'\\\\q'\" }"), 3, "escape"),
            ("match = [\n{ at = 1 }]".into(), 2, "bytes"),
            ("match = [\n{ bytes = '' }]".into(), 2, "bytes"),
            ("match = [\n{ bytes = '0' }]".into(), 2, "bytes"),
            ("match = [\n{ bytes = 'zz' }]".into(), 2, "bytes"),
            ("match = [\n{ bytes = '00', at = -1 }]".into(), 2, "at: "),
            ("\nmatch = 1".into(), 2, "match"),
            ("\nfields = 1".into(), 2, "fields"),
            ("\nendian = 'middle'".into(), 2, "endian"),
            (entry("3"), 3, "table"),
            (entry("{ name = 'a' }"), 3, "`type`"),
            (entry("{ if = 1 }"), 3, "`type`"),
            (entry("{ name = 'a', type = 'u8', fields = [] }"), 3, "both"),
            (entry("{ skip = 1, fields = [] }"), 3, "both"),
            (entry("{ type = 'u8' }"), 3, "name"),
            (
                entry("{ name = 'a', type = 'cstr', values = {} }"),
                3,
                "values",
            ),
            (
                entry("{ name = 'a', type = 'bytes[1]', hex = true }"),
                3,
                "hex",
            ),
            (entry("{ name = 'a', type = 'u8', hex = 1 }"), 3, "hex"),
            (
                entry("{ name = 'a', type = 'u8', values = { x = 'y' } }"),
                3,
                "`x`",
            ),
            (
                entry("{ name = 'a', type = 'u8', values = { 1 = 2 } }"),
                3,
                "values",
            ),
            (
                entry("{ name = 'a', type = 'u8', values = { 1 = 'a', 0x1 = 'b' } }"),
                3,
                "twice",
            ),
            (
                entry("{ name = 'a', fields = [], repeat = 3, until = 1 }"),
                3,
                "until",
            ),
            (
                entry("{ name = 'a', fields = [], repeat = false }"),
                3,
                "repeat",
            ),
            (
                entry("{ name = 'a', type = 'u8', repeat = 2 }"),
                3,
                "`repeat` does not belong",
            ),
            (
                entry("{ fields = [], show = 1 }"),
                3,
                "`show` does not belong",
            ),
            (entry("{ skip = 1, at = 2 }"), 3, "`at` does not belong"),
            (
                entry("{ skip = 1, endian = 'big' }"),
                3,
                "`endian` does not belong",
            ),
            (
                entry("{ endian = 'big', name = 'a' }"),
                3,
                "`name` does not belong",
            ),
            (entry("{ name = 'here', type = 'u8' }"), 3, "reserved"),
            (entry("{ name = 'rfind', fields = [] }"), 3, "reserved"),
            (entry("{ name = '1a', type = 'u8' }"), 3, "`1a`"),
            (entry("{ name = 'a b', type = 'u8' }"), 3, "`a b`"),
            (entry("{ name = '', type = 'u8' }"), 3, "name"),
            (entry("{ name = 2, type = 'u8' }"), 3, "name"),
            (
                entry("{ skip = 99999999999999999999999999999999999999999 }"),
                3,
                "skip",
            ),
        ];
        for (text, line, part) in cases {
            let found = mistakes(&text);
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert_eq!(found[0].line, line, "{text}: {found:?}");
            assert!(found[0].text.contains(part), "{text}: {found:?}");
        }
    }

    #[test]
    fn names_have_at_most_64_characters() {
        let (fits, long) = ("n".repeat(64), "n".repeat(65));
        let text = |name: &str, used: &str| {
            format!(
                "fields = [\n{{ name = '{name}', type = 'u8' }},\n{{ skip = '{used}.{used}' }},\n]"
            )
        };
        template(&text(&fits, &fits));
        for (name, used, line, part) in [
            (&long, &fits, 2, "name: "),
            (&fits, &long, 3, "skip: "),
            (&"é".repeat(65), &fits, 2, "name: "),
        ] {
            let found = mistakes(&text(name, used));
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].line, line, "{found:?}");
            assert!(found[0].text.starts_with(part), "{found:?}");
            assert!(found[0].text.contains("longer than 64"), "{found:?}");
            assert!(found[0].text.len() < 80, "{found:?}");
        }
    }

    #[test]
    fn reports_all_mistakes() {
        let found = mistakes(
            "zzz = 1\nfields = [\n{ name = 'a', type = 'no' },\n{ skip = '+' },\n]\naaa = 2\n",
        );
        let lines: Vec<_> = found.iter().map(|m| m.line).collect();
        assert_eq!(lines, [1, 3, 4, 6], "{found:?}");
    }

    #[test]
    fn a_mistake_does_not_hide_another() {
        let cases: [(&str, &[&str]); 10] = [
            (
                "fields = [{ name = 'a b', type = 'u8', skip = 1 }]",
                &["both", "`a b`"],
            ),
            (
                "fields = [{ type = 'u8', skip = 1, show = '+' }]",
                &["both", "show: "],
            ),
            ("fields = [{ name = 'a b' }]", &["needs", "`a b`"]),
            (
                "fields = [{ name = 'here', type = 'u9', fields = [], skip = '+', endian = 'x', size = '+', show = '+', until = '+', repeat = false, hex = 1, values = { x = 'y' }, if = '+', at = '+' }]",
                &[
                    "both", "reserved", "type: ", "skip: ", "endian: ", "size: ", "show: ",
                    "until: ", "repeat: ", "hex: ", "`x`", "if: ", "at: ",
                ],
            ),
            // Nothing that depends on which kind was meant.
            (
                "fields = [{ type = 'cstr', skip = 1, hex = true, values = {}, repeat = 2, until = 1 }]",
                &["both"],
            ),
            (
                "fields = [{ name = 'a', typ = 'u8' }]",
                &["unknown key `typ`", "needs"],
            ),
            (
                "fields = [{ type = 'u8', skip = 1, typ = 1 }]",
                &["unknown key `typ`", "both"],
            ),
            ("match = [{ at = 'x' }]", &["at: ", "`bytes`"]),
            (
                "fields = [{ name = 'a', type = 'u9', fields = [{ skip = '+' }], if = '+' }]",
                &["both", "u9", "skip: ", "if: "],
            ),
            (
                "fields = [{ if = '+', at = '+' }]",
                &["needs", "if: ", "at: "],
            ),
        ];
        for (text, parts) in cases {
            let found = mistakes(text);
            assert_eq!(found.len(), parts.len(), "{text}: {found:?}");
            for part in parts {
                assert!(found.iter().any(|m| m.text.contains(part)), "{found:?}");
            }
        }
    }

    #[test]
    fn deep_nesting_is_refused() {
        let nested = |n: usize| {
            let open = "fields = [{ name = 'g', ".repeat(n);
            format!("{open}fields = []{}", "}]".repeat(n))
        };
        template(&nested(32));
        let found = mistakes(&nested(33));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].text.contains("too deeply"), "{found:?}");
        assert!(!mistakes(&nested(100_000)).is_empty());
        let headers = format!("[[{}]]", ["fields"; 100_000].join("."));
        assert!(!mistakes(&headers).is_empty());
        for open in ["(", "!"] {
            let cond = open.repeat(100_000);
            let text = format!("fields = [{{ skip = 1, if = '{cond}1' }}]");
            assert!(mistakes(&text)[0].text.contains("too deeply"));
        }
    }

    pub(in crate::template) fn value() -> impl Strategy<Value = String> {
        let leaf = proptest::sample::select(vec![
            "0",
            "-1",
            "0xffffffffffffffff",
            "true",
            "false",
            "1.5",
            "1979-05-27",
            "'a'",
            "'u8'",
            "'bytes[n]'",
            "'cstr'",
            "'big'",
            "'here + 1'",
            "'00 ??'",
            "'é?'",
            "''",
            "[]",
            "{}",
            "{ 1 = 'x', y = 2 }",
        ])
        .prop_map(String::from);
        let key = proptest::sample::select(vec![
            "match", "endian", "fields", "at", "bytes", "name", "type", "hex", "values", "skip",
            "if", "repeat", "until", "size", "show", "other",
        ]);
        leaf.prop_recursive(5, 64, 6, move |inner| {
            let table = proptest::collection::btree_map(key.clone(), inner.clone(), 0..6);
            prop_oneof![
                proptest::collection::vec(inner, 0..4)
                    .prop_map(|items| format!("[{}]", items.join(", "))),
                table.prop_map(|t| {
                    let pairs: Vec<_> = t.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                    format!("{{ {} }}", pairs.join(", "))
                }),
            ]
        })
    }

    proptest! {
        #[test]
        fn never_panics(
            matches in value(),
            endian in value(),
            fields in proptest::collection::vec(value(), 0..4),
        ) {
            let fields = fields.join(", ");
            let text = format!("match = [{matches}]\nendian = {endian}\nfields = [{fields}]\n");
            if let Err(found) = Template::parse(&text) {
                prop_assert!(!found.is_empty());
                prop_assert!(found.is_sorted_by_key(|m| m.line));
            }
        }
    }
}
