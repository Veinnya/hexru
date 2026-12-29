//! The filterable lists: what they hold and how their keys move.

use super::{App, Mode};
use crate::document::Mark;
use crate::inspect::Endian;
use crate::strings::{self, Event, Found, Scan};
use std::sync::mpsc::TryRecvError;

pub(super) const PAGE: isize = 10;

/// The strings found so far and those the filter lets through.
#[derive(Default)]
pub(super) struct Strings {
    /// The document revision, minimum and byte order the results belong to.
    key: Option<(u64, u8, Endian)>,
    scan: Option<Scan>,
    found: Vec<Found>,
    /// Indexes into `found`.
    matches: Vec<usize>,
    /// What is typed, in lower case.
    filter: String,
    scanned: u64,
    total: u64,
    truncated: bool,
    /// The scan stopped early, so there may be more than was found.
    failed: bool,
}

impl Strings {
    fn set_filter(&mut self, text: &str) {
        self.filter = text.to_ascii_lowercase();
        self.matches.clear();
        self.match_from(0);
    }

    /// Adds the matches among the strings from `first` on.
    fn match_from(&mut self, first: usize) {
        let mut lower = String::new();
        for (i, found) in self.found.iter().enumerate().skip(first) {
            lower.clear();
            lower.push_str(&found.text);
            lower.make_ascii_lowercase();
            if lower.contains(&self.filter) {
                self.matches.push(i);
            }
        }
    }
}

impl App {
    /// Bookmarks whose name or offset contains what is typed, ignoring case.
    pub fn bookmark_items(&self) -> Vec<&Mark> {
        let query = self.input().to_lowercase();
        let matches = |m: &&Mark| {
            m.name.to_lowercase().contains(&query) || format!("{:#010x}", m.offset).contains(&query)
        };
        self.doc.marks.as_slice().iter().filter(matches).collect()
    }

    /// The offset of the chosen row of the bookmark list, if that is open.
    pub(super) fn chosen_bookmark(&self) -> Option<u64> {
        if self.mode != Mode::Bookmarks {
            return None;
        }
        self.bookmark_items().get(self.list_index).map(|m| m.offset)
    }

    pub(super) fn delete_chosen_bookmark(&mut self) {
        if let Some(offset) = self.chosen_bookmark() {
            self.doc.marks.remove(offset);
            self.move_in_list(0);
        }
    }

    /// Scans again unless the results still fit the document and settings.
    pub(super) fn refresh_strings(&mut self) {
        let min = self.config.min_string;
        let key = (self.doc.revision(), min, self.config.endian);
        if self.strings.key != Some(key) {
            let scan = strings::start(self.doc.snapshot(), min.into(), self.config.endian);
            self.strings = Strings {
                key: Some(key),
                scan: Some(scan),
                total: self.doc.len(),
                ..Strings::default()
            };
        }
        self.strings.set_filter(self.input.text());
    }

    /// Cancels an unfinished scan and forgets its partial results.
    pub(super) fn stop_strings(&mut self) {
        if self.strings.scan.take().is_some() {
            self.strings = Strings::default();
        }
    }

    /// Takes in results of the scan. Returns whether the screen changed.
    pub(super) fn collect_strings(&mut self) -> bool {
        let mut changed = false;
        while let Some(scan) = &self.strings.scan {
            let event = match scan.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    Event::Failed("the scan stopped unexpectedly".into())
                }
            };
            changed |= self.mode == Mode::Strings;
            match event {
                Event::Batch(batch) => {
                    let first = self.strings.found.len();
                    self.strings.found.extend(batch);
                    self.strings.match_from(first);
                }
                Event::Progress(n) => self.strings.scanned = n,
                Event::Done { truncated } => {
                    self.strings.truncated = truncated;
                    self.strings.scan = None;
                }
                Event::Failed(e) => {
                    self.strings.key = None;
                    self.strings.scan = None;
                    self.strings.failed = true;
                    self.error(format!("Strings failed: {e}"));
                    changed = true;
                }
            }
        }
        changed
    }

    /// Percent done of a running strings scan.
    pub fn strings_progress(&self) -> Option<u8> {
        self.strings.scan.as_ref()?;
        let total = u128::from(self.strings.total.max(1));
        let percent = u128::from(self.strings.scanned) * 100 / total;
        Some(percent.min(100) as u8)
    }

    /// How many strings were found, whatever the filter.
    pub fn strings_found(&self) -> usize {
        self.strings.found.len()
    }

    /// Whether there were more strings than are kept.
    pub fn strings_truncated(&self) -> bool {
        self.strings.truncated
    }

    /// Whether the scan failed before reaching the end.
    pub fn strings_failed(&self) -> bool {
        self.strings.failed
    }

    /// How many rows the strings list has.
    pub fn strings_len(&self) -> usize {
        self.strings.matches.len()
    }

    /// The string in a row of the strings list.
    pub fn string_item(&self, row: usize) -> Option<&Found> {
        self.strings.found.get(*self.strings.matches.get(row)?)
    }

    /// The offset of the chosen row of the strings list, if that is open.
    pub(super) fn chosen_string(&self) -> Option<u64> {
        if self.mode != Mode::Strings {
            return None;
        }
        self.string_item(self.list_index).map(|s| s.offset)
    }

    /// Follows an edit of what is typed.
    pub(super) fn input_changed(&mut self) {
        self.list_index = 0;
        match self.mode {
            Mode::Strings => self.strings.set_filter(self.input.text()),
            Mode::Fields => self.list_fields(),
            _ => {}
        }
    }

    /// Moves the choice, stopping at both ends.
    pub(super) fn move_in_list(&mut self, by: isize) {
        let len = match self.mode {
            Mode::Palette => self.palette_items().len(),
            Mode::Bookmarks => self.bookmark_items().len(),
            Mode::Strings => self.strings_len(),
            Mode::Fields => self.field_rows().len(),
            _ => 0,
        };
        let last = len.saturating_sub(1);
        self.list_index = self.list_index.saturating_add_signed(by).min(last);
    }
}
