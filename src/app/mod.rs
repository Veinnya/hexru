//! Application state and behaviour.

pub mod action;
pub mod clipboard;
mod commands;
mod compare;
mod edit;
mod input;
mod line;
mod lists;
mod marks;
mod minimap;
mod template;

use crate::config::Config;
use crate::config::keymap::Lookup;
use crate::document::Document;
use crate::document::save::{FileStamp, SaveMethod};
use crate::document::source::{ByteSource, FileSource};
use crate::expr::{self, ExprCtx};
use crate::inspect::Endian;
use crate::search::{self, Direction, Pattern, Scan, ScanEvent};
use action::{Action, Mode};
use anyhow::{Context, anyhow};
use clipboard::{Clipboard, SystemClipboard};
pub use compare::Other;
use line::Line;
use lists::Strings;
use marks::Remembered;
use minimap::Minimap;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use template::Templates;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Hex,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub error: bool,
}

#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    pub readonly: bool,
    /// An offset expression to start at.
    pub offset: Option<String>,
    /// A second file to compare with.
    pub diff: Option<PathBuf>,
    /// Where bookmarks are remembered; `None` remembers nothing.
    pub state_dir: Option<PathBuf>,
    /// The user's folder of templates.
    pub templates: Option<PathBuf>,
}

/// What happens when the user agrees to a prompt.
enum Confirmed {
    Quit,
    Save {
        path: PathBuf,
        method: SaveMethod,
        then_quit: bool,
    },
}

struct Confirm {
    prompt: String,
    then: Confirmed,
}

/// What a running scan looks for.
#[derive(Clone, Copy)]
enum Target {
    Pattern,
    Difference,
}

struct ActiveScan {
    scan: Scan,
    target: Target,
    from: u64,
    direction: Direction,
    scanned: u64,
    total: u64,
}

struct Viewport {
    rows: u16,
    columns: u16,
    hex: Rect,
    text: Rect,
}

pub struct App {
    pub doc: Document,
    pub path: PathBuf,
    pub readonly: bool,
    pub mode: Mode,
    pub pane: Pane,
    pub cursor: u64,
    /// First visible offset, always at the start of a row.
    pub top: u64,
    pub config: Config,
    other: Option<compare::Other>,
    /// Goes up with every second file opened or closed.
    opened: u64,
    /// The hex and text areas of the second file.
    other_view: (Rect, Rect),
    /// The comparison was last drawn without room for the text columns.
    text_hidden: bool,
    /// The file as last read or written, to notice outside changes.
    stamp: Option<FileStamp>,
    /// Where the selection started.
    anchor: Option<u64>,
    /// The first digit of the byte under the cursor has been typed.
    half: bool,
    /// Keys typed so far of a longer binding.
    pending: Vec<KeyEvent>,
    /// The mode an overlay such as the palette returns to.
    back: Mode,
    input: Line,
    /// The chosen row of the palette or a list.
    list_index: usize,
    confirm: Option<Confirm>,
    message: Option<Message>,
    pattern: Option<Pattern>,
    scan: Option<ActiveScan>,
    strings: Strings,
    minimap: Minimap,
    templates: Templates,
    /// The last match, while the cursor may still be on it.
    found: Option<Range<u64>>,
    remembered: Remembered,
    queued_save: Option<(PathBuf, SaveMethod, bool)>,
    view: Viewport,
    clipboard: Box<dyn Clipboard>,
    quit: bool,
}

/// The column of byte `i` in the hex area, leaving a gap between groups.
pub fn hex_column(i: u16, group: u8) -> u16 {
    let gaps = if group == 0 { 0 } else { i / u16::from(group) };
    i * 3 + gaps
}

/// The first problem, and how many others there are.
fn summary(problems: &[String]) -> Option<String> {
    match problems {
        [] => None,
        [one] => Some(one.clone()),
        [first, rest @ ..] => Some(format!("{first} (and {} more)", rest.len())),
    }
}

impl App {
    pub fn open(path: &Path, config: Config, o: OpenOptions) -> anyhow::Result<App> {
        let source =
            FileSource::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let source = Arc::new(source);
        let doc = Document::new(source.clone());
        let other = o.diff.as_deref().map(Other::open).transpose()?;
        let (templates, template_problems) = Templates::new(o.templates);
        let mut app = App {
            doc,
            path: path.to_path_buf(),
            readonly: o.readonly,
            mode: Mode::Normal,
            pane: Pane::Hex,
            cursor: 0,
            top: 0,
            config,
            other,
            opened: 0,
            other_view: Default::default(),
            text_hidden: false,
            stamp: FileStamp::of(path).ok(),
            anchor: None,
            half: false,
            pending: Vec::new(),
            back: Mode::Normal,
            input: Line::default(),
            list_index: 0,
            confirm: None,
            message: None,
            pattern: None,
            scan: None,
            strings: Strings::default(),
            minimap: Minimap::default(),
            templates,
            found: None,
            remembered: Remembered::new(o.state_dir),
            queued_save: None,
            view: Viewport {
                rows: 24,
                columns: 16,
                hex: Rect::default(),
                text: Rect::default(),
            },
            clipboard: Box::new(SystemClipboard::default()),
            quit: false,
        };
        if let Some(text) = &o.offset {
            let ctx = ExprCtx {
                cursor: 0,
                len: app.extent(),
            };
            app.cursor = expr::eval(text, &ctx).map_err(|e| anyhow!("bad offset: {e}"))?;
        }
        app.load_bookmarks();
        app.report_config_problems(template_problems);
        app.match_on_opening();
        // Matching leaves nothing cached, to be read again when it is shown.
        source.drop_cache();
        Ok(app)
    }

    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = clipboard;
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn message(&self) -> Option<&Message> {
        self.message.as_ref()
    }

    fn info(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            error: false,
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            error: true,
        });
    }

    /// The text typed into the command line, search or palette.
    pub fn input(&self) -> &str {
        self.input.text()
    }

    /// The part of the input before its cursor.
    pub fn input_before_cursor(&self) -> &str {
        self.input.before_cursor()
    }

    /// Whether the byte under the cursor still needs its second digit.
    pub fn is_half_typed(&self) -> bool {
        self.half
    }

    pub fn list_index(&self) -> usize {
        self.list_index
    }

    pub fn confirm_prompt(&self) -> Option<&str> {
        self.confirm.as_ref().map(|c| c.prompt.as_str())
    }

    /// The pattern to highlight.
    pub fn pattern(&self) -> Option<&Pattern> {
        self.pattern.as_ref()
    }

    /// Percent done of a running search.
    pub fn search_progress(&self) -> Option<u8> {
        let scan = self.scan.as_ref()?;
        let percent = u128::from(scan.scanned) * 100 / u128::from(scan.total.max(1));
        Some(percent.min(100) as u8)
    }

    /// Whether background work is running, so `tick` should be called soon.
    pub fn is_busy(&self) -> bool {
        self.scan.is_some()
            || self.strings_progress().is_some()
            || self.minimap_busy()
            || self.template_busy()
    }

    /// The selected bytes, including the one under the cursor.
    pub fn selection(&self) -> Option<Range<u64>> {
        let anchor = self.anchor?;
        let end = anchor.max(self.cursor).saturating_add(1);
        let range = anchor.min(self.cursor)..end.min(self.doc.len());
        (!range.is_empty()).then_some(range)
    }

    /// Reads for display, turning failures into a message.
    pub fn read_view(&mut self, off: u64, len: usize) -> Option<Vec<u8>> {
        match self.doc.read(off, len) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                self.report_read_error(format!("cannot read at {off:#x}: {e}"));
                None
            }
        }
    }

    /// Returns whether the error is now the one shown.
    fn report_read_error(&mut self, text: String) -> bool {
        // Drawing retries this constantly; keep what is already shown.
        let free = !self.message.as_ref().is_some_and(|m| m.error);
        if free {
            self.error(text);
        }
        free
    }

    /// Adds what is wrong with the config or templates to any error shown.
    pub fn report_config_problems(&mut self, problems: Vec<String>) {
        let Some(text) = summary(&problems) else {
            return;
        };
        match &self.message {
            Some(m) if m.error => self.error(format!("{text}; {}", m.text)),
            _ => self.error(text),
        }
    }

    pub fn apply_config(&mut self, c: Config, problems: Vec<String>) {
        self.config = c;
        self.scroll_to_cursor();
        match summary(&problems) {
            None => self.info("Config reloaded"),
            Some(text) => self.error(text),
        }
    }

    // --- Modes ---

    fn is_typing(&self) -> bool {
        matches!(self.mode, Mode::Insert | Mode::Replace)
    }

    fn is_overlay(&self) -> bool {
        matches!(
            self.mode,
            Mode::Command
                | Mode::Search
                | Mode::Palette
                | Mode::Bookmarks
                | Mode::Strings
                | Mode::Fields
                | Mode::Confirm
        )
    }

    fn set_mode(&mut self, mode: Mode) {
        let was_typing = self.is_typing();
        self.mode = mode;
        self.half = false;
        // Everything typed in one session undoes together.
        match (was_typing, self.is_typing()) {
            (false, true) => self.doc.begin_group(),
            (true, false) => self.doc.end_group(),
            _ => {}
        }
        if mode == Mode::Normal || self.is_typing() {
            self.anchor = None;
        }
        self.clamp_cursor();
    }

    fn open_overlay(&mut self, mode: Mode) {
        let back = match self.mode {
            Mode::Visual => Mode::Visual,
            _ => Mode::Normal,
        };
        self.set_mode(mode);
        self.back = back;
        self.input.clear();
        self.list_index = 0;
    }

    fn close_overlay(&mut self) {
        self.confirm = None;
        self.input.clear();
        self.set_mode(self.back);
    }

    // --- Movement ---

    fn max_cursor(&self) -> u64 {
        if self.is_typing() {
            self.doc.len()
        } else {
            self.extent().saturating_sub(1)
        }
    }

    fn clamp_cursor(&mut self) {
        let max = self.max_cursor();
        self.cursor = self.cursor.min(max);
        self.anchor = self.anchor.map(|a| a.min(max));
        self.scroll_to_cursor();
    }

    fn move_to(&mut self, offset: u64) {
        self.half = false;
        self.cursor = offset;
        self.clamp_cursor();
    }

    fn row_bytes(&self) -> u64 {
        self.view.columns.max(1).into()
    }

    /// The first and last screen row the cursor may be on, and the last row
    /// of the document.
    fn margins(&self) -> (u64, u64, u64) {
        let rows = u64::from(self.view.rows.max(1));
        let margin = u64::from(self.config.layout.scrolloff).min((rows - 1) / 2);
        let last_row = self.max_cursor() / self.row_bytes();
        (margin, rows - 1 - margin, last_row)
    }

    fn scroll_to_cursor(&mut self) {
        let (first, last, last_row) = self.margins();
        let row = self.cursor / self.row_bytes();
        let highest_top = (last_row + 1).saturating_sub(self.view.rows.max(1).into());
        let top = (self.top / self.row_bytes())
            .min(row.saturating_sub(first))
            .max(row.saturating_sub(last))
            .min(highest_top);
        self.top = top * self.row_bytes();
    }

    /// Scrolls without moving the cursor unless it would leave the screen.
    fn scroll_by(&mut self, rows: i64) {
        let columns = self.row_bytes();
        let (first, last, last_row) = self.margins();
        let highest_top = (last_row + 1).saturating_sub(self.view.rows.max(1).into());
        let top = (self.top / columns)
            .saturating_add_signed(rows)
            .min(highest_top);
        self.top = top * columns;
        let row = self.cursor / columns;
        // At either end of the file the margin rows are reachable.
        let above = if top == 0 { 0 } else { first };
        let below = if top == highest_top {
            last + first
        } else {
            last
        };
        let kept = row.clamp(top + above, top + below);
        self.move_to(kept * columns + self.cursor % columns);
    }

    /// Moves whole rows, stopping in the same column where possible.
    fn move_rows(&mut self, rows: i64) {
        let columns = self.row_bytes();
        let row = self.cursor / columns;
        let last_row = self.max_cursor() / columns;
        let target = row.saturating_add_signed(rows).min(last_row);
        if target != row {
            self.move_to(target * columns + self.cursor % columns);
        }
    }

    pub fn set_viewport(&mut self, rows: u16, columns: u16, hex: Rect, text: Rect) {
        self.view = Viewport {
            rows: rows.max(1),
            columns: columns.max(1),
            hex,
            text,
        };
        self.scroll_to_cursor();
    }

    // --- Actions ---

    pub fn dispatch(&mut self, a: Action) {
        if self.is_overlay() {
            self.close_overlay();
        }
        let columns = self.row_bytes();
        let rows = i64::from(self.view.rows);
        match a {
            Action::Left => self.move_to(self.cursor.saturating_sub(1)),
            Action::Right => self.move_to(self.cursor + 1),
            Action::Down => self.move_rows(1),
            Action::Up => self.move_rows(-1),
            Action::RowStart => self.move_to(self.cursor / columns * columns),
            Action::RowEnd => self.move_to(self.cursor / columns * columns + columns - 1),
            Action::NextWord => self.move_to((self.cursor / 4 + 1) * 4),
            Action::PrevWord => self.move_to(self.cursor.saturating_sub(1) / 4 * 4),
            Action::FileStart => self.move_to(0),
            Action::FileEnd => self.move_to(self.max_cursor()),
            Action::PageDown => self.move_rows(rows),
            Action::PageUp => self.move_rows(-rows),
            Action::HalfDown => self.move_rows((rows / 2).max(1)),
            Action::HalfUp => self.move_rows(-(rows / 2).max(1)),
            Action::Insert => self.start_typing(Mode::Insert, 0),
            Action::Append => self.start_typing(Mode::Insert, 1),
            Action::Replace => self.start_typing(Mode::Replace, 0),
            Action::Visual => {
                self.set_mode(Mode::Visual);
                self.anchor = Some(self.cursor);
            }
            Action::Normal => self.escape(),
            Action::Delete => self.delete(),
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
            Action::CopyHex => self.copy(crate::clip::CopyFormat::Hex),
            Action::CopyText => self.copy(crate::clip::CopyFormat::Text),
            Action::CopyC => self.copy(crate::clip::CopyFormat::CArray),
            Action::Paste => self.paste_clipboard(false),
            Action::PasteText => self.paste_clipboard(true),
            Action::Search => self.open_overlay(Mode::Search),
            Action::NextMatch => self.find(Direction::Forward),
            Action::PrevMatch => self.find(Direction::Backward),
            Action::NextDiff => self.jump(Direction::Forward),
            Action::PrevDiff => self.jump(Direction::Backward),
            Action::ToggleBookmark => self.toggle_bookmark(),
            Action::NextBookmark => self.next_bookmark(),
            Action::PrevBookmark => self.prev_bookmark(),
            Action::Bookmarks => self.open_overlay(Mode::Bookmarks),
            Action::Strings => {
                self.open_overlay(Mode::Strings);
                self.refresh_strings();
            }
            Action::Fields => self.open_fields(),
            Action::Command => self.open_overlay(Mode::Command),
            Action::Palette => self.open_overlay(Mode::Palette),
            Action::TogglePane if self.text_hidden && self.other.is_some() => {
                self.info("The window is too narrow for the text column");
            }
            Action::TogglePane => {
                self.half = false;
                self.pane = match self.pane {
                    Pane::Hex => Pane::Text,
                    Pane::Text => Pane::Hex,
                };
            }
            Action::ToggleEndian => {
                self.config.endian = match self.config.endian {
                    Endian::Little => Endian::Big,
                    Endian::Big => Endian::Little,
                };
            }
            Action::ToggleInspector => {
                self.config.layout.inspector = !self.config.layout.inspector;
            }
            Action::ToggleMinimap => self.toggle_minimap(),
            Action::NextTheme => {
                let themes = &self.config.themes;
                let now = themes.iter().position(|t| t.0 == self.config.theme_name);
                let next = now.map_or(0, |i| (i + 1) % themes.len().max(1));
                if let Some((name, _)) = themes.get(next).cloned() {
                    self.config.set_theme(&name);
                    self.info(format!("Theme: {name}"));
                }
            }
            Action::Save => self.request_save(None, false),
            Action::Quit => self.request_quit(),
            Action::ForceQuit => self.quit = true,
        }
    }

    /// Leaves the mode, or in normal mode stops the search.
    fn escape(&mut self) {
        if self.mode != Mode::Normal {
            self.set_mode(Mode::Normal);
        } else if self.scan.take().is_some() {
            self.info("Search cancelled");
        } else {
            self.pattern = None;
        }
    }

    // --- Search ---

    fn find(&mut self, direction: Direction) {
        let Some(pattern) = self.pattern.clone() else {
            return self.error("Nothing to search for yet");
        };
        let from = match direction {
            // Starting inside a regex match would find the rest of it again.
            Direction::Forward => match &self.found {
                Some(m) if m.start == self.cursor && !pattern.is_fixed() => m.end,
                _ => self.cursor + 1,
            },
            Direction::Backward => self.cursor,
        };
        self.scan = Some(ActiveScan {
            scan: search::start(self.doc.snapshot(), pattern, from, direction),
            target: Target::Pattern,
            from,
            direction,
            scanned: 0,
            total: self.doc.len(),
        });
    }

    fn submit_search(&mut self, text: &str) {
        if !text.trim().is_empty() {
            match search::parse(text, self.config.endian) {
                Ok(pattern) => {
                    self.pattern = Some(pattern);
                    self.found = None;
                }
                Err(e) => return self.error(e.to_string()),
            }
        }
        self.find(Direction::Forward);
    }

    /// Collects background results. Returns whether anything changed.
    pub fn tick(&mut self) -> bool {
        let mut changed = self.collect_strings();
        changed |= self.tick_minimap();
        changed |= self.tick_template();
        while let Some(active) = &mut self.scan {
            let event = match active.scan.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ScanEvent::Failed("the search stopped unexpectedly".into())
                }
            };
            changed = true;
            let (target, from, direction) = (active.target, active.from, active.direction);
            match event {
                ScanEvent::Progress(n) => {
                    active.scanned = n;
                    continue;
                }
                ScanEvent::Found(range) => {
                    self.move_to(range.start);
                    let wrapped = match direction {
                        Direction::Forward => range.start < from,
                        Direction::Backward => range.start >= from,
                    };
                    if wrapped {
                        self.info(match target {
                            Target::Pattern => "Search wrapped around",
                            Target::Difference => "Differences wrapped around",
                        });
                    }
                    if let Target::Pattern = target {
                        self.found = Some(range);
                    }
                }
                ScanEvent::NotFound => self.error(match target {
                    Target::Pattern => "Pattern not found",
                    Target::Difference => "No differences",
                }),
                ScanEvent::Failed(e) => {
                    let what = match target {
                        Target::Pattern => "Search",
                        Target::Difference => "Comparing",
                    };
                    self.error(format!("{what} failed: {e}"));
                }
            }
            self.scan = None;
        }
        changed
    }
}
