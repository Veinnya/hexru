//! The minimap: when to measure and mark, clicks and the toggle.

use super::{App, Mode};
use crate::diff::{self, RowEvent, RowScan};
use crate::entropy::{self, Event, Scan};
use ratatui::layout::{Position, Rect};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

/// Typing changes the document with every key; do not measure that often.
const RESTART_AFTER: Duration = Duration::from_millis(200);
/// Marking that ends sooner is not mentioned, so that nothing flickers.
const PROGRESS_AFTER: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Minimap {
    /// Where the strip is drawn; empty while it is not shown.
    area: Rect,
    /// Whether the window has room for it.
    fits: bool,
    rows: Vec<Option<f32>>,
    /// The document revision and length the rows are being measured for.
    key: Option<(u64, u64)>,
    scan: Option<Scan>,
    started: Option<Instant>,
    marks: Marks,
    /// The mouse button went down on the strip and is still held.
    pub(super) dragging: bool,
}

/// Which rows hold differences from the second file.
#[derive(Default)]
struct Marks {
    rows: Vec<bool>,
    /// The shift and second file the rows belong to.
    of: Option<(i64, u64)>,
    /// The document revision and length the rows are being marked for.
    key: Option<(u64, u64)>,
    scan: Option<RowScan>,
    started: Option<Instant>,
    /// Rows the running scan has marked.
    done: usize,
    /// The progress as of the last tick, to notice when it changes.
    progress: Option<u8>,
    /// The shift and second file for which a failure has been reported.
    reported: Option<(i64, u64)>,
}

pub(super) fn is_due(started: Option<Instant>) -> bool {
    started.is_none_or(|at| at.elapsed() >= RESTART_AFTER)
}

impl App {
    /// Takes in where the strip was drawn and whether there is room for it.
    pub fn set_minimap(&mut self, area: Rect, fits: bool) {
        self.minimap.area = area;
        self.minimap.fits = fits;
        if area.is_empty() {
            self.stop_minimap();
        } else if usize::from(area.height) != self.minimap.rows.len() {
            self.stop_minimap();
            self.minimap.rows = vec![None; area.height.into()];
            (self.minimap.key, self.minimap.started) = (None, None);
            let marks = &mut self.minimap.marks;
            marks.rows = vec![false; area.height.into()];
            (marks.key, marks.started) = (None, None);
        }
    }

    /// The entropy of each row of the minimap, where measured.
    pub fn entropy_rows(&self) -> &[Option<f32>] {
        &self.minimap.rows
    }

    /// Whether each row of the minimap is known to hold a difference.
    pub fn diff_rows(&self) -> &[bool] {
        &self.minimap.marks.rows
    }

    /// Percent of rows done by a marking that has been running for a while.
    pub fn marking_progress(&self) -> Option<u8> {
        let marks = &self.minimap.marks;
        marks.scan.as_ref()?;
        let long = marks.started?.elapsed() >= PROGRESS_AFTER;
        long.then(|| (marks.done * 100 / marks.rows.len().max(1)) as u8)
    }

    /// Cancels unfinished measuring and marking, to be started again later.
    pub(super) fn stop_minimap(&mut self) {
        if self.minimap.scan.take().is_some() {
            self.minimap.key = None;
        }
        if self.minimap.marks.scan.take().is_some() {
            self.minimap.marks.key = None;
        }
    }

    /// Drops all marks at once if the shift or second file is no longer theirs.
    pub(super) fn sync_marks(&mut self) {
        let of = self.compared();
        let marks = &mut self.minimap.marks;
        if marks.of != of {
            marks.of = of;
            marks.rows.fill(false);
            (marks.scan, marks.key, marks.started) = (None, None, None);
        }
    }

    /// The shift and second file that marks would belong to.
    fn compared(&self) -> Option<(i64, u64)> {
        self.other.as_ref().map(|o| (o.shift, self.opened))
    }

    fn minimap_key(&self) -> (u64, u64) {
        (self.doc.revision(), self.extent())
    }

    fn entropy_outdated(&self) -> bool {
        self.minimap.key != Some(self.minimap_key())
    }

    fn marks_outdated(&self) -> bool {
        self.other.is_some() && self.minimap.marks.key != Some(self.minimap_key())
    }

    /// Whether the shown minimap is still waiting for values or marks.
    pub(super) fn minimap_busy(&self) -> bool {
        let minimap = &self.minimap;
        !minimap.area.is_empty()
            && (minimap.scan.is_some()
                || minimap.marks.scan.is_some()
                || self.entropy_outdated()
                || self.marks_outdated())
    }

    /// Takes in measured and marked rows and starts again on those out of
    /// date. Returns whether the screen changed.
    pub(super) fn tick_minimap(&mut self) -> bool {
        let mut changed = self.collect_entropy();
        changed |= self.collect_marks();
        if self.minimap.area.is_empty() {
            return changed;
        }
        let minimap = &self.minimap;
        if minimap.scan.is_none() && is_due(minimap.started) && self.entropy_outdated() {
            self.start_entropy();
        }
        let marks = &self.minimap.marks;
        if marks.scan.is_none() && is_due(marks.started) && self.marks_outdated() {
            self.start_marks();
        }
        // It appears with time alone, without anything arriving.
        let progress = self.marking_progress();
        changed |= std::mem::replace(&mut self.minimap.marks.progress, progress) != progress;
        changed
    }

    fn start_entropy(&mut self) {
        let (rows, len) = (self.minimap.area.height, self.extent());
        // Nothing is sent to replace the old values of these rows.
        for (row, value) in (0..rows).zip(&mut self.minimap.rows) {
            let start = entropy::slice(len, rows, row).start;
            if self.doc.is_empty() || entropy::past_end(self.doc.len(), len, start) {
                *value = None;
            }
        }
        self.minimap.scan = Some(entropy::start(self.doc.snapshot(), len, rows));
        self.minimap.key = Some(self.minimap_key());
        self.minimap.started = Some(Instant::now());
    }

    fn start_marks(&mut self) {
        let Some(pair) = self.pair() else {
            return;
        };
        let (of, key) = (self.compared(), self.minimap_key());
        let marks = &mut self.minimap.marks;
        marks.of = of;
        // Two empty files send no rows to replace the old marks.
        if pair.is_empty() {
            marks.rows.fill(false);
        }
        marks.scan = Some(diff::mark_rows(pair, self.minimap.area.height));
        marks.key = Some(key);
        marks.done = 0;
        marks.started = Some(Instant::now());
    }

    fn collect_entropy(&mut self) -> bool {
        let mut changed = false;
        while let Some(scan) = &self.minimap.scan {
            let event = match scan.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Event::Failed(String::new()),
            };
            changed = true;
            match event {
                Event::Row(row, value) => {
                    if let Some(slot) = self.minimap.rows.get_mut(usize::from(row)) {
                        *slot = Some(value);
                    }
                }
                Event::Done => self.minimap.scan = None,
                // The hex view reports unreadable bytes, so say nothing here.
                // Old values would pass for current ones, so none are kept.
                Event::Failed(_) => {
                    self.minimap.scan = None;
                    self.minimap.rows.fill(None);
                }
            }
        }
        changed
    }

    fn collect_marks(&mut self) -> bool {
        let mut changed = false;
        let mut failure = None;
        let marks = &mut self.minimap.marks;
        while let Some(scan) = &marks.scan {
            let event = match scan.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    RowEvent::Failed("it stopped unexpectedly".into())
                }
            };
            changed = true;
            match event {
                RowEvent::Row(row, differs) => {
                    if let Some(slot) = marks.rows.get_mut(usize::from(row)) {
                        *slot = differs;
                        marks.done = usize::from(row) + 1;
                    }
                }
                RowEvent::Done => marks.scan = None,
                // Nothing stale is kept, and it is not tried again until
                // something changes.
                RowEvent::Failed(e) => {
                    marks.scan = None;
                    marks.rows.fill(false);
                    failure = Some(e);
                }
            }
        }
        if let Some(e) = failure {
            self.report_marking_failure(&e);
        }
        changed
    }

    /// Says once per shift and second file that missing marks mean nothing.
    fn report_marking_failure(&mut self, error: &str) {
        let of = self.minimap.marks.of;
        if self.minimap.marks.reported != of
            && self.report_read_error(format!("Comparing for the minimap failed: {error}"))
        {
            self.minimap.marks.reported = of;
        }
    }

    pub(super) fn toggle_minimap(&mut self) {
        let layout = &mut self.config.layout;
        if self.minimap.fits {
            layout.minimap = !layout.minimap;
        } else {
            layout.minimap = true;
            self.info("The window is too narrow for the minimap");
        }
    }

    /// Starts a drag if the press is on the strip.
    pub(super) fn press_minimap(&mut self, x: u16, y: u16) -> bool {
        self.minimap.dragging = self.minimap.area.contains(Position::new(x, y));
        if self.minimap.dragging {
            if self.mode == Mode::Visual {
                self.set_mode(Mode::Normal);
            }
            self.jump_in_minimap(x, y);
        }
        self.minimap.dragging
    }

    /// Goes to the first byte of the row at `y`, if the pointer is on the strip.
    pub(super) fn jump_in_minimap(&mut self, x: u16, y: u16) {
        let area = self.minimap.area;
        if area.contains(Position::new(x, y)) {
            let slice = entropy::slice(self.extent(), area.height, y - area.y);
            self.move_to(slice.start);
        }
    }
}
