//! Running a template over a snapshot.

use super::{BinOp, Entry, Expr, Field, Fields, Group, Kind, Number, Repeat, Step, Template, Type};
use crate::document::Snapshot;
use crate::inspect::{Endian, short};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

const MAX_FIELDS: usize = 200_000;
const MAX_GROUPS: usize = 32;
const MAX_SEARCHED: u64 = 64 << 20;
const MAX_STEPS: u64 = 5_000_000;
const BLOCK: u64 = 64 * 1024;
/// What loading a block costs, so that no run loads more than about 1 GiB.
const BLOCK_STEPS: u64 = 320;
const CACHED_BLOCKS: usize = 8;
/// How much of a `bytes` or text field is read.
const CONTENTS: u64 = 256;
/// The longest value shown, in characters.
const SHOWN: usize = 64;
const SHOWN_BYTES: usize = 16;
/// Enough numbers of a list to fill a value.
const SHOWN_NUMBERS: u64 = 32;

/// A running template. Dropping it cancels it.
pub struct Run {
    /// One message; `Err` if the file could not be read.
    pub events: Receiver<Result<Fields, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub fn start(t: Arc<Template>, s: Snapshot) -> Run {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    std::thread::spawn(move || {
        if let Some(result) = execute(&t, &s, &stop) {
            // The receiver may already be gone, which also means cancelled.
            let _ = events_tx.send(result);
        }
    });
    Run { events, cancelled }
}

/// `None` if cancelled.
fn execute(t: &Template, s: &Snapshot, cancelled: &AtomicBool) -> Option<Result<Fields, String>> {
    let mut runner = Runner {
        snap: s,
        cancelled,
        blocks: Vec::new(),
        items: Vec::new(),
        data: Vec::new(),
        names: HashMap::new(),
        problem: None,
        steps: 0,
        searched: 0,
    };
    let mut top = Frame {
        scope: None,
        start: 0,
        pos: 0,
        end: s.len(),
        endian: t.endian,
        index: None,
        groups: 0,
    };
    match runner.entries(&t.body, &mut top) {
        Err(Stop::Cancelled) => None,
        Err(Stop::Unreadable(e)) => Some(Err(e.to_string())),
        _ => Some(Ok(Fields::new(runner.items, runner.problem))),
    }
}

/// Why execution does not simply go on.
enum Stop {
    /// A failure that still needs its line.
    Fail(String),
    /// A limit that still needs its line.
    Limit(String),
    /// A recorded failure, on its way out to an `at` or a `size`.
    Failed,
    /// A recorded limit, which ends the run.
    Halted,
    Unreadable(io::Error),
    Cancelled,
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        Stop::Unreadable(e)
    }
}

fn fail<T>(text: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Fail(text.into()))
}

/// Where entries are being executed.
#[derive(Clone, Copy)]
struct Frame {
    /// The enclosing group.
    scope: Option<u32>,
    start: u64,
    pos: u64,
    /// The end of the enclosing sized group or of the file; never below `pos`.
    end: u64,
    endian: Endian,
    /// Of the enclosing repeat.
    index: Option<u64>,
    /// How many groups surround this.
    groups: usize,
}

/// Names of fields and groups, and their places in the items.
type Names<'t> = HashMap<&'t str, u32>;

/// What an expression can get from an item.
enum Data<'t> {
    Number(i128),
    Read(Rc<[u8]>),
    /// Why it has no value.
    Unusable(&'static str),
    Group(Names<'t>),
    Repeat(Vec<u32>),
}

enum Value<'t> {
    Number(i128),
    Literal(&'t [u8]),
    Read(Rc<[u8]>),
}

impl Value<'_> {
    fn text(&self) -> Option<&[u8]> {
        match self {
            Value::Number(_) => None,
            Value::Literal(text) => Some(text),
            Value::Read(text) => Some(text),
        }
    }

    fn number(&self) -> Result<i128, Stop> {
        match self {
            Value::Number(n) => Ok(*n),
            _ => fail("text is used as a number"),
        }
    }

    fn shown(&self) -> String {
        match self {
            Value::Number(n) => n.to_string(),
            Value::Literal(text) => clip(utf8_chars(text), false),
            Value::Read(text) => clip(utf8_chars(text), false),
        }
    }
}

struct Runner<'t, 'r> {
    snap: &'r Snapshot,
    cancelled: &'r AtomicBool,
    /// The most recently used last.
    blocks: Vec<(u64, Rc<[u8]>)>,
    items: Vec<Field>,
    /// One for each item.
    data: Vec<Data<'t>>,
    /// Names outside any group.
    names: Names<'t>,
    problem: Option<String>,
    steps: u64,
    searched: u64,
}

impl<'t> Runner<'t, '_> {
    fn note(&mut self, line: u32, text: &str) {
        self.problem
            .get_or_insert_with(|| format!("line {line}: {text}"));
    }

    /// Gives a failure or a limit its line.
    fn record(&mut self, line: u32, stop: Stop) -> Stop {
        match stop {
            Stop::Fail(text) => {
                self.note(line, &text);
                Stop::Failed
            }
            Stop::Limit(text) => {
                // The run ends early, which is said even after a failure.
                match &mut self.problem {
                    Some(first) => first.push_str(&format!("; line {line}: {text}")),
                    None => self.note(line, &text),
                }
                Stop::Halted
            }
            other => other,
        }
    }

    fn step(&mut self) -> Result<(), Stop> {
        self.charge(1)
    }

    /// Counts steps, checking for cancellation every 1024.
    fn charge(&mut self, steps: u64) -> Result<(), Stop> {
        let before = self.steps;
        self.steps += steps;
        if self.steps > MAX_STEPS {
            return Err(Stop::Limit(format!(
                "the template takes more than {MAX_STEPS} steps"
            )));
        }
        if before / 1024 != self.steps / 1024 {
            self.check_cancelled()?;
        }
        Ok(())
    }

    fn check_cancelled(&self) -> Result<(), Stop> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    fn entries(&mut self, entries: &'t [Entry], f: &mut Frame) -> Result<(), Stop> {
        entries.iter().try_for_each(|e| self.entry(e, f))
    }

    fn entry(&mut self, e: &'t Entry, f: &mut Frame) -> Result<(), Stop> {
        let result = self.step().and_then(|()| self.placed(e, f));
        match result.map_err(|stop| self.record(e.line, stop)) {
            // What follows does not depend on where this ended.
            Err(Stop::Failed) if e.at.is_some() => Ok(()),
            other => other,
        }
    }

    fn placed(&mut self, e: &'t Entry, f: &mut Frame) -> Result<(), Stop> {
        if let Some(cond) = &e.cond
            && !self.truth(cond, f)?
        {
            return Ok(());
        }
        let Some(at) = &e.at else {
            return self.kind(e, f);
        };
        let pos = self.length(at, f, "at")?;
        let end = self.snap.len();
        if pos > end {
            return fail("`at` is past the end");
        }
        let mut there = Frame { pos, end, ..*f };
        let result = self.kind(e, &mut there);
        f.endian = there.endian;
        result
    }

    fn kind(&mut self, e: &'t Entry, f: &mut Frame) -> Result<(), Stop> {
        match &e.kind {
            Kind::Field {
                name,
                ty,
                hex,
                values,
            } => self.field(name, ty, *hex, values, f),
            Kind::Group(g) => self.group(g, e.line, f),
            Kind::Bundle(entries) => self.entries(entries, f),
            Kind::Skip(expr) => {
                let n = self.length(expr, f, "skip")?;
                if n > f.end - f.pos {
                    return fail("`skip` runs past the end");
                }
                f.pos += n;
                Ok(())
            }
            Kind::Endian(endian) => {
                f.endian = *endian;
                Ok(())
            }
        }
    }

    fn push(&mut self, name: String, f: &Frame, group: bool, data: Data<'t>) -> Result<u32, Stop> {
        if self.items.len() == MAX_FIELDS {
            return Err(Stop::Limit(format!("more than {MAX_FIELDS} fields")));
        }
        let i = self.items.len() as u32;
        let depth = f
            .scope
            .map_or(0, |p| self.items[p as usize].depth.saturating_add(1));
        self.items.push(Field {
            name,
            start: f.pos,
            end: f.pos,
            parent: f.scope,
            depth,
            group,
            cut: false,
            value: String::new(),
        });
        self.data.push(data);
        Ok(i)
    }

    /// Makes item `i` what `name` means in `scope`.
    fn define(&mut self, scope: Option<u32>, name: &'t str, i: u32) {
        let names = match scope {
            None => Some(&mut self.names),
            Some(s) => match &mut self.data[s as usize] {
                Data::Group(names) => Some(names),
                _ => None,
            },
        };
        if let Some(names) = names {
            names.insert(name, i);
        }
    }

    fn field(
        &mut self,
        name: &'t str,
        ty: &'t Type,
        hex: bool,
        values: &[(i128, String)],
        f: &mut Frame,
    ) -> Result<(), Stop> {
        let left = f.end - f.pos;
        let read = match ty {
            Type::Number(number) => self.number_field(*number, hex, values, f)?,
            Type::Numbers(number, count) => {
                let count = self.length(count, f, "count")?;
                self.list_field(*number, count, hex, values, f)?
            }
            Type::Bytes(n) | Type::Ascii(n) | Type::Utf8(n) => {
                let n = self.length(n, f, "length")?;
                let data = self.read(f.pos, n.min(left).min(CONTENTS))?;
                let more = n.min(left) > data.len() as u64;
                let value = match ty {
                    Type::Ascii(_) => clip(ascii_chars(&data), more),
                    Type::Utf8(_) => clip(utf8_chars(&data), more),
                    _ => hex_bytes(&data, n.min(left)),
                };
                (n, value, Data::Read(data.into()))
            }
            Type::Cstr => {
                let zero = self.search(f.pos..f.end, &[0], false)?;
                // A zero that was not found would have been at the end.
                let text = zero.unwrap_or(f.end) - f.pos;
                let data = self.read(f.pos, text.min(CONTENTS))?;
                let value = clip(utf8_chars(&data), text > CONTENTS);
                (text.saturating_add(1), value, Data::Read(data.into()))
            }
        };
        let (size, value, data) = read;
        let cut = size > left;
        let i = self.push(name.into(), f, false, data)?;
        f.pos += size.min(left);
        let item = &mut self.items[i as usize];
        (item.end, item.cut, item.value) = (f.pos, cut, value);
        self.define(f.scope, name, i);
        if cut {
            return fail(format!("`{name}` runs past the end"));
        }
        Ok(())
    }

    /// The size, value and data of a number.
    fn number_field(
        &mut self,
        number: Number,
        hex: bool,
        values: &[(i128, String)],
        f: &Frame,
    ) -> Result<(u64, String, Data<'t>), Stop> {
        let size = width(number);
        if size > f.end - f.pos {
            return Ok((size, String::new(), Data::Unusable("cut off")));
        }
        let bytes = self.read(f.pos, size)?;
        let value = show_number(number, &bytes, f.endian, hex, values);
        let data = match number {
            Number::F32 | Number::F64 => Data::Unusable("a float"),
            _ => Data::Number(integer(number, &bytes, f.endian)),
        };
        Ok((size, value, data))
    }

    fn list_field(
        &mut self,
        number: Number,
        count: u64,
        hex: bool,
        values: &[(i128, String)],
        f: &Frame,
    ) -> Result<(u64, String, Data<'t>), Stop> {
        let width = width(number);
        let present = count.min((f.end - f.pos) / width);
        let shown = present.min(SHOWN_NUMBERS);
        let bytes = self.read(f.pos, shown * width)?;
        let list: Vec<String> = bytes
            .chunks(width as usize)
            .map(|b| show_number(number, b, f.endian, hex, values))
            .collect();
        let value = clip(list.join(", ").chars(), present > shown);
        // Too many to count is past any end.
        let size = count.saturating_mul(width);
        Ok((size, value, Data::Unusable("a list")))
    }

    fn group(&mut self, g: &'t Group, line: u32, f: &mut Frame) -> Result<(), Stop> {
        if f.groups == MAX_GROUPS {
            return Err(Stop::Limit(format!("more than {MAX_GROUPS} nested groups")));
        }
        let times = match &g.repeat {
            Repeat::Once => return self.item(g, line, f, None).map(drop),
            Repeat::Times(expr) => Some(self.length(expr, f, "repeat")?),
            Repeat::ToEnd { .. } => None,
        };
        let c = self.push(g.name.clone(), f, true, Data::Repeat(Vec::new()))?;
        self.define(f.scope, &g.name, c);
        let mut within = Frame {
            scope: Some(c),
            ..*f
        };
        let result = self.items_of(g, line, times, &mut within);
        f.pos = within.pos;
        self.close_repeat(c);
        result
    }

    fn items_of(
        &mut self,
        g: &'t Group,
        line: u32,
        times: Option<u64>,
        f: &mut Frame,
    ) -> Result<(), Stop> {
        for i in 0.. {
            let done = match times {
                Some(times) => i == times,
                None => f.pos >= f.end,
            };
            if done {
                break;
            }
            let before = f.pos;
            if self.item(g, line, f, Some(i))? {
                break;
            }
            // With `until`, items placed by `at` need not take any.
            if matches!(g.repeat, Repeat::ToEnd { until: None }) && f.pos == before {
                let name = &g.name;
                return fail(format!(
                    "`{name}` takes no bytes, so it would repeat forever"
                ));
            }
        }
        Ok(())
    }

    /// Gives a repeated group the extent of its items and their number.
    fn close_repeat(&mut self, c: u32) {
        let Data::Repeat(items) = &self.data[c as usize] else {
            return;
        };
        let count = items.len();
        let ends = items.first().zip(items.last()).map(|(&first, &last)| {
            let start = self.items[first as usize].start;
            (start, self.items[last as usize].end)
        });
        let container = &mut self.items[c as usize];
        if let Some((start, end)) = ends {
            (container.start, container.end) = (start, end);
        }
        let plural = if count == 1 { "" } else { "s" };
        container.value = format!("{count} item{plural}");
    }

    /// Executes a group, or one item of a repeated one; true if its `until`
    /// holds.
    fn item(
        &mut self,
        g: &'t Group,
        line: u32,
        f: &mut Frame,
        number: Option<u64>,
    ) -> Result<bool, Stop> {
        let index = number.or(f.index);
        let size = match &g.size {
            Some(expr) => Some(self.length(expr, &Frame { index, ..*f }, "size")?),
            None => None,
        };
        let left = f.end - f.pos;
        let short = size.is_some_and(|n| n > left);
        let name = number.map_or_else(|| g.name.clone(), |i| format!("[{i}]"));
        let i = self.push(name, f, true, Data::Group(HashMap::new()))?;
        if number.is_some()
            && let Some(c) = f.scope
            && let Data::Repeat(items) = &mut self.data[c as usize]
        {
            items.push(i);
        }
        if number.is_none() {
            self.define(f.scope, &g.name, i);
        }
        let mut inner = Frame {
            scope: Some(i),
            start: f.pos,
            pos: f.pos,
            end: size.map_or(f.end, |n| f.pos + n.min(left)),
            endian: g.endian.unwrap_or(f.endian),
            index,
            groups: f.groups + 1,
        };
        let body = self.entries(&g.body, &mut inner);
        f.pos = if size.is_some() { inner.end } else { inner.pos };
        let item = &mut self.items[i as usize];
        (item.end, item.cut) = (f.pos, short);
        let mut failed = match body {
            Ok(()) => false,
            Err(Stop::Failed) => true,
            Err(stop) => return Err(stop),
        };
        // After a failure, a second one in `show` or `until` is not reported.
        if let Some(show) = &g.show {
            match self.show(show, &inner) {
                Ok(value) => self.items[i as usize].value = value,
                Err(Stop::Fail(text)) => {
                    self.note(line, &text);
                    failed = true;
                }
                Err(stop) => return Err(stop),
            }
        }
        let mut held = false;
        if let Repeat::ToEnd { until: Some(until) } = &g.repeat {
            match self.truth(until, &inner) {
                Ok(truth) => held = truth,
                Err(Stop::Fail(text)) => {
                    self.note(line, &text);
                    failed = true;
                }
                Err(stop) => return Err(stop),
            }
        }
        if short {
            return fail(format!("`{}` runs past the end", g.name));
        }
        if failed && size.is_none() {
            return Err(Stop::Failed);
        }
        Ok(held)
    }

    /// What a group shows: for a path alone, the value the field itself shows.
    fn show(&mut self, e: &'t Expr, f: &Frame) -> Result<String, Stop> {
        let Expr::Path(steps) = e else {
            return Ok(self.eval(e, f)?.shown());
        };
        self.step()?;
        let (i, _) = self.resolve(steps, f)?;
        Ok(self.items[i as usize].value.clone())
    }

    fn truth(&mut self, e: &'t Expr, f: &Frame) -> Result<bool, Stop> {
        Ok(self.number(e, f)? != 0)
    }

    fn number(&mut self, e: &'t Expr, f: &Frame) -> Result<i128, Stop> {
        self.eval(e, f)?.number()
    }

    /// A count, length or offset.
    fn length(&mut self, e: &'t Expr, f: &Frame, what: &str) -> Result<u64, Stop> {
        let n = self.number(e, f)?;
        match u64::try_from(n) {
            Ok(n) => Ok(n),
            Err(_) if n < 0 => fail(format!("{what}: {n} is negative")),
            Err(_) => fail(format!("{what}: {n} is too large")),
        }
    }

    fn eval(&mut self, e: &'t Expr, f: &Frame) -> Result<Value<'t>, Stop> {
        self.step()?;
        let n = match e {
            Expr::Int(n) => *n,
            Expr::Text(text) => {
                // Comparing or showing it takes time by its length.
                self.charge(text.len() as u64 / CONTENTS)?;
                return Ok(Value::Literal(text));
            }
            Expr::Path(steps) => return self.path(steps, f),
            Expr::Here => f.pos.into(),
            Expr::Start => f.start.into(),
            Expr::FileSize => self.snap.len().into(),
            Expr::Index => match f.index {
                Some(i) => i.into(),
                None => return fail("`index` is used outside a repeat"),
            },
            Expr::Find {
                text,
                limit,
                backward,
            } => self.find(text, limit, *backward, f)?.into(),
            Expr::Not(inner) => (!self.truth(inner, f)?).into(),
            Expr::Neg(inner) => {
                let n = self.number(inner, f)?;
                n.checked_neg().map_or_else(too_large, Ok)?
            }
            Expr::Binary(BinOp::And, a, b) => (self.truth(a, f)? && self.truth(b, f)?).into(),
            Expr::Binary(BinOp::Or, a, b) => (self.truth(a, f)? || self.truth(b, f)?).into(),
            Expr::Binary(op, a, b) => {
                let (a, b) = (self.eval(a, f)?, self.eval(b, f)?);
                binary(*op, &a, &b)?
            }
        };
        Ok(Value::Number(n))
    }

    fn find(
        &mut self,
        text: &'t Expr,
        limit: &'t Expr,
        backward: bool,
        f: &Frame,
    ) -> Result<u64, Stop> {
        let text = self.eval(text, f)?;
        let Some(text) = text.text() else {
            return fail("a number is searched for as text");
        };
        let limit = self.length(limit, f, "limit")?;
        let len = self.snap.len();
        let window = if backward {
            len - limit.min(len)..len
        } else {
            f.pos..f.pos + limit.min(len - f.pos)
        };
        match self.search(window, text, backward)? {
            Some(at) => Ok(at),
            None => fail("the text searched for was not found"),
        }
    }

    /// Where `needle` first, or backward last, lies wholly inside `window`.
    fn search(
        &mut self,
        window: Range<u64>,
        needle: &[u8],
        backward: bool,
    ) -> Result<Option<u64>, Stop> {
        let Range { mut start, mut end } = window;
        if needle.is_empty() {
            return Ok(Some(if backward { end } else { start }));
        }
        if needle.len() as u64 > end - start {
            return Ok(None);
        }
        // Going backward is going forward through everything reversed.
        let needle: Cow<[u8]> = if backward {
            needle.iter().rev().copied().collect()
        } else {
            needle.into()
        };
        let mut matcher = Matcher::new(&needle);
        while start < end {
            self.check_cancelled()?;
            if self.searched == MAX_SEARCHED {
                return Err(Stop::Limit(format!(
                    "searches read more than {} MiB",
                    MAX_SEARCHED >> 20
                )));
            }
            let at = if backward { end - 1 } else { start };
            let block = self.block(at / BLOCK)?;
            let base = at / BLOCK * BLOCK;
            let from = start.max(base);
            let to = end.min(base + block.len() as u64);
            let n = (to - from).min(MAX_SEARCHED - self.searched);
            let part = if backward { to - n..to } else { from..from + n };
            let bytes = &block[(part.start - base) as usize..(part.end - base) as usize];
            let found = if backward {
                matcher.find(bytes.iter().rev())
            } else {
                matcher.find(bytes.iter())
            };
            if let Some(i) = found {
                let i = i as u64;
                self.searched += i + 1;
                return Ok(Some(if backward {
                    part.end - 1 - i
                } else {
                    part.start + i + 1 - needle.len() as u64
                }));
            }
            self.searched += n;
            if backward {
                end = part.start;
            } else {
                start = part.end;
            }
        }
        Ok(None)
    }

    fn block(&mut self, index: u64) -> Result<Rc<[u8]>, Stop> {
        let block = match self.blocks.iter().position(|(i, _)| *i == index) {
            Some(found) => self.blocks.remove(found).1,
            None => {
                self.charge(BLOCK_STEPS)?;
                self.snap.read(index * BLOCK, BLOCK as usize)?.into()
            }
        };
        if self.blocks.len() == CACHED_BLOCKS {
            self.blocks.remove(0);
        }
        self.blocks.push((index, block.clone()));
        Ok(block)
    }

    /// Reads up to `len` bytes; the result is shorter at the end of the file.
    fn read(&mut self, mut at: u64, len: u64) -> Result<Vec<u8>, Stop> {
        let end = at.saturating_add(len).min(self.snap.len());
        let mut out = Vec::new();
        while at < end {
            let block = self.block(at / BLOCK)?;
            let from = (at % BLOCK) as usize;
            let n = (block.len() - from).min((end - at) as usize);
            out.extend_from_slice(&block[from..from + n]);
            at += n as u64;
        }
        Ok(out)
    }

    /// The item a name means, from the scope outward.
    fn lookup(&self, mut scope: Option<u32>, name: &str) -> Option<u32> {
        loop {
            let names = match scope {
                None => Some(&self.names),
                Some(s) => match &self.data[s as usize] {
                    Data::Group(names) => Some(names),
                    _ => None,
                },
            };
            if let Some(&found) = names.and_then(|n| n.get(name)) {
                return Some(found);
            }
            scope = self.items[scope? as usize].parent;
        }
    }

    fn path(&mut self, steps: &'t [Step], f: &Frame) -> Result<Value<'t>, Stop> {
        let (i, name) = self.resolve(steps, f)?;
        match &self.data[i as usize] {
            Data::Number(n) => Ok(Value::Number(*n)),
            Data::Read(text) => Ok(Value::Read(text.clone())),
            Data::Unusable(why) => fail(format!("`{name}` is {why}, not a value")),
            Data::Group(_) | Data::Repeat(_) => fail(format!("`{name}` is a group, not a value")),
        }
    }

    /// The item a path leads to, and the name it was last reached by.
    fn resolve(&mut self, steps: &'t [Step], f: &Frame) -> Result<(u32, &'t str), Stop> {
        // The item reached so far and the name last used.
        let mut reached: Option<(u32, &str)> = None;
        for step in steps {
            self.step()?;
            reached = Some(match (step, reached) {
                (Step::Name(name), None) => match self.lookup(f.scope, name) {
                    Some(i) => (i, name),
                    None => return fail(format!("unknown name `{name}`")),
                },
                (Step::Name(name), Some((i, of))) => {
                    let Data::Group(names) = &self.data[i as usize] else {
                        return fail(format!("`{of}` has no field `{name}`"));
                    };
                    match names.get(name.as_str()) {
                        Some(&i) => (i, name),
                        None => return fail(format!("`{of}` has no field `{name}`")),
                    }
                }
                (Step::Index(index), Some((i, of))) => {
                    let n = self.length(index, f, "index")?;
                    let Data::Repeat(items) = &self.data[i as usize] else {
                        return fail(format!("`{of}` is not a repeated group"));
                    };
                    match usize::try_from(n).ok().and_then(|n| items.get(n)) {
                        Some(&i) => (i, of),
                        None => return fail(format!("`{of}` has no item {n}")),
                    }
                }
                (Step::Index(_), None) => return fail("an index needs a name"),
            });
        }
        reached.map_or_else(|| fail("an empty name"), Ok)
    }
}

fn too_large() -> Result<i128, Stop> {
    fail("the result is too large")
}

/// An operator that evaluates both of its sides.
fn binary(op: BinOp, a: &Value, b: &Value) -> Result<i128, Stop> {
    use BinOp::*;
    let compared = match (a, b) {
        (Value::Number(a), Value::Number(b)) => Some(a.cmp(b)),
        _ => a.text().zip(b.text()).map(|(a, b)| a.cmp(b)),
    };
    if let Eq | Ne | Lt | Le | Gt | Ge = op {
        let Some(order) = compared else {
            return fail("cannot compare text with a number");
        };
        let holds = match op {
            Eq => order.is_eq(),
            Ne => order.is_ne(),
            Lt => order.is_lt(),
            Le => order.is_le(),
            Gt => order.is_gt(),
            _ => order.is_ge(),
        };
        return Ok(holds.into());
    }
    let (a, b) = (a.number()?, b.number()?);
    let amount = u32::try_from(b).ok();
    let result = match op {
        Div | Rem if b == 0 => return fail("division by zero"),
        Div => a.checked_div(b),
        Rem => a.checked_rem(b),
        Add => a.checked_add(b),
        Sub => a.checked_sub(b),
        Mul => a.checked_mul(b),
        // Bits shifted out count as an overflow.
        Shl => amount.and_then(|n| a.checked_shl(n).filter(|r| r >> n == a)),
        Shr => amount.and_then(|n| a.checked_shr(n)),
        BitOr => Some(a | b),
        _ => Some(a & b),
    };
    result.map_or_else(too_large, Ok)
}

fn width(number: Number) -> u64 {
    match number {
        Number::U8 | Number::I8 => 1,
        Number::U16 | Number::I16 => 2,
        Number::U24 => 3,
        Number::U32 | Number::I32 | Number::F32 => 4,
        Number::U64 | Number::I64 | Number::F64 => 8,
    }
}

/// The unsigned value of at most 8 bytes.
fn unsigned(bytes: &[u8], endian: Endian) -> u64 {
    let add = |sum: u64, &b: &u8| sum << 8 | u64::from(b);
    match endian {
        Endian::Big => bytes.iter().fold(0, add),
        Endian::Little => bytes.iter().rev().fold(0, add),
    }
}

fn integer(number: Number, bytes: &[u8], endian: Endian) -> i128 {
    let raw = unsigned(bytes, endian);
    match number {
        Number::I8 => (raw as u8 as i8).into(),
        Number::I16 => (raw as u16 as i16).into(),
        Number::I32 => (raw as u32 as i32).into(),
        Number::I64 => (raw as i64).into(),
        _ => raw.into(),
    }
}

fn show_number(
    number: Number,
    bytes: &[u8],
    endian: Endian,
    hex: bool,
    values: &[(i128, String)],
) -> String {
    let raw = unsigned(bytes, endian);
    match number {
        Number::F32 => {
            let v = f32::from_bits(raw as u32);
            return short(v, v.abs().into());
        }
        Number::F64 => {
            let v = f64::from_bits(raw);
            return short(v, v.abs());
        }
        _ => {}
    }
    let n = integer(number, bytes, endian);
    let digits = match hex {
        true if n < 0 => format!("-{:#x}", n.unsigned_abs()),
        true => format!("{n:#x}"),
        false => n.to_string(),
    };
    match values.binary_search_by_key(&n, |(v, _)| *v) {
        Ok(i) => {
            let name = values[i].1.chars();
            clip(name.chain(format!(" ({digits})").chars()), false)
        }
        Err(_) => digits,
    }
}

/// At most `SHOWN` characters, ending in `…` if anything is left out.
fn clip(chars: impl Iterator<Item = char>, more: bool) -> String {
    let mut kept: Vec<char> = chars.take(SHOWN + 1).collect();
    if more || kept.len() > SHOWN {
        kept.truncate(SHOWN - 1);
        kept.push('…');
    }
    kept.into_iter().collect()
}

fn ascii_chars(bytes: &[u8]) -> impl Iterator<Item = char> {
    bytes.iter().map(|&b| match b {
        b' '..=b'~' => char::from(b),
        _ => '.',
    })
}

fn utf8_chars(bytes: &[u8]) -> impl Iterator<Item = char> {
    bytes.utf8_chunks().flat_map(|chunk| {
        let invalid = (!chunk.invalid().is_empty()).then_some('.');
        let valid = chunk.valid().chars();
        valid
            .map(|c| if c.is_control() { '.' } else { c })
            .chain(invalid)
    })
}

/// The first bytes in hex, with `…` if the field is longer.
fn hex_bytes(data: &[u8], len: u64) -> String {
    let shown = data.iter().take(SHOWN_BYTES);
    let mut text = shown
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    if len > SHOWN_BYTES as u64 {
        text.push_str(" …");
    }
    text
}

/// Finds a needle in bytes given piece by piece, in linear time (Knuth, Morris
/// and Pratt).
struct Matcher<'n> {
    needle: &'n [u8],
    /// For each prefix, the length of its longest border.
    borders: Vec<usize>,
    matched: usize,
}

impl<'n> Matcher<'n> {
    /// `needle` must not be empty.
    fn new(needle: &'n [u8]) -> Self {
        let mut borders = vec![0; needle.len()];
        let mut k = 0;
        for i in 1..needle.len() {
            while k > 0 && needle[i] != needle[k] {
                k = borders[k - 1];
            }
            k += usize::from(needle[i] == needle[k]);
            borders[i] = k;
        }
        Self {
            needle,
            borders,
            matched: 0,
        }
    }

    /// The index in `bytes` of the byte completing the first match.
    fn find<'b>(&mut self, bytes: impl Iterator<Item = &'b u8>) -> Option<usize> {
        for (i, &b) in bytes.enumerate() {
            while self.matched > 0 && self.needle[self.matched] != b {
                self.matched = self.borders[self.matched - 1];
            }
            self.matched += usize::from(self.needle[self.matched] == b);
            if self.matched == self.needle.len() {
                return Some(i);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        source::{ByteSource, MemSource},
    };
    use crate::template::{Entry, Group, Kind, Repeat};
    use proptest::prelude::*;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};

    fn snapshot(source: impl ByteSource + 'static) -> Snapshot {
        Document::new(Arc::new(source)).snapshot()
    }

    fn parse(text: &str) -> Template {
        Template::parse(text).unwrap_or_else(|m| panic!("{text:.300}: {m:?}"))
    }

    fn over(template: &Template, snap: &Snapshot) -> Fields {
        execute(template, snap, &AtomicBool::new(false))
            .unwrap()
            .unwrap()
    }

    fn run(text: &str, bytes: impl Into<Vec<u8>>) -> Fields {
        over(&parse(text), &snapshot(MemSource(bytes.into())))
    }

    /// Runs entries written one to a line, from line 2.
    fn entries(entries: &[&str], bytes: impl Into<Vec<u8>>) -> Fields {
        run(&format!("fields = [\n{},\n]", entries.join(",\n")), bytes)
    }

    fn values(f: &Fields) -> Vec<(String, &str)> {
        (0..)
            .zip(f.items())
            .map(|(i, x)| (f.path(i), x.value.as_str()))
            .collect()
    }

    fn places(f: &Fields) -> Vec<(String, u64, u64)> {
        (0..)
            .zip(f.items())
            .map(|(i, x)| (f.path(i), x.start, x.end))
            .collect()
    }

    fn value<'a>(f: &'a Fields, path: &str) -> &'a str {
        let found = values(f).into_iter().find(|(p, _)| p == path);
        found.unwrap_or_else(|| panic!("no {path}: {f:?}")).1
    }

    fn paths(f: &Fields) -> Vec<String> {
        values(f).into_iter().map(|(p, _)| p).collect()
    }

    fn problem(f: &Fields) -> &str {
        f.problem().unwrap_or_else(|| panic!("no problem: {f:?}"))
    }

    fn assert_problem(f: &Fields, line: u32, part: &str) {
        let p = problem(f);
        assert!(p.starts_with(&format!("line {line}: ")), "{p}");
        assert!(p.contains(part), "{p}");
    }

    #[test]
    fn reads_every_type() {
        let numbers = [
            ("u8", "200", vec![200]),
            ("i8", "-2", vec![0xfe]),
            ("u16", "8192", vec![0x20, 0]),
            ("i16", "-2", vec![0xff, 0xfe]),
            ("u24", "66051", vec![1, 2, 3]),
            ("u32", "16909060", vec![1, 2, 3, 4]),
            ("i32", "-2", vec![0xff, 0xff, 0xff, 0xfe]),
            ("u64", "18446744073709551615", vec![0xff; 8]),
            ("i64", "-1", vec![0xff; 8]),
            ("f32", "1.5", 1.5f32.to_be_bytes().to_vec()),
            ("f64", "-2.25", (-2.25f64).to_be_bytes().to_vec()),
            ("f64", "1e300", 1e300f64.to_be_bytes().to_vec()),
        ];
        for (ty, want, big) in numbers {
            for (endian, bytes) in [
                ("big", big.clone()),
                ("little", big.iter().rev().copied().collect()),
            ] {
                let text =
                    format!("endian = '{endian}'\nfields = [{{ name = 'a', type = '{ty}' }}]");
                let f = run(&text, bytes);
                assert_eq!(values(&f), [("a".into(), want)], "{ty} {endian}");
                assert_eq!(f.items()[0].end, big.len() as u64);
                assert_eq!(f.problem(), None);
            }
        }

        let f = entries(
            &[
                "{ name = 'hex', type = 'u16', hex = true }",
                "{ name = 'kind', type = 'u8', values = { 2 = 'EXEC' } }",
                "{ name = 'other', type = 'u8', values = { 2 = 'EXEC' } }",
                "{ name = 'named', type = 'u8', hex = true, values = { 2 = 'EXEC' } }",
                "{ name = 'short', type = 'bytes[4]' }",
                "{ name = 'ascii', type = 'ascii[4]' }",
                "{ name = 'utf8', type = 'utf8[4]' }",
                "{ name = 'cstr', type = 'cstr' }",
                "{ name = 'list', type = 'u16[3]' }",
                "{ name = 'none', type = 'u8[0]' }",
                "{ name = 'after', type = 'u8' }",
            ],
            *b"\x00\x20\x02\x03\x02\x89PNGa\x01\x80b\xc3\xa9\n!hi\tyou\x00\x01\x00\x02\x00\x03\x00\x07",
        );
        assert_eq!(
            values(&f),
            [
                ("hex".into(), "0x2000"),
                ("kind".into(), "EXEC (2)"),
                ("other".into(), "3"),
                ("named".into(), "EXEC (0x2)"),
                ("short".into(), "89 50 4e 47"),
                ("ascii".into(), "a..b"),
                ("utf8".into(), "é.!"),
                ("cstr".into(), "hi.you"),
                ("list".into(), "1, 2, 3"),
                ("none".into(), ""),
                ("after".into(), "7"),
            ]
        );
        assert_eq!(places(&f)[7], ("cstr".into(), 17, 24));
        assert_eq!(places(&f)[9], ("none".into(), 30, 30));
        assert_eq!(f.problem(), None);
    }

    #[test]
    fn long_values_are_shortened() {
        let data: Vec<u8> = (0..17).collect();
        let f = run("fields = [{ name = 'a', type = 'bytes[16]' }]", &data[..]);
        let full = "00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f";
        assert_eq!(value(&f, "a"), full);
        let f = run("fields = [{ name = 'a', type = 'bytes[17]' }]", data);
        assert_eq!(value(&f, "a"), format!("{full} …"));
        for ty in ["ascii[1000]", "utf8[1000]", "u8[1000]"] {
            let f = run(
                &format!("fields = [{{ name = 'a', type = '{ty}' }}]"),
                vec![b'a'; 1000],
            );
            assert_eq!(value(&f, "a").chars().count(), 64, "{ty}");
            assert!(value(&f, "a").ends_with('…'), "{ty}");
        }
        let name = "n".repeat(100);
        let f = run(
            &format!("fields = [{{ name = 'a', type = 'u8', values = {{ 0 = '{name}' }} }}]"),
            [0],
        );
        assert_eq!(value(&f, "a"), format!("{}…", "n".repeat(63)));
    }

    #[test]
    fn positions_follow_the_entries() {
        let f = entries(
            &[
                "{ name = 'a', type = 'u8' }",
                "{ skip = 2 }",
                "{ name = 'b', type = 'u8' }",
                "{ name = 'far', type = 'u8', at = 10 }",
                "{ name = 'c', type = 'u8' }",
                "{ name = 'sized', size = 4, fields = [{ name = 'x', type = 'u8' }] }",
                "{ name = 'items', repeat = 2, size = 2, fields = [{ name = 'y', type = 'u8' }] }",
                "{ name = 'd', type = 'u8' }",
                "{ name = 'no', type = 'u8', if = 'a == 1' }",
                "{ name = 'yes', type = 'u8', if = 'a == 0' }",
            ],
            (0..20).collect::<Vec<u8>>(),
        );
        assert_eq!(
            places(&f),
            [
                ("a".into(), 0, 1),
                ("b".into(), 3, 4),
                ("far".into(), 10, 11),
                ("c".into(), 4, 5),
                ("sized".into(), 5, 9),
                ("sized.x".into(), 5, 6),
                ("items".into(), 9, 13),
                ("items[0]".into(), 9, 11),
                ("items[0].y".into(), 9, 10),
                ("items[1]".into(), 11, 13),
                ("items[1].y".into(), 11, 12),
                ("d".into(), 13, 14),
                ("yes".into(), 14, 15),
            ]
        );
        assert_eq!(value(&f, "items"), "2 items");
        assert_eq!(f.problem(), None);
        let tree: Vec<_> = f
            .items()
            .iter()
            .map(|x| (x.parent, x.depth, x.group))
            .collect();
        assert_eq!(
            tree[6..9],
            [(None, 0, true), (Some(6), 1, true), (Some(7), 2, false)]
        );
    }

    #[test]
    fn a_byte_order_lasts_as_long_as_its_group() {
        let word = |name: &str| format!("{{ name = '{name}', type = 'u16' }}");
        let f = entries(
            &[
                "{ name = 'g', fields = [{ endian = 'big' }, { name = 'x', type = 'u16' }] }",
                &word("a"),
                "{ fields = [{ endian = 'big' }] }",
                &word("b"),
                "{ name = 'h', endian = 'little', fields = [{ name = 'x', type = 'u16' }] }",
                &word("c"),
                "{ name = 'r', repeat = 2, fields = [{ name = 'x', type = 'u16' }, { endian = 'little' }] }",
            ],
            [0, 1].repeat(7),
        );
        assert_eq!(value(&f, "g.x"), "1");
        assert_eq!(value(&f, "a"), "256");
        assert_eq!(value(&f, "b"), "1");
        assert_eq!(value(&f, "h.x"), "256");
        assert_eq!(value(&f, "c"), "1");
        assert_eq!(value(&f, "r[0].x"), "1");
        assert_eq!(value(&f, "r[1].x"), "1");
    }

    #[test]
    fn show_sees_the_fields_of_its_group() {
        let chunk = |show: &str| {
            format!(
                "{{ name = 'g', show = '{show}', fields = [{{ name = 't', type = 'ascii[2]' }}, {{ name = 'n', type = 'u32' }}] }}"
            )
        };
        let f = entries(&[&chunk("t")], *b"ab\x01\0\0\0");
        assert_eq!(value(&f, "g"), "ab");
        let f = entries(&[&chunk("n * 2")], *b"ab\x02\0\0\0");
        assert_eq!(value(&f, "g"), "4");
        // Also when a field after them failed.
        let f = entries(&[&chunk("t")], *b"ab\x01");
        assert_eq!(value(&f, "g"), "ab");
        assert_problem(&f, 2, "`n` runs past");
        // A second failure is not reported over the first.
        let f = entries(&[&chunk("missing")], *b"ab\x01");
        assert_eq!(value(&f, "g"), "");
        assert_problem(&f, 2, "`n` runs past");
        // By itself it is one.
        let f = entries(
            &[&chunk("missing"), "{ name = 'z', type = 'u8' }"],
            *b"ab\x01\0\0\0\0",
        );
        assert_problem(&f, 2, "`missing`");
        assert!(!paths(&f).contains(&"z".into()));
    }

    #[test]
    fn show_of_a_path_is_the_displayed_value() {
        let shown = |show: &str| {
            let group = format!(
                "{{ name = 'g', show = '{show}', fields = [\
                 {{ name = 'type', type = 'u8', values = {{ 1 = 'LOAD' }} }}, \
                 {{ name = 'flags', type = 'u16', hex = true }}, \
                 {{ name = 'list', type = 'u8[3]' }}, \
                 {{ name = 'real', type = 'f32' }}, \
                 {{ name = 'header', show = 'type', fields = [{{ name = 'kind', type = 'u8', values = {{ 2 = 'EXEC' }} }}] }}, \
                 {{ name = 'bare', fields = [] }}, \
                 {{ name = 'cut', type = 'bytes[9]' }}] }}"
            );
            let mut data = vec![1, 0, 0x20, 1, 2, 3];
            data.extend(1.5f32.to_le_bytes());
            data.extend([2, 0xab]);
            entries(&[&group], data)
        };
        for (show, want) in [
            ("type", "LOAD (1)"),
            ("(type)", "LOAD (1)"),
            ("flags", "0x2000"),
            ("list", "1, 2, 3"),
            ("real", "1.5"),
            ("header.kind", "EXEC (2)"),
            ("header", "LOAD (1)"),
            ("bare", ""),
            ("cut", "ab"),
            ("type + 0", "1"),
            ("flags + 0", "8192"),
        ] {
            let f = shown(show);
            assert_eq!(value(&f, "g"), want, "{show}");
            assert_problem(&f, 2, "`cut` runs past");
        }
    }

    #[test]
    fn names_are_looked_up_outward() {
        let f = entries(
            &[
                "{ name = 'n', type = 'u8' }",
                "{ name = 'g', fields = [{ name = 'n', type = 'u8' }, { name = 'inner', type = 'bytes[n]' }] }",
                "{ name = 'a', repeat = 2, fields = [{ name = 'b', type = 'bytes[index + 1]' }] }",
                "{ name = 'outer', type = 'bytes[n]' }",
                "{ name = 'h', show = 'start', fields = [{ name = 'x', type = 'u8', if = 'here == 8 && filesize == 12' }] }",
                "{ name = 'p', show = 'a[1].b == a[1].b && g.n == 2', fields = [] }",
                "{ name = 'twice', type = 'u8' }",
                "{ name = 'twice', type = 'u8' }",
                "{ name = 'last', show = 'twice', fields = [] }",
            ],
            *b"\x01\x02ab\x00\x00\x01c\x00\x00\x07\x08",
        );
        assert_eq!(value(&f, "g.inner"), "61 62");
        assert_eq!(value(&f, "a[0].b"), "00");
        assert_eq!(value(&f, "a[1].b"), "00 01");
        assert_eq!(value(&f, "outer"), "63");
        assert_eq!(value(&f, "p"), "1");
        assert_eq!(value(&f, "last"), "7");
        assert_eq!(f.problem(), None, "{f:?}");
        assert_eq!(value(&f, "h"), "8");

        for (expr, part) in [
            ("nothing", "`nothing`"),
            ("g", "group"),
            ("g.nothing", "`nothing`"),
            ("g[0]", "`g`"),
            ("a.b", "`b`"),
            ("a[2].b", "no item 2"),
            ("a[-1].b", "negative"),
            ("n.x", "`x`"),
            ("index", "`index`"),
            ("list", "list"),
            ("real", "float"),
        ] {
            let skip = format!("{{ skip = '{expr}' }}");
            let f = entries(
                &[
                    "{ name = 'n', type = 'u8' }",
                    "{ name = 'g', fields = [{ name = 'n', type = 'u8' }] }",
                    "{ name = 'a', repeat = 2, fields = [{ name = 'b', type = 'u8' }] }",
                    "{ name = 'list', type = 'u8[2]' }",
                    "{ name = 'real', type = 'f32' }",
                    &skip,
                ],
                vec![0; 20],
            );
            assert_problem(&f, 7, part);
        }
    }

    #[test]
    fn operators_give_numbers() {
        let cases = [
            ("7 + 3 * 2 - 1", "12"),
            ("7 / -2", "-3"),
            ("7 % 3", "1"),
            ("1 << 4 >> 1", "8"),
            ("6 & 3 | 8", "10"),
            ("2 == 2", "1"),
            ("2 != 2", "0"),
            ("1 < 2", "1"),
            ("2 <= 1", "0"),
            ("2 > 1", "1"),
            ("1 >= 2", "0"),
            ("'ab' < 'b'", "1"),
            ("t == 'xy'", "1"),
            ("t != 'x'", "1"),
            ("!5", "0"),
            ("!0", "1"),
            ("2 && 3", "1"),
            ("0 || 7", "1"),
            ("0 && missing", "0"),
            ("1 || missing", "1"),
            ("-(3)", "-3"),
            ("'a\\x01'", "a."),
        ];
        for (expr, want) in cases {
            let show = format!("{{ name = 'g', show = \"\"\"{expr}\"\"\", fields = [] }}");
            let show = show.replace("\\x", "\\\\x");
            let f = entries(&["{ name = 't', type = 'ascii[2]' }", &show], *b"xy");
            assert_eq!(f.problem(), None, "{expr}");
            assert_eq!(value(&f, "g"), want, "{expr}");
        }
        let max = i128::MAX.to_string();
        for (expr, part) in [
            ("1 / 0", "zero"),
            ("1 % 0", "zero"),
            (&format!("{max} + 1")[..], "too large"),
            (&format!("{max} * 2"), "too large"),
            (&format!("-{max} - 2"), "too large"),
            (&format!("-(-{max} - 1)"), "too large"),
            ("1 << 127", "too large"),
            ("1 << 200", "too large"),
            ("1 << -1", "too large"),
            ("1 >> -1", "too large"),
            ("1 == 'a'", "compare"),
            ("'a' + 1", "text"),
            ("!'a'", "text"),
        ] {
            let skip = format!("{{ skip = \"{expr}\" }}");
            assert_problem(&entries(&[&skip], []), 2, part);
        }
    }

    #[test]
    fn negative_numbers_are_failures() {
        for entry in [
            "{ name = 'a', type = 'bytes[0 - 1]' }",
            "{ name = 'a', type = 'u8[0 - 1]' }",
            "{ name = 'a', type = 'u8', at = -1 }",
            "{ name = 'a', fields = [], size = -1 }",
            "{ name = 'a', fields = [], repeat = -1 }",
            "{ skip = -1 }",
        ] {
            assert_problem(&entries(&[entry], vec![0; 4]), 2, "negative");
        }
        for (entry, part) in [
            ("{ skip = 5 }", "past the end"),
            ("{ name = 'a', type = 'u8', at = 5 }", "past the end"),
            (
                "{ name = 'a', type = 'u8[0xffffffffffffffff]' }",
                "past the end",
            ),
            (
                "{ name = 'a', type = 'bytes[0x10000000000000000]' }",
                "too large",
            ),
        ] {
            assert_problem(&entries(&[entry], vec![0; 4]), 2, part);
        }
        let f = entries(
            &["{ skip = 4 }", "{ name = 'e', fields = [], at = 4 }"],
            vec![0; 4],
        );
        assert_eq!(f.problem(), None);
    }

    #[test]
    fn repeats_end() {
        let byte = "fields = [{ name = 'x', type = 'u8' }]";
        let group = |keys: &str| format!("{{ name = 'g', {keys}, {byte} }}");
        let f = entries(&[&group("repeat = 3")], [1, 2, 3, 4]);
        assert_eq!(value(&f, "g"), "3 items");
        assert_eq!(f.problem(), None);
        let f = entries(&[&group("repeat = 0")], [1]);
        assert_eq!(places(&f), [("g".into(), 0, 0)]);
        assert_eq!(value(&f, "g"), "0 items");
        let f = entries(&[&group("repeat = 1")], [1]);
        assert_eq!(value(&f, "g"), "1 item");

        let f = entries(&[&group("repeat = true")], [1, 2, 3]);
        assert_eq!(value(&f, "g"), "3 items");
        assert_eq!(f.problem(), None);
        let inner = group("repeat = true");
        let sized = format!("{{ name = 's', size = 2, fields = [{inner}] }}");
        let f = entries(&[&sized, "{ name = 'z', type = 'u8' }"], [1, 2, 3]);
        assert_eq!(value(&f, "s.g"), "2 items");
        assert_eq!(value(&f, "z"), "3");
        assert_eq!(f.problem(), None);

        let f = entries(
            &[&group("until = 'x == 0'"), "{ name = 'z', type = 'u8' }"],
            [5, 0, 9],
        );
        assert_eq!(value(&f, "g"), "2 items");
        assert_eq!(value(&f, "z"), "9");
        assert_eq!(f.problem(), None);

        let f = entries(&["{ name = 'g', repeat = true, fields = [] }"], [1]);
        assert_eq!(value(&f, "g"), "1 item");
        assert_problem(&f, 2, "no bytes");
        // With `until` or a number, items may take none.
        for (keys, items) in [
            ("until = 'index == 9'", "10 items"),
            ("repeat = 3", "3 items"),
        ] {
            let empty = format!("{{ name = 'g', {keys}, fields = [] }}");
            let f = entries(&[&empty], [1]);
            assert_eq!((value(&f, "g"), f.problem()), (items, None), "{keys}");
        }
        let f = entries(&["{ name = 'g', until = 0, fields = [] }"], [1]);
        assert_eq!(f.items().len(), 200_000);
        assert_problem(&f, 2, "200000 fields");
    }

    #[test]
    fn a_linked_list_is_followed_with_at() {
        let node = "{ name = 'value', type = 'u8' }, { name = 'next', type = 'u8' }";
        let chain = format!(
            "{{ name = 'chain', until = 'next == 0', fields = [\
             {{ if = 'index == 0', at = 0, fields = [{node}] }}, \
             {{ if = 'index != 0', at = 'chain[index - 1].next', fields = [{node}] }}] }}"
        );
        let f = entries(&[&chain], [10, 4, 30, 0, 20, 2]);
        assert_eq!(f.problem(), None);
        assert_eq!(value(&f, "chain"), "3 items");
        assert_eq!(value(&f, "chain[1].value"), "20");
        assert_eq!(value(&f, "chain[2].value"), "30");
        // A loop in the list ends at a limit.
        let f = entries(&[&chain], [10, 2, 20, 2]);
        assert_problem(&f, 2, "200000 fields");
    }

    #[test]
    fn a_group_can_be_named_from_inside() {
        let inner = "{ name = 's', type = 'u8' }, { skip = 'h.s' }, { name = 'z', type = 'u8' }";
        for keys in ["", "repeat = 1,"] {
            let used = if keys.is_empty() {
                inner.into()
            } else {
                inner.replace("h.s", "h[0].s")
            };
            let group = format!("{{ name = 'h', {keys} fields = [{used}] }}");
            let f = entries(&[&group], [1, 0, 7]);
            assert_eq!(f.problem(), None, "{keys}");
            assert_eq!(f.items().last().map(|x| x.value.as_str()), Some("7"));
        }
    }

    #[test]
    fn a_limit_is_told_after_an_earlier_failure() {
        let many = "{ name = 'g', repeat = 1000000, fields = [] }";
        let f = entries(&["{ at = 0, fields = [{ skip = '1 / 0' }] }", many], []);
        assert_problem(&f, 2, "division by zero");
        assert!(
            problem(&f).contains("; line 3: more than 200000 fields"),
            "{f:?}"
        );
    }

    /// Long literals take many steps at once; cancelling is still noticed.
    #[test]
    fn cancelling_is_noticed_between_long_steps() {
        // With the others, the steps of one item come to exactly 1024.
        let text = "a".repeat(1020 * CONTENTS as usize);
        let t = parse(&format!(
            "fields = [{{ name = 'g', repeat = 100, fields = [{{ skip = 0, if = \"'{text}' == 'b'\" }}] }}]"
        ));
        let snap = snapshot(MemSource(Vec::new()));
        assert!(execute(&t, &snap, &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn loading_blocks_is_limited() {
        let find = "{ skip = 0, if = \"find('a', 1)\" }";
        let scattered = format!(
            "{{ name = 'g', repeat = 1000000, fields = [{{ at = 'index * {BLOCK}', fields = [{find}] }}] }}"
        );
        let (snap, read) = endless(b'a');
        let began = Instant::now();
        let f = over(&parse(&format!("fields = [\n{scattered},\n]")), &snap);
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_problem(&f, 2, "5000000 steps");
        assert!(read.load(Ordering::Relaxed) <= 1 << 30);
    }

    #[test]
    fn a_repeated_group_applies_at_once_and_size_each_time() {
        let f = entries(
            &[
                "{ name = 'g', at = 'here + 2', repeat = 2, size = 'index + 1', show = 'index', fields = [] }",
                "{ name = 'z', type = 'u8' }",
            ],
            vec![0; 8],
        );
        assert_eq!(
            places(&f),
            [
                ("g".into(), 2, 5),
                ("g[0]".into(), 2, 3),
                ("g[1]".into(), 3, 5),
                ("z".into(), 0, 1),
            ]
        );
        assert_eq!(value(&f, "g[1]"), "1");
    }

    #[test]
    fn finds_text() {
        let data = b"..ab....ab..".to_vec();
        let at = |expr: &str| {
            let show = format!("{{ name = 'g', show = \"{expr}\", fields = [] }}");
            entries(&["{ skip = 3 }", &show], data.clone())
        };
        for (expr, want) in [
            ("find('ab', 100)", "8"),
            ("find('b', 100)", "3"),
            ("find('ab', 7)", "8"),
            ("rfind('ab', 100)", "8"),
            ("rfind('ab', 4)", "8"),
            ("rfind('.a', 100)", "7"),
            ("find('', 0)", "3"),
            ("rfind('', 0)", "12"),
        ] {
            let f = at(expr);
            assert_eq!(f.problem(), None, "{expr}");
            assert_eq!(value(&f, "g"), want, "{expr}");
        }
        for (expr, part) in [
            ("find('ab', 6)", "not found"),
            ("rfind('ab', 3)", "not found"),
            ("find('x', 100)", "not found"),
            ("rfind('abc', 1)", "not found"),
            ("find('ab', -1)", "negative"),
            ("find(1, 2)", "number"),
        ] {
            assert_problem(&at(expr), 3, part);
        }
    }

    #[test]
    fn finds_text_across_blocks() {
        let block = BLOCK as usize;
        let mut data = vec![b'.'; 3 * block];
        data[block - 2..block + 2].copy_from_slice(b"WXYZ");
        data[2 * block - 2..2 * block + 2].copy_from_slice(b"ABCD");
        let n = data.len();
        for (expr, want) in [
            ("find('ABCD', filesize)", 2 * block - 2),
            ("find('WXYZ', filesize)", block - 2),
            ("rfind('ABCD', filesize)", 2 * block - 2),
            ("rfind('WXYZ', filesize)", block - 2),
            ("rfind('WXYZ', filesize - 5)", block - 2),
        ] {
            let show = format!("{{ name = 'g', show = \"{expr}\", fields = [] }}");
            let f = entries(&[&show], data.clone());
            assert_eq!(value(&f, "g"), want.to_string(), "{expr} {n}");
        }
        // cstr is a search too.
        data[block + 10] = 0;
        let f = entries(
            &[
                "{ name = 's', type = 'cstr' }",
                "{ name = 'z', type = 'u8' }",
            ],
            data,
        );
        assert_eq!(places(&f)[0], ("s".into(), 0, block as u64 + 11));
        assert_eq!(f.problem(), None);
    }

    #[test]
    fn failures_stay_inside_at_and_size() {
        let bad =
            "{ name = 'ok', type = 'u8' }, { skip = '1 / 0' }, { name = 'lost', type = 'u8' }";
        let after = "{ name = 'after', type = 'u8' }";
        for (keys, contained) in [("at = 0", true), ("size = 8", true), ("if = 1", false)] {
            let group = format!("{{ name = 'g', {keys}, fields = [{bad}] }}");
            let f = entries(&[&group, after], vec![0; 16]);
            assert_problem(&f, 2, "zero");
            let mut want = vec!["g".to_string(), "g.ok".into()];
            want.extend(contained.then(|| "after".into()));
            assert_eq!(paths(&f), want, "{keys}");
            // Through any number of groups without either.
            let outer = format!(
                "{{ name = 'o', {keys}, fields = [{{ name = 'i', fields = [{bad}] }}, {after}] }}"
            );
            let f = entries(&[&outer, after], vec![0; 16]);
            let mut want = vec!["o".to_string(), "o.i".into(), "o.i.ok".into()];
            want.extend(contained.then(|| "after".into()));
            assert_eq!(paths(&f), want, "{keys}");
        }
        let bundle = format!("{{ at = 4, fields = [{bad}] }}");
        let f = entries(&[&bundle, after], vec![0; 16]);
        assert_eq!(paths(&f), ["ok", "after"]);
        // A field placed with `at` that is cut.
        let f = entries(
            &["{ name = 'w', type = 'u32', at = 14 }", after],
            vec![0; 16],
        );
        assert_eq!(paths(&f), ["w", "after"]);
        // Each item of a sized repeat stands alone, also for `until`.
        let items = format!("{{ name = 'r', repeat = 2, size = 4, fields = [{bad}] }}");
        let f = entries(&[&items, after], vec![0; 16]);
        assert_eq!(
            paths(&f),
            ["r", "r[0]", "r[0].ok", "r[1]", "r[1].ok", "after"]
        );
        let items = format!("{{ name = 'r', until = 'lost', size = 4, fields = [{bad}] }}");
        let f = entries(&[&items], vec![0; 8]);
        assert_eq!(value(&f, "r"), "2 items");
        // The first failure is the one reported.
        let f = entries(
            &[
                "{ at = 0, fields = [{ skip = 'first' }] }",
                "{ skip = 'second' }",
            ],
            [],
        );
        assert_problem(&f, 2, "`first`");
    }

    #[test]
    fn a_size_past_the_end_is_not_contained() {
        let group = "{ name = 'g', size = 8, fields = [{ name = 'x', type = 'u8' }] }";
        let f = entries(&[group, "{ name = 'z', type = 'u8' }"], vec![0; 4]);
        assert_eq!(paths(&f), ["g", "g.x"]);
        assert_eq!((f.items()[0].end, f.items()[0].cut), (4, true));
        assert_problem(&f, 2, "`g` runs past");
        let outer = format!("{{ name = 'o', at = 0, fields = [{group}] }}");
        let f = entries(&[&outer, "{ name = 'z', type = 'u8' }"], vec![0; 4]);
        assert_eq!(value(&f, "z"), "0");
    }

    #[test]
    fn fields_past_the_end_are_cut() {
        let f = entries(&["{ skip = 1 }", "{ name = 'a', type = 'u32' }"], [0, 1, 2]);
        let a = &f.items()[0];
        assert_eq!((a.start, a.end, a.cut, a.value.as_str()), (1, 3, true, ""));
        assert_problem(&f, 3, "`a` runs past the end");

        let sized = "{ name = 's', size = 2, fields = [{ name = 'a', type = 'u32' }] }";
        let f = entries(&[sized, "{ name = 'z', type = 'u8' }"], [0; 8]);
        assert_eq!((f.items()[1].end, f.items()[1].cut), (2, true));
        assert_eq!(value(&f, "z"), "0");
        assert_problem(&f, 2, "`a` runs past");

        for (ty, want) in [
            ("bytes[9]", "61 62 63"),
            ("ascii[9]", "abc"),
            ("utf8[9]", "abc"),
            ("cstr", "abc"),
            ("u16[9]", "25185"),
        ] {
            let field = format!("{{ name = 'a', type = '{ty}' }}");
            let f = entries(&[&field], *b"abc");
            let a = &f.items()[0];
            assert_eq!((a.end, a.cut, a.value.as_str()), (3, true, want), "{ty}");
            assert_problem(&f, 2, "runs past");
        }
        // Nothing left at all.
        let f = entries(&["{ name = 'a', type = 'u8' }"], []);
        assert_eq!((f.items()[0].end, f.items()[0].cut), (0, true));
        // A cut number has no value.
        let group = "{ name = 'g', show = 'a', fields = [{ name = 'a', type = 'u32' }] }";
        assert_eq!(value(&entries(&[group], [1]), "g"), "");
    }

    #[test]
    fn groups_are_limited_to_32() {
        let mut body = Vec::new();
        for _ in 0..33 {
            body = vec![Entry {
                line: 1,
                cond: None,
                at: None,
                kind: Kind::Group(Group {
                    name: "g".into(),
                    repeat: Repeat::Times(crate::template::Expr::Int(1)),
                    size: None,
                    endian: None,
                    show: None,
                    body,
                }),
            }];
        }
        let mut t = parse("fields = []");
        t.body = body;
        let f = over(&t, &snapshot(MemSource(vec![0])));
        assert_eq!(f.items().len(), 64);
        assert_problem(&f, 1, "32 nested groups");
    }

    /// Deep templates fit the stack of a thread in a debug build.
    #[test]
    fn deep_templates_fit_the_stack() {
        let mut expr = "0".to_string();
        for _ in 0..64 {
            expr = format!("g[{expr}]");
        }
        let nots = "!".repeat(64) + "1";
        // TOML itself limits how deep this goes.
        let nested = |groups: usize, bundles: usize| {
            let leaf = format!("{{ skip = 0, if = '{nots}' }}, {{ skip = '{expr}' }}");
            let open = "{ name = 'g', repeat = 1, fields = [".repeat(groups)
                + &"{ fields = [".repeat(bundles);
            format!("fields = [{open}{leaf}{}]", "] }".repeat(groups + bundles))
        };
        let most = |groups: usize| {
            let fits = (0..200).take_while(|&b| Template::parse(&nested(groups, b)).is_ok());
            nested(groups, fits.count() - 1)
        };
        for text in [most(0), most(32)] {
            let run = start(Arc::new(parse(&text)), snapshot(MemSource(vec![0])));
            let fields = run.events.recv_timeout(Duration::from_secs(20)).unwrap();
            assert!(fields.unwrap().problem().is_some());
        }
    }

    /// An endless file of one byte that counts what is read.
    struct Endless {
        byte: u8,
        read: Arc<AtomicU64>,
        delay: Duration,
    }

    impl ByteSource for Endless {
        fn len(&self) -> u64 {
            1 << 40
        }
        fn read_exact_at(&self, _: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.read.fetch_add(buf.len() as u64, Ordering::Relaxed);
            std::thread::sleep(self.delay);
            buf.fill(self.byte);
            Ok(())
        }
    }

    fn endless(byte: u8) -> (Snapshot, Arc<AtomicU64>) {
        let read = Arc::new(AtomicU64::new(0));
        let source = Endless {
            byte,
            read: read.clone(),
            delay: Duration::ZERO,
        };
        (snapshot(source), read)
    }

    #[test]
    fn limits_hold() {
        let many =
            "{ name = 'g', repeat = '0xffffffffffffffff', fields = [{ name = 'x', type = 'u8' }] }";
        let nested = "{ name = 'g', repeat = '0xffffffffffffffff', fields = [{ name = 'h', repeat = '0xffffffffffffffff', fields = [{ skip = 0 }] }] }";
        let busy = format!(
            "{{ name = 'g', repeat = '0xffffffffffffffff', fields = [{}] }}",
            ["{ skip = 0 }"; 100].join(", ")
        );
        for (entry, byte, part, searched) in [
            (many, 0, "200000 fields", false),
            (nested, 0, "200000 fields", false),
            (&busy[..], 0, "5000000 steps", false),
            (
                "{ skip = \"rfind('a', 0xffffffffffff)\" }",
                0,
                "64 MiB",
                true,
            ),
            (
                "{ skip = \"find('a', 0xffffffffffff)\" }",
                0,
                "64 MiB",
                true,
            ),
            ("{ name = 's', type = 'cstr' }", 1, "64 MiB", true),
        ] {
            let (snap, read) = endless(byte);
            let began = Instant::now();
            let f = over(&parse(&format!("fields = [\n{entry},\n]")), &snap);
            assert!(began.elapsed() < Duration::from_secs(5), "{entry:.80}");
            assert_problem(&f, 2, part);
            assert!(f.items().len() <= 200_000, "{entry:.80}");
            if part == "200000 fields" {
                assert_eq!(f.items().len(), 200_000);
            }
            if searched {
                // One block more for reading the contents of a `cstr`.
                assert!(read.load(Ordering::Relaxed) <= (64 << 20) + BLOCK);
            }
        }
    }

    /// Long literals cost steps by their length, not one each.
    #[test]
    fn long_literals_count_as_steps() {
        let text = "a".repeat(1 << 16);
        let group = format!(
            "{{ name = 'g', repeat = 1000000, fields = [{{ skip = 0, if = \"'{text}' == 'b'\" }}] }}"
        );
        assert_problem(&entries(&[&group], []), 2, "5000000 steps");
    }

    #[test]
    fn limits_end_the_whole_run() {
        let (snap, _) = endless(0);
        let text = "fields = [\n{ at = 0, fields = [{ skip = \"find('a', 0xffffffffffff)\" }] },\n{ name = 'z', type = 'u8' },\n]";
        let f = over(&parse(text), &snap);
        assert_problem(&f, 2, "64 MiB");
        assert!(f.items().is_empty());
    }

    #[test]
    fn large_fields_are_not_read() {
        for ty in [
            "bytes[filesize]",
            "ascii[filesize]",
            "utf8[filesize]",
            "u64[filesize / 8]",
        ] {
            let (snap, read) = endless(0);
            let text = format!("fields = [{{ name = 'a', type = '{ty}' }}]");
            let f = over(&parse(&text), &snap);
            assert_eq!((f.problem(), f.items()[0].end), (None, 1 << 40), "{ty}");
            assert!(read.load(Ordering::Relaxed) < 1 << 20, "{ty}");
        }
    }

    #[test]
    fn reads_the_edited_document_and_reports_read_errors() {
        let mut doc = Document::new(Arc::new(MemSource(vec![2, 3])));
        doc.insert(0, &[1]);
        let t = Arc::new(parse("fields = [{ name = 'a', type = 'u8[3]' }]"));
        let run = start(t.clone(), doc.snapshot());
        let fields = run.events.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(fields.unwrap().items()[0].value, "1, 2, 3");

        struct Broken;
        impl ByteSource for Broken {
            fn len(&self) -> u64 {
                8
            }
            fn read_exact_at(&self, _: u64, _: &mut [u8]) -> std::io::Result<()> {
                Err(std::io::Error::other("unplugged"))
            }
        }
        let run = start(t, snapshot(Broken));
        let got = run.events.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(got, Err("unplugged".into()));
    }

    #[test]
    fn dropping_cancels() {
        let read = Arc::new(AtomicU64::new(0));
        let source = Arc::new(Endless {
            byte: 0,
            read: read.clone(),
            delay: Duration::from_millis(5),
        });
        let snap = Document::new(source.clone()).snapshot();
        let text = "fields = [{ skip = \"find('a', filesize)\" }]";
        let run = start(Arc::new(parse(text)), snap);
        let began = Instant::now();
        while read.load(Ordering::Relaxed) == 0 {
            assert!(began.elapsed() < Duration::from_secs(5), "not started");
            std::thread::yield_now();
        }
        drop(run);
        let began = Instant::now();
        // The thread drops its snapshot when it ends.
        while Arc::strong_count(&source) > 1 {
            assert!(began.elapsed() < Duration::from_secs(1), "still running");
            std::thread::yield_now();
        }
    }

    fn entry() -> impl Strategy<Value = String> {
        let expr = proptest::sample::select(vec![
            "0",
            "1",
            "2",
            "-1",
            "0xffffffffffffffff",
            "a",
            "a * a",
            "g.a",
            "g[index].a",
            "here",
            "start + 1",
            "index",
            "filesize - 3",
            "find('a', 9)",
            "rfind(a, filesize)",
            "a == 'a'",
            "1 / a",
        ]);
        let ty = proptest::sample::select(vec![
            "u8",
            "i16",
            "u24",
            "u32",
            "u64",
            "f32",
            "bytes[a]",
            "ascii[3]",
            "utf8[here]",
            "cstr",
            "u16[a]",
        ]);
        let field = (ty, proptest::option::of(expr.clone())).prop_map(|(ty, at)| {
            let at = at.map_or(String::new(), |e| format!(", at = \"{e}\""));
            format!("{{ name = 'a', type = '{ty}'{at} }}")
        });
        let skip = expr.clone().prop_map(|e| format!("{{ skip = \"{e}\" }}"));
        prop_oneof![field, skip].prop_recursive(4, 24, 4, move |inner| {
            let keys = prop_oneof![
                Just(""),
                Just("name = 'g',"),
                Just("name = 'g', repeat = 3,"),
                Just("name = 'g', repeat = true,"),
                Just("name = 'g', until = 'a',"),
            ];
            let extra = proptest::option::of((
                proptest::sample::select(vec!["at", "size", "show", "if"]),
                expr.clone(),
            ));
            (keys, extra, prop::collection::vec(inner, 0..4)).prop_map(|(keys, extra, body)| {
                // A bundle takes neither a size nor a show.
                let extra = extra
                    .filter(|(k, _)| !keys.is_empty() || ["at", "if"].contains(k))
                    .map_or(String::new(), |(k, e)| format!("{k} = \"{e}\","));
                format!("{{ {keys} {extra} fields = [{}] }}", body.join(", "))
            })
        })
    }

    fn check(f: &Fields, len: u64) -> Result<(), TestCaseError> {
        for (i, x) in f.items().iter().enumerate() {
            prop_assert!(x.start <= x.end && x.end <= len, "{:?}", x);
            prop_assert!(x.value.chars().count() <= 64);
            if let Some(parent) = x.parent {
                prop_assert!((parent as usize) < i);
                prop_assert_eq!(x.depth, f.items()[parent as usize].depth + 1);
            }
        }
        f.colours(0..len);
        Ok(())
    }

    proptest! {
        #[test]
        fn never_panics(
            matches in crate::template::parse::tests::value(),
            endian in crate::template::parse::tests::value(),
            fields in prop::collection::vec(crate::template::parse::tests::value(), 0..4),
            bytes in prop::collection::vec(any::<u8>(), 0..64),
        ) {
            let fields = fields.join(", ");
            let text = format!("match = [{matches}]\nendian = {endian}\nfields = [{fields}]\n");
            if let Ok(t) = Template::parse(&text) {
                let len = bytes.len() as u64;
                check(&over(&t, &snapshot(MemSource(bytes))), len)?;
            }
        }

        #[test]
        fn never_panics_on_templates_that_parse(
            fields in prop::collection::vec(entry(), 1..6),
            bytes in prop::collection::vec(prop_oneof![Just(0), Just(1), Just(b'a'), any::<u8>()], 0..48),
        ) {
            let text = format!("fields = [{}]", fields.join(", "));
            let len = bytes.len() as u64;
            check(&over(&parse(&text), &snapshot(MemSource(bytes))), len)?;
        }
    }
}
