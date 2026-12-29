//! The second file: opening it, shifting it and reading both together.

use super::commands::{expand_home, is_same_file};
use super::{ActiveScan, App, Pane, Target};
use crate::diff::{self, Pair};
use crate::document::source::FileSource;
use crate::document::{Document, Snapshot};
use crate::expr;
use crate::search::Direction;
use anyhow::Context;
use ratatui::layout::Rect;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NOTHING_TO_COMPARE: &str = "Nothing to compare with; use :diff PATH";

/// The file being compared with, which is only ever read.
pub struct Other {
    pub path: PathBuf,
    pub shift: i64,
    snapshot: Snapshot,
}

impl Other {
    pub(super) fn open(path: &Path) -> anyhow::Result<Other> {
        // Opening one waits for a writer, which would freeze the editor.
        if is_named_pipe(path) {
            anyhow::bail!("cannot open {}: it is a named pipe", path.display());
        }
        let source =
            FileSource::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Other {
            path: path.to_path_buf(),
            shift: 0,
            snapshot: Document::new(Arc::new(source)).snapshot(),
        })
    }

    pub(crate) fn len(&self) -> u64 {
        self.snapshot.len()
    }

    fn pair_with(&self, left: Snapshot, shift: i64) -> Pair {
        Pair::new(left, self.snapshot.clone(), shift)
    }
}

#[cfg(unix)]
fn is_named_pipe(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|m| m.file_type().is_fifo())
}

#[cfg(not(unix))]
fn is_named_pipe(_path: &Path) -> bool {
    false
}

impl App {
    pub fn other(&self) -> Option<&Other> {
        self.other.as_ref()
    }

    /// The current document against the second file.
    pub fn pair(&self) -> Option<Pair> {
        let other = self.other.as_ref()?;
        Some(other.pair_with(self.doc.snapshot(), other.shift))
    }

    /// The length the cursor can move over: that of the longer file.
    pub fn extent(&self) -> u64 {
        self.pair().map_or(self.doc.len(), |pair| pair.len())
    }

    /// The second file's bytes beside the left offsets from `off`: an inner
    /// `None` where it has none. `None` without a comparison, or with a
    /// message if the file cannot be read.
    pub fn read_other_view(&mut self, off: u64, len: usize) -> Option<Vec<Option<u8>>> {
        let other = self.other.as_ref()?;
        let start = i128::from(off) + i128::from(other.shift);
        // Cells before the second file's first byte.
        let lead = (-start).clamp(0, len as i128) as usize;
        let at = start.clamp(0, other.len().into()) as u64;
        match other.snapshot.read(at, len - lead) {
            Ok(bytes) => {
                let mut out = vec![None; len];
                for (cell, byte) in out[lead..].iter_mut().zip(bytes) {
                    *cell = Some(byte);
                }
                Some(out)
            }
            Err(e) => {
                let text = format!("cannot read {}: {e}", other.path.display());
                self.report_read_error(text);
                None
            }
        }
    }

    /// Whether each left offset in `range` differs; all false without a
    /// comparison or if reading fails.
    pub fn differs(&self, range: Range<u64>) -> Vec<bool> {
        let len = range.end.saturating_sub(range.start) as usize;
        let pair = self.pair();
        let mut out = pair.and_then(|p| p.differs(range).ok()).unwrap_or_default();
        out.resize(len, false);
        out
    }

    /// The bytes of both sides at the cursor, if they differ.
    pub fn differing_pair(&self) -> Option<(Option<u8>, Option<u8>)> {
        let at = self.cursor;
        if self.differs(at..at.saturating_add(1)) != [true] {
            return None;
        }
        let other = self.other.as_ref()?;
        let mine = self.doc.read(at, 1).ok()?.first().copied();
        let theirs = match self.pair()?.right_offset(at) {
            Some(at) => other.snapshot.read(at, 1).ok()?.first().copied(),
            None => None,
        };
        // A negative shift leaves offsets where neither file has a byte.
        (mine.is_some() || theirs.is_some()).then_some((mine, theirs))
    }

    /// Where the second file is drawn, for clicks; empty when not comparing.
    pub fn set_other_view(&mut self, hex: Rect, text: Rect) {
        self.other_view = (hex, text);
    }

    /// Takes in whether the text columns were drawn. Without a comparison
    /// they stay usable however small the window is.
    pub fn set_text_shown(&mut self, shown: bool) {
        self.text_hidden = !shown && self.other.is_some();
        if self.text_hidden {
            self.pane = Pane::Hex;
        }
    }

    /// Compares with the file at `path`, or with nothing if that is empty.
    pub(super) fn diff_command(&mut self, path: &str) {
        let other = if path.is_empty() {
            if self.other.is_none() {
                return self.error(NOTHING_TO_COMPARE);
            }
            None
        } else {
            match Other::open(&expand_home(path)) {
                Ok(other) => Some(other),
                Err(e) => return self.error(format!("{e:#}")),
            }
        };
        self.set_other(other);
    }

    pub(super) fn shift_command(&mut self, amount: &str) {
        let Some(other) = &self.other else {
            return self.error(NOTHING_TO_COMPARE);
        };
        let shift = match expr::eval_signed(amount, self.doc.len()) {
            Ok(shift) => shift,
            Err(e) => return self.error(e),
        };
        let overlaps = |shift| {
            !other
                .pair_with(self.doc.snapshot(), shift)
                .both()
                .is_empty()
        };
        if !overlaps(shift) && overlaps(0) {
            return self.error("That shift leaves nothing to compare");
        }
        if let Some(other) = &mut self.other {
            other.shift = shift;
        }
        self.scan = None;
        self.sync_marks();
        self.clamp_cursor();
        self.info(format!("Shift {shift:+}"));
    }

    /// Looks in the background for the next or previous run of differences.
    pub(super) fn jump(&mut self, direction: Direction) {
        let Some(pair) = self.pair() else {
            return self.error(NOTHING_TO_COMPARE);
        };
        let from = match direction {
            Direction::Forward => self.cursor + 1,
            Direction::Backward => self.cursor,
        };
        let both = pair.both();
        self.scan = Some(ActiveScan {
            scan: diff::start(pair, from, direction),
            target: Target::Difference,
            from,
            direction,
            scanned: 0,
            total: both.end - both.start,
        });
    }

    /// Opens the second file again if saving to `saved` may have changed it.
    /// If that fails the comparison ends, and the reason is returned.
    pub(super) fn reload_other(&mut self, saved: &Path) -> Option<String> {
        let old = self.other.as_ref()?;
        // A rename leaves a new file under the old name; writing in place
        // changes the open one, under whichever name it was saved.
        if !is_same_file(saved, &old.path) && !old.snapshot.is_file(saved) {
            return None;
        }
        let shift = old.shift;
        match Other::open(&old.path) {
            Ok(new) => {
                self.set_other(Some(Other { shift, ..new }));
                None
            }
            Err(e) => {
                self.set_other(None);
                Some(format!("{e:#}"))
            }
        }
    }

    fn set_other(&mut self, other: Option<Other>) {
        self.other = other;
        self.opened += 1;
        self.scan = None;
        self.sync_marks();
        self.clamp_cursor();
    }
}
