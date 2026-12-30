//! Printing a hex dump, without the editor.

use crate::app::hex_column;
use crate::background;
use crate::config::theme::Theme;
use crate::config::{Columns, Config, Layout};
use crate::expr;
use anyhow::{Context, anyhow, bail};
use ratatui::crossterm::terminal;
use ratatui::style::{Color, Modifier, Style};
use std::fs::File;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::Path;

const BUFFER: usize = 64 * 1024;
const RESET: &str = "\x1b[0m";
/// Bytes per row where there is no terminal to fit.
const COLUMNS: u16 = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum When {
    /// In a terminal, unless `NO_COLOR` is set
    #[default]
    Auto,
    Always,
    Never,
}

pub struct Options {
    pub offset: Option<String>,
    pub length: Option<String>,
    pub color: When,
    pub squeeze: bool,
}

/// Prints `file`, or standard input, to standard output.
pub fn run(file: Option<&Path>, mut config: Config, options: Options) -> anyhow::Result<()> {
    let name = file.map_or("standard input".into(), |p| p.display().to_string());
    let (mut input, len) = match file {
        Some(path) => Input::open(path).with_context(|| format!("cannot open {name}"))?,
        None if io::stdin().is_terminal() => {
            bail!("nothing to print: name a file or pipe something in")
        }
        None => (Input::Stream(Box::new(io::stdin().lock())), None),
    };
    let number = |text: &Option<String>, what, default| match text {
        Some(text) => expr::eval_unclamped(text, len).map_err(|e| anyhow!("bad {what}: {e}")),
        None => Ok(default),
    };
    let start = number(&options.offset, "offset", 0)?;
    let length = number(&options.length, "length", u64::MAX)?;
    let unread = || format!("cannot read {name}");
    input.skip(start).with_context(unread)?;

    let in_terminal = io::stdout().is_terminal();
    let colour = match options.color {
        When::Always => true,
        When::Never => false,
        When::Auto => in_terminal && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
    };
    let mut input = input.take(length);
    let mut first = Vec::new();
    // Not with the output on a pipe: a pager reads the same terminal.
    if colour && in_terminal && config.auto_theme {
        // Until something arrives, what feeds a pipe may be using the terminal
        // itself, as sudo does to ask for a password.
        first = read_some(&mut input).with_context(unread)?;
        if first.is_empty() {
            return Ok(());
        }
        let background = background::ask_undisturbed().context("cannot handle signals")?;
        config.set_background(background);
    }
    let width = terminal::size().ok().filter(|&(w, _)| in_terminal && w > 0);
    let digits = config.layout.offsets.digits(len.unwrap_or(0));
    let format = Format {
        columns: columns(&config.layout, digits, width.map(|(w, _)| w)),
        digits,
        layout: config.layout,
        theme: colour.then_some(config.theme),
        squeeze: options.squeeze,
    };
    let out = BufWriter::with_capacity(BUFFER, io::stdout().lock());
    match dump(first.as_slice().chain(input), start, &format, out) {
        Err(Failure::Read(e)) => Err(e).with_context(unread),
        // Whoever was reading has seen enough.
        Err(Failure::Write(e)) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        Err(Failure::Write(e)) => Err(e).context("cannot write the output"),
        Ok(()) => Ok(()),
    }
}

/// Waits for the first bytes; there are none only at the end.
fn read_some(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; BUFFER];
    loop {
        match input.read(&mut buffer) {
            Ok(n) => {
                buffer.truncate(n);
                return Ok(buffer);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

enum Input {
    /// A file of known size.
    File(File, u64),
    Stream(Box<dyn Read>),
}

impl Input {
    /// Opens a file, and says how long it is if that is known.
    fn open(path: &Path) -> io::Result<(Input, Option<u64>)> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if meta.is_dir() {
            return Err(io::Error::new(ErrorKind::IsADirectory, "is a directory"));
        }
        let len = if meta.is_file() {
            meta.len()
        } else {
            // Disks say it this way; pipes and the like fail.
            let end = file.seek(SeekFrom::End(0)).unwrap_or(0);
            if end > 0 {
                file.rewind()?;
            }
            end
        };
        // Files in /proc say 0 and still have something to read.
        Ok(match len {
            0 => (Input::Stream(Box::new(file)), None),
            _ => (Input::File(file, len), Some(len)),
        })
    }

    fn skip(&mut self, n: u64) -> io::Result<()> {
        match self {
            Input::File(file, len) => file.seek(SeekFrom::Start(n.min(*len)))?,
            Input::Stream(stream) => io::copy(&mut stream.take(n), &mut io::sink())?,
        };
        Ok(())
    }
}

impl Read for Input {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Input::File(file, _) => file.read(buf),
            Input::Stream(stream) => stream.read(buf),
        }
    }
}

/// Bytes per row, in a terminal of this width if there is one.
fn columns(layout: &Layout, digits: u16, width: Option<u16>) -> u16 {
    let row = |n| digits + 2 + hex_column(n - 1, layout.group) + 2 + 2 + n;
    match (width, layout.columns) {
        (Some(width), columns) => columns.fit(|n| row(n) <= width),
        (None, Columns::Fixed(n)) => n,
        (None, Columns::Auto) => COLUMNS,
    }
}

pub struct Format {
    /// Bytes per row, at least 1.
    pub columns: u16,
    /// The fewest digits of an offset.
    pub digits: u16,
    pub layout: Layout,
    /// Without one, nothing is coloured.
    pub theme: Option<Theme>,
    /// Whether repeated rows become one `*`.
    pub squeeze: bool,
}

#[derive(Debug)]
pub enum Failure {
    Read(io::Error),
    Write(io::Error),
}

/// Prints everything `input` gives; its first byte is at offset `start`. Each
/// row is out before more input is waited for.
pub fn dump(
    mut input: impl Read,
    start: u64,
    format: &Format,
    out: impl Write,
) -> Result<(), Failure> {
    let columns = usize::from(format.columns);
    let mut printer = Printer::new(format, start, out);
    let mut buffer = vec![0; BUFFER.max(columns)];
    let mut held = 0;
    let failed = loop {
        match input.read(&mut buffer[held..]) {
            Ok(0) => break None,
            Ok(n) => held += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => break Some(e),
        }
        let full = held - held % columns;
        for row in buffer[..full].chunks_exact(columns) {
            printer.row(row).map_err(Failure::Write)?;
        }
        buffer.copy_within(full..held, 0);
        held -= full;
        printer.out.flush().map_err(Failure::Write)?;
    };
    let finished = printer.finish(&buffer[..held]);
    finished.map_err(Failure::Write)?;
    failed.map_or(Ok(()), |e| Err(Failure::Read(e)))
}

struct Printer<'a, W> {
    format: &'a Format,
    paint: Option<Paint>,
    out: W,
    /// The offset of the next row.
    at: u64,
    /// The last row printed.
    last: Vec<u8>,
    /// How many rows after it were the same.
    repeats: u64,
    line: Vec<u8>,
}

impl<'a, W: Write> Printer<'a, W> {
    fn new(format: &'a Format, start: u64, out: W) -> Self {
        Printer {
            format,
            paint: format.theme.as_ref().map(Paint::new),
            out,
            at: start,
            last: Vec::new(),
            repeats: 0,
            line: Vec::new(),
        }
    }

    fn row(&mut self, bytes: &[u8]) -> io::Result<()> {
        let at = self.at;
        self.at = at.saturating_add(bytes.len() as u64);
        if self.format.squeeze && bytes == self.last {
            self.repeats += 1;
            // The first may turn out to be the last row, which is shown.
            if self.repeats == 2 {
                self.star()?;
            }
            return Ok(());
        }
        if self.repeats == 1 {
            self.star()?;
        }
        self.repeats = 0;
        self.last.clear();
        self.last.extend(bytes);
        self.write(at, bytes)
    }

    /// Prints the incomplete row at the end, or the last one if it was left out.
    fn finish(&mut self, rest: &[u8]) -> io::Result<()> {
        if !rest.is_empty() {
            self.row(rest)?;
        } else if self.repeats > 0 {
            let last = std::mem::take(&mut self.last);
            self.write(self.at - last.len() as u64, &last)?;
        }
        self.out.flush()
    }

    fn star(&mut self) -> io::Result<()> {
        self.out.write_all(b"*\n")
    }

    /// Writes the row in one piece, so that Ctrl-C seldom leaves half of one.
    fn write(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        let layout = &self.format.layout;
        let nibbles: &[u8; 16] = if layout.uppercase {
            b"0123456789ABCDEF"
        } else {
            b"0123456789abcdef"
        };
        let paint = self.paint.as_ref();
        let line = &mut self.line;
        line.clear();

        let label = layout.offsets.label(at, self.format.digits);
        match paint {
            Some(p) => line.extend([&p.offset, label.as_str(), RESET].concat().bytes()),
            None => line.extend(label.bytes()),
        }
        spaces(line, 2);

        let mut brush = Brush { paint, now: None };
        let mut x = 0;
        for (i, &b) in (0..).zip(bytes) {
            let column = hex_column(i, layout.group);
            if column > x {
                brush.gap(line);
                spaces(line, column - x);
            }
            brush.byte(line, b);
            line.push(nibbles[usize::from(b >> 4)]);
            line.push(nibbles[usize::from(b & 15)]);
            x = column + 2;
        }
        brush.stop(line);
        let width = hex_column(self.format.columns - 1, layout.group) + 2;
        spaces(line, width - x + 2);
        for &b in bytes {
            brush.byte(line, b);
            line.push(if matches!(b, 0x20..=0x7e) { b } else { b'.' });
        }
        brush.stop(line);
        line.push(b'\n');
        self.out.write_all(line)
    }
}

fn spaces(line: &mut Vec<u8>, n: u16) {
    line.resize(line.len() + usize::from(n), b' ');
}

/// The escape sequences of a theme.
struct Paint {
    offset: String,
    bytes: Vec<ByteStyle>,
}

#[derive(PartialEq)]
struct ByteStyle {
    sequence: String,
    /// Whether it would show on a space.
    on_gaps: bool,
}

impl Paint {
    fn new(theme: &Theme) -> Paint {
        // The terminal keeps its own background.
        let text = Style {
            bg: None,
            ..theme.text
        };
        let of = |byte| {
            let style = text.patch(theme.byte(byte));
            let background = style.bg.is_some_and(|c| c != Color::Reset);
            ByteStyle {
                sequence: sgr(style),
                on_gaps: background || !style.add_modifier.is_empty(),
            }
        };
        Paint {
            offset: sgr(text.patch(theme.offset)),
            bytes: (0..=255).map(of).collect(),
        }
    }
}

/// Changes the style only where the next byte needs another one.
struct Brush<'a> {
    paint: Option<&'a Paint>,
    now: Option<&'a ByteStyle>,
}

impl Brush<'_> {
    fn byte(&mut self, line: &mut Vec<u8>, byte: u8) {
        let next = self.paint.map(|p| &p.bytes[usize::from(byte)]);
        if let Some(style) = next
            && self.now != next
        {
            line.extend(style.sequence.bytes());
            self.now = next;
        }
    }

    fn gap(&mut self, line: &mut Vec<u8>) {
        if self.now.is_some_and(|s| s.on_gaps) {
            self.stop(line);
        }
    }

    fn stop(&mut self, line: &mut Vec<u8>) {
        if self.now.take().is_some() {
            line.extend(RESET.bytes());
        }
    }
}

/// The escape sequence that replaces any style before it with this one.
/// crossterm's own obey `NO_COLOR`, even where colour was asked for.
fn sgr(style: Style) -> String {
    let mut codes = String::from("\x1b[0");
    let modifiers = style.add_modifier;
    for (modifier, code) in [
        (Modifier::BOLD, ";1"),
        (Modifier::DIM, ";2"),
        (Modifier::ITALIC, ";3"),
        (Modifier::UNDERLINED, ";4"),
        (Modifier::SLOW_BLINK, ";5"),
        (Modifier::RAPID_BLINK, ";6"),
        (Modifier::REVERSED, ";7"),
        (Modifier::HIDDEN, ";8"),
        (Modifier::CROSSED_OUT, ";9"),
    ] {
        if modifiers.contains(modifier) {
            codes += code;
        }
    }
    for (color, base) in [(style.fg, 30), (style.bg, 40)] {
        if let Some(color) = color {
            codes += &color_code(color, base);
        }
    }
    codes + "m"
}

/// The code of a colour; `base` is 30 for text and 40 for what is behind it.
fn color_code(color: Color, base: u8) -> String {
    let dark = |n: u8| format!(";{}", base + n);
    let bright = |n: u8| format!(";{}", base + 60 + n);
    match color {
        Color::Reset => String::new(),
        Color::Black => dark(0),
        Color::Red => dark(1),
        Color::Green => dark(2),
        Color::Yellow => dark(3),
        Color::Blue => dark(4),
        Color::Magenta => dark(5),
        Color::Cyan => dark(6),
        Color::Gray => dark(7),
        Color::DarkGray => bright(0),
        Color::LightRed => bright(1),
        Color::LightGreen => bright(2),
        Color::LightYellow => bright(3),
        Color::LightBlue => bright(4),
        Color::LightMagenta => bright(5),
        Color::LightCyan => bright(6),
        Color::White => bright(7),
        Color::Indexed(n) => format!(";{};5;{n}", base + 8),
        Color::Rgb(r, g, b) => format!(";{};2;{r};{g};{b}", base + 8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::theme::builtin;
    use crate::config::{Layout, OffsetBase};
    use ratatui::style::{Color, Style};
    use std::cell::RefCell;
    use std::io::ErrorKind;
    use std::rc::Rc;

    fn format() -> Format {
        Format {
            columns: 16,
            digits: 8,
            layout: Layout::default(),
            theme: None,
            squeeze: true,
        }
    }
    fn print(bytes: &[u8], start: u64, format: &Format) -> String {
        let mut out = Vec::new();
        assert!(dump(bytes, start, format, &mut out).is_ok());
        String::from_utf8(out).unwrap()
    }
    fn plain(bytes: &[u8], start: u64) -> String {
        print(bytes, start, &format())
    }

    #[test]
    fn rows_look_like_the_editor() {
        let elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0Hi";
        let expected = format!(
            "00000200  7f 45 4c 46 02 01 01 00  00 00 00 00 00 00 00 00  .ELF............\n\
             00000210  48 69{}  Hi\n",
            " ".repeat(43)
        );
        assert_eq!(plain(elf, 0x200), expected);
        assert_eq!(plain(b"", 0), "");
    }

    #[test]
    fn repeated_rows_collapse_but_the_last_shows() {
        let starts = |bytes: &[u8]| -> Vec<String> {
            let text = plain(bytes, 0);
            text.lines().map(|l| l.chars().take(8).collect()).collect()
        };
        let tail = [vec![0; 32], vec![b'a'; 16]].concat();
        assert_eq!(starts(&[0; 32]), ["00000000", "00000010"]);
        assert_eq!(starts(&[0; 64]), ["00000000", "*", "00000030"]);
        assert_eq!(starts(&[0; 40]), ["00000000", "*", "00000020"]);
        assert_eq!(starts(&tail), ["00000000", "*", "00000020"]);
    }

    #[test]
    fn no_squeezing_shows_every_row() {
        let format = Format {
            squeeze: false,
            ..format()
        };
        assert_eq!(print(&[0; 64], 0, &format).lines().count(), 4);
    }

    #[test]
    fn layout_settings_apply() {
        let layout = Layout {
            uppercase: true,
            group: 0,
            offsets: OffsetBase::Decimal,
            ..Layout::default()
        };
        let format = Format {
            columns: 4,
            layout,
            ..format()
        };
        let text = print(b"\xab\xcd\xef\x01", 10, &format);
        assert_eq!(text, "00000010  AB CD EF 01  ....\n");
    }

    fn without_colour(text: &str) -> String {
        let mut parts = text.split("\x1b[");
        let first = parts.next().unwrap().to_string();
        parts.fold(first, |all, part| all + part.split_once('m').unwrap().1)
    }

    #[test]
    fn colours_follow_the_byte() {
        let mut theme = builtin("catppuccin").unwrap();
        theme.zero = Style::new().fg(Color::Rgb(1, 2, 3));
        let format = Format {
            theme: Some(theme),
            ..format()
        };
        let text = print(b"\0", 0, &format);
        assert!(text.contains("\x1b[0;38;2;1;2;3m00"), "{text:?}");
        let all: Vec<u8> = (0..=255).chain([7; 64]).collect();
        let text = print(&all, 0, &format);
        assert!(text.lines().all(|l| l == "*" || l.ends_with("\x1b[0m")));
        assert_eq!(without_colour(&text), plain(&all, 0));
        // Only the bytes are coloured, never what is behind them.
        assert!(!text.contains("48;2;"), "{text:?}");
    }

    #[test]
    fn underlines_do_not_cross_gaps() {
        let format = Format {
            theme: builtin("mono"),
            ..format()
        };
        let text = print(b"  ", 0, &format);
        assert!(text.contains("20\x1b[0m \x1b["), "{text:?}");
    }

    /// Gives a few bytes at a time, and notes what was printed before each.
    struct Slow<'a> {
        left: &'a [u8],
        out: Rc<RefCell<Vec<u8>>>,
        lines_before: Rc<RefCell<Vec<(usize, usize)>>>,
        total: usize,
        then: Option<ErrorKind>,
    }
    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let given = self.total - self.left.len();
            let lines = self.out.borrow().iter().filter(|&&b| b == b'\n').count();
            self.lines_before.borrow_mut().push((given, lines));
            if self.left.is_empty()
                && let Some(kind) = self.then.take()
            {
                return Err(kind.into());
            }
            let n = self.left.len().min(5);
            buf[..n].copy_from_slice(&self.left[..n]);
            self.left = &self.left[n..];
            Ok(n)
        }
    }
    struct Shared(Rc<RefCell<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    type Slowly = (Result<(), Failure>, String, Vec<(usize, usize)>);
    fn slowly(bytes: &[u8], then: Option<ErrorKind>) -> Slowly {
        let out = Rc::new(RefCell::new(Vec::new()));
        let lines_before = Rc::default();
        let slow = Slow {
            left: bytes,
            out: out.clone(),
            lines_before: Rc::clone(&lines_before),
            total: bytes.len(),
            then,
        };
        // Buffered, so that only a flush lets anything through.
        let shared = io::BufWriter::new(Shared(out.clone()));
        let result = dump(slow, 0, &format(), shared);
        let text = String::from_utf8(out.borrow().clone()).unwrap();
        (result, text, lines_before.take())
    }

    #[test]
    fn rows_show_before_the_next_read() {
        let bytes: Vec<u8> = (0..50).collect();
        let (result, text, lines_before) = slowly(&bytes, None);
        assert!(result.is_ok());
        assert_eq!(text, plain(&bytes, 0));
        assert!(lines_before.contains(&(20, 1)), "{lines_before:?}");
        assert!(lines_before.contains(&(35, 2)), "{lines_before:?}");
    }

    #[test]
    fn a_failed_read_keeps_what_came_before() {
        let bytes: Vec<u8> = (0..20).collect();
        let (result, text, _) = slowly(&bytes, Some(ErrorKind::Other));
        assert!(matches!(result, Err(Failure::Read(_))));
        assert_eq!(text, plain(&bytes, 0));
    }

    #[test]
    fn interrupted_reads_are_retried() {
        let (result, text, _) = slowly(b"hexru", Some(ErrorKind::Interrupted));
        assert!(result.is_ok());
        assert_eq!(text, plain(b"hexru", 0));
    }
}
