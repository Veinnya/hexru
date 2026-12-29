//! Comparing two documents, one shifted against the other.

use crate::document::Snapshot;
use crate::entropy;
use crate::search::{self, Direction, ScanEvent};
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

const CHUNK: u64 = 1 << 20;

/// Two documents, the left byte at X paired with the right one at X + shift.
#[derive(Clone)]
pub struct Pair {
    left: Snapshot,
    right: Snapshot,
    shift: i64,
}

impl Pair {
    pub fn new(left: Snapshot, right: Snapshot, shift: i64) -> Self {
        Self { left, right, shift }
    }

    /// One past the last left offset at which either file has a byte.
    pub fn len(&self) -> u64 {
        // An empty file has no last byte, whatever the shift.
        if self.right.is_empty() {
            return self.left.len();
        }
        self.left.len().max(clamp(self.right_end()))
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Left offsets at which both files have a byte; `0..0` if there are none.
    pub fn both(&self) -> Range<u64> {
        let start = clamp(-i128::from(self.shift));
        let end = self.left.len().min(clamp(self.right_end()));
        if start < end { start..end } else { 0..0 }
    }

    pub fn right_offset(&self, left: u64) -> Option<u64> {
        let at = i128::from(left) + i128::from(self.shift);
        u64::try_from(at).ok().filter(|&at| at < self.right.len())
    }

    /// The left offset just past the right file's last byte.
    fn right_end(&self) -> i128 {
        i128::from(self.right.len()) - i128::from(self.shift)
    }

    /// One value per offset of `range`, which is first cut to `0..len()`.
    pub fn differs(&self, range: Range<u64>) -> io::Result<Vec<bool>> {
        let range = intersect(&range, &(0..self.len()));
        let mut out = vec![true; (range.end - range.start) as usize];
        let shared = intersect(&range, &self.both());
        if let Some(right_at) = self.right_offset(shared.start)
            && !shared.is_empty()
        {
            let n = (shared.end - shared.start) as usize;
            let left = self.left.read(shared.start, n)?;
            let right = self.right.read(right_at, n)?;
            let skip = (shared.start - range.start) as usize;
            for (d, (a, b)) in out[skip..].iter_mut().zip(left.iter().zip(&right)) {
                *d = a != b;
            }
        }
        Ok(out)
    }
}

fn clamp(x: i128) -> u64 {
    x.clamp(0, u64::MAX.into()) as u64
}

/// The common part of two ranges, empty if they have none.
fn intersect(a: &Range<u64>, b: &Range<u64>) -> Range<u64> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

/// Finds the nearest first byte of a run of differences, at or after `from`
/// (forward) or before it (backward), wrapping around once.
pub fn start(p: Pair, from: u64, d: Direction) -> search::Scan {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        from: from.min(p.len()),
        pair: p,
        cancelled: cancelled.clone(),
        events: events_tx,
    };
    std::thread::spawn(move || worker.run(d));
    search::Scan::new(events, cancelled)
}

struct Worker {
    pair: Pair,
    from: u64,
    cancelled: Arc<AtomicBool>,
    events: Sender<ScanEvent>,
}

impl Worker {
    fn run(&self, d: Direction) {
        let both = self.pair.both();
        let mut scanned = 0;
        for span in self.spans(d) {
            let mut left = span;
            while !left.is_empty() {
                if self.cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let n = CHUNK.min(left.end - left.start);
                let chunk = match d {
                    Direction::Forward => left.start..left.start + n,
                    Direction::Backward => left.end - n..left.end,
                };
                match self.search(&chunk, d) {
                    Ok(None) => {}
                    Ok(Some(at)) => return self.send(ScanEvent::Found(at..at + 1)),
                    Err(e) => return self.send(ScanEvent::Failed(e.to_string())),
                }
                match d {
                    Direction::Forward => left.start = chunk.end,
                    Direction::Backward => left.end = chunk.start,
                }
                let counted = intersect(&chunk, &both);
                scanned += counted.end - counted.start;
                self.send(ScanEvent::Progress(scanned));
            }
        }
        self.send(ScanEvent::NotFound);
    }

    /// Where a run can start, in the order to look. Elsewhere only one file
    /// has a byte, so the byte before differs too.
    fn spans(&self, d: Direction) -> Vec<Range<u64>> {
        let len = self.pair.len();
        let both = self.pair.both();
        // Up to the byte after `both`, where the longer file's tail begins.
        let shared = if both.is_empty() {
            0..0
        } else {
            both.start.max(1)..both.end.saturating_add(1).min(len)
        };
        let mut windows = [0..len.min(1), shared];
        let (before, after) = (0..self.from, self.from..len);
        let mut regions = [after, before];
        if d == Direction::Backward {
            regions.reverse();
            windows.reverse();
        }
        regions
            .iter()
            .flat_map(|r| windows.iter().map(move |w| intersect(r, w)))
            .collect()
    }

    fn send(&self, event: ScanEvent) {
        // The receiver may already be gone, which also means cancelled.
        let _ = self.events.send(event);
    }

    /// The first or last run that starts inside `chunk`.
    fn search(&self, chunk: &Range<u64>, d: Direction) -> io::Result<Option<u64>> {
        // One byte of context tells whether a run began before the chunk.
        let base = chunk.start.saturating_sub(1);
        let differs = self.pair.differs(base..chunk.end)?;
        let starts_run = |&at: &u64| {
            let i = (at - base) as usize;
            differs[i] && (at == 0 || !differs[i - 1])
        };
        let mut offsets = chunk.clone();
        Ok(match d {
            Direction::Forward => offsets.find(starts_run),
            Direction::Backward => offsets.rfind(starts_run),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowEvent {
    /// A row and whether its slice holds a difference; rows arrive from the top.
    Row(u16, bool),
    Done,
    Failed(String),
}

/// A running marking. Dropping it cancels it.
pub struct RowScan {
    pub events: Receiver<RowEvent>,
    cancelled: Arc<AtomicBool>,
}

impl RowScan {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for RowScan {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Looks for a difference in the slice of each of `rows` rows.
pub fn mark_rows(p: Pair, rows: u16) -> RowScan {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    std::thread::spawn(move || run_rows(&p, rows, &stop, &events_tx));
    RowScan { events, cancelled }
}

fn run_rows(p: &Pair, rows: u16, cancelled: &AtomicBool, events: &Sender<RowEvent>) {
    // The receiver may already be gone, which also means cancelled.
    let send = |event| {
        let _ = events.send(event);
    };
    let rows_to_mark = if p.is_empty() { 0 } else { rows };
    for row in 0..rows_to_mark {
        match any_differs(p, entropy::slice(p.len(), rows, row), cancelled) {
            Ok(Some(differs)) => send(RowEvent::Row(row, differs)),
            Ok(None) => return,
            Err(e) => return send(RowEvent::Failed(e.to_string())),
        }
    }
    send(RowEvent::Done);
}

/// Whether any offset in `range` differs; `None` if cancelled.
fn any_differs(p: &Pair, range: Range<u64>, cancelled: &AtomicBool) -> io::Result<Option<bool>> {
    let both = p.both();
    let mut at = range.start;
    while at < range.end {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // Where only one file has a byte there is nothing to read.
        if at < both.start || range.end > both.end {
            return Ok(Some(true));
        }
        let end = at + CHUNK.min(range.end - at);
        if p.differs(at..end)?.contains(&true) {
            return Ok(Some(true));
        }
        at = end;
    }
    Ok(Some(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        source::{ByteSource, MemSource},
    };
    use proptest::prelude::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    fn snap(source: impl ByteSource + 'static) -> Snapshot {
        Document::new(Arc::new(source)).snapshot()
    }

    fn pair(left: &[u8], right: &[u8], shift: i64) -> Pair {
        Pair::new(
            snap(MemSource(left.to_vec())),
            snap(MemSource(right.to_vec())),
            shift,
        )
    }

    fn find(p: &Pair, from: u64, d: Direction) -> Option<u64> {
        let scan = start(p.clone(), from, d);
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                ScanEvent::Progress(_) => {}
                ScanEvent::Found(r) => {
                    assert_eq!(r.end, r.start + 1);
                    return Some(r.start);
                }
                ScanEvent::NotFound => return None,
                ScanEvent::Failed(e) => panic!("{e}"),
            }
        }
    }

    #[test]
    fn pairs_follow_the_shift() {
        let at = |shift| pair(&[0; 10], &[0; 12], shift);
        assert_eq!((at(0).len(), at(0).both()), (12, 0..10));

        let p = at(4);
        assert_eq!((p.len(), p.both()), (10, 0..8));
        assert_eq!(p.right_offset(0), Some(4));
        assert_eq!(p.right_offset(8), None);

        let p = at(-3);
        assert_eq!((p.len(), p.both()), (15, 3..10));
        assert_eq!(p.right_offset(2), None);
        assert_eq!(p.right_offset(3), Some(0));

        for shift in [12, i64::MIN, i64::MAX] {
            let p = at(shift);
            assert_eq!(p.both(), 0..0, "{shift}");
            p.right_offset(0);
            p.right_offset(u64::MAX);
            assert_eq!(p.differs(0..4).unwrap(), [true; 4]);
        }
        assert_eq!(at(i64::MIN).len(), (1 << 63) + 12);
        assert_eq!(at(i64::MAX).len(), 10);
    }

    #[test]
    fn an_empty_right_file_adds_no_length() {
        for shift in [-100, i64::MIN] {
            let p = pair(&[0; 10], &[], shift);
            assert_eq!((p.len(), p.both()), (10, 0..0), "{shift}");
        }
    }

    #[test]
    fn two_empty_files_have_no_differences() {
        for shift in [-100, i64::MIN] {
            let p = pair(&[], &[], shift);
            assert!(p.is_empty(), "{shift}");
            assert_eq!(find(&p, 0, Direction::Forward), None);
            assert_eq!(find(&p, 0, Direction::Backward), None);
        }
    }

    #[test]
    fn an_edited_document_is_compared_as_edited() {
        let mut doc = Document::new(Arc::new(MemSource(vec![0; 4])));
        doc.overwrite(2, &[7]);
        let p = Pair::new(doc.snapshot(), snap(MemSource(vec![0; 4])), 0);
        assert_eq!(p.differs(0..4).unwrap(), [false, false, true, false]);
    }

    /// The byte of each file at left offset `x`.
    fn bytes_at(left: &[u8], right: &[u8], shift: i64, x: u64) -> (Option<u8>, Option<u8>) {
        let r = usize::try_from(x as i64 + shift).ok();
        (
            left.get(x as usize).copied(),
            r.and_then(|r| right.get(r).copied()),
        )
    }

    fn model_differs(left: &[u8], right: &[u8], shift: i64, x: u64) -> bool {
        !matches!(bytes_at(left, right, shift, x), (Some(a), Some(b)) if a == b)
    }

    fn model_len(left: &[u8], right: &[u8], shift: i64) -> u64 {
        let right_end = if right.is_empty() {
            0
        } else {
            right.len() as i64 - shift
        };
        (left.len() as i64).max(right_end) as u64
    }

    fn few_values() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0u8..3, 0..24)
    }

    proptest! {
        #[test]
        fn differs_matches_a_plain_comparison(
            left in few_values(),
            right in few_values(),
            shift in -20i64..20,
            from in 0u64..50,
            to in prop_oneof![0u64..50, Just(u64::MAX)],
        ) {
            let p = pair(&left, &right, shift);
            let len = model_len(&left, &right, shift);
            prop_assert_eq!(p.len(), len);
            let want: Vec<bool> = (from.min(len)..to.min(len))
                .map(|x| model_differs(&left, &right, shift, x))
                .collect();
            prop_assert_eq!(p.differs(from..to).unwrap(), want);
        }

        #[test]
        fn runs_match_a_plain_model(
            left in few_values(),
            right in few_values(),
            shift in -20i64..20,
        ) {
            let p = pair(&left, &right, shift);
            let len = model_len(&left, &right, shift);
            let differs = |x| model_differs(&left, &right, shift, x);
            let runs: Vec<u64> = (0..len)
                .filter(|&x| differs(x) && (x == 0 || !differs(x - 1)))
                .collect();
            prop_assert_eq!(runs.is_empty(), !(0..len).any(differs));
            for from in 0..=len {
                let next = runs.iter().find(|&&x| x >= from).or(runs.first());
                prop_assert_eq!(find(&p, from, Direction::Forward), next.copied());
                let previous = runs.iter().rfind(|&&x| x < from).or(runs.last());
                prop_assert_eq!(find(&p, from, Direction::Backward), previous.copied());
            }
        }
    }

    #[test]
    fn a_run_across_a_chunk_boundary_counts_once() {
        let at = (1 << 20) - 2;
        let left = vec![0; 3 << 20];
        let mut right = left.clone();
        right[at..=at + 4].fill(1);
        let p = pair(&left, &right, 0);
        let at = at as u64;
        assert_eq!(find(&p, 0, Direction::Forward), Some(at));
        assert_eq!(find(&p, p.len(), Direction::Backward), Some(at));
        assert_eq!(find(&p, at + 1, Direction::Forward), Some(at));
    }

    /// Zeros, counting the bytes asked for.
    struct Counting {
        len: u64,
        read: Arc<AtomicU64>,
    }

    impl ByteSource for Counting {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_exact_at(&self, _: u64, buf: &mut [u8]) -> io::Result<()> {
            self.read.fetch_add(buf.len() as u64, Ordering::Relaxed);
            buf.fill(0);
            Ok(())
        }
    }

    #[test]
    fn one_sided_parts_are_not_read() {
        let read = Arc::new(AtomicU64::new(0));
        let zeros = |len| {
            snap(Counting {
                len,
                read: read.clone(),
            })
        };
        let p = Pair::new(zeros(1 << 40), zeros(1 << 10), 0);
        for from in [0, 1 << 39, 1 << 40] {
            assert_eq!(find(&p, from, Direction::Forward), Some(1024));
            assert_eq!(find(&p, from, Direction::Backward), Some(1024));
        }
        assert!(read.load(Ordering::Relaxed) < 1 << 20);
    }

    /// The last progress reported before the scan ends, and how it ends.
    fn progress_and_end(p: Pair, from: u64, d: Direction) -> (u64, ScanEvent) {
        let scan = start(p, from, d);
        let mut last = 0;
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                ScanEvent::Progress(n) => last = n,
                end => return (last, end),
            }
        }
    }

    #[test]
    fn progress_counts_the_bytes_both_files_have() {
        let data = vec![0; 3 << 20];
        let p = pair(&data, &data, 0);
        assert_eq!(
            progress_and_end(p, 2 << 20, Direction::Backward),
            (3 << 20, ScanEvent::NotFound)
        );

        // The first chunk backward holds the first one-sided byte, at 2 MiB,
        // and not the start of the run, at 512 KiB.
        let mut right = vec![0; 2 << 20];
        right[1 << 19..].fill(1);
        let p = pair(&data, &right, 0);
        let len = p.len();
        assert_eq!(
            progress_and_end(p, len, Direction::Backward),
            ((1 << 20) - 1, ScanEvent::Found(1 << 19..(1 << 19) + 1))
        );
    }

    struct Slow;
    impl ByteSource for Slow {
        fn len(&self) -> u64 {
            1 << 40
        }
        fn read_exact_at(&self, _: u64, buf: &mut [u8]) -> io::Result<()> {
            std::thread::sleep(Duration::from_millis(5));
            buf.fill(0);
            Ok(())
        }
    }

    #[test]
    fn cancel_stops_the_scan() {
        let p = Pair::new(snap(Slow), snap(Slow), 0);
        let scan = start(p, 0, Direction::Forward);
        let patience = Duration::from_secs(20);
        // The first chunk is offset 0 alone.
        assert!(matches!(
            scan.events.recv_timeout(patience),
            Ok(ScanEvent::Progress(1))
        ));
        scan.cancel();
        let began = Instant::now();
        loop {
            match scan.events.recv_timeout(Duration::from_secs(1)) {
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!("still running"),
                Ok(_) => assert!(began.elapsed() < Duration::from_secs(1)),
            }
        }
    }

    struct Broken;
    impl ByteSource for Broken {
        fn len(&self) -> u64 {
            16
        }
        fn read_exact_at(&self, _: u64, _: &mut [u8]) -> io::Result<()> {
            Err(io::Error::other("unplugged"))
        }
    }

    #[test]
    fn read_errors_are_reported() {
        let p = Pair::new(snap(MemSource(vec![0; 16])), snap(Broken), 0);
        assert!(p.differs(0..16).is_err());
        let scan = start(p, 0, Direction::Forward);
        assert_eq!(
            scan.events.recv_timeout(Duration::from_secs(20)),
            Ok(ScanEvent::Failed("unplugged".into()))
        );
    }

    /// The marks of all rows, which must arrive in order and end with `Done`.
    fn marks(p: Pair, rows: u16) -> Vec<bool> {
        let scan = mark_rows(p, rows);
        let mut out = Vec::new();
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                RowEvent::Row(row, differs) => {
                    assert_eq!(usize::from(row), out.len());
                    out.push(differs);
                }
                RowEvent::Done => break,
                RowEvent::Failed(e) => panic!("{e}"),
            }
        }
        assert!(scan.events.recv().is_err());
        out
    }

    proptest! {
        #[test]
        fn rows_with_differences_are_marked(
            left in few_values(),
            right in few_values(),
            shift in -20i64..20,
            rows in 0u16..60,
        ) {
            let p = pair(&left, &right, shift);
            let len = model_len(&left, &right, shift);
            let want: Vec<bool> = (0..if len == 0 { 0 } else { rows })
                .map(|row| {
                    entropy::slice(len, rows, row)
                        .any(|x| model_differs(&left, &right, shift, x))
                })
                .collect();
            prop_assert_eq!(marks(p, rows), want);
        }
    }

    #[test]
    fn marking_stops_at_the_first_difference() {
        let reads = [Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0))];
        let counting = |len, read: &Arc<AtomicU64>| Counting {
            len,
            read: read.clone(),
        };
        // Zeros against zeros that begin with a one.
        let mut doc = Document::new(Arc::new(counting(64 << 20, &reads[1])));
        doc.overwrite(0, &[1]);
        let p = Pair::new(snap(counting(64 << 20, &reads[0])), doc.snapshot(), 0);
        assert_eq!(marks(p, 1), [true]);
        for read in &reads {
            assert!(read.load(Ordering::Relaxed) <= 1 << 20);
        }

        let read = Arc::new(AtomicU64::new(0));
        let zeros = |len| snap(counting(len, &read));
        let p = Pair::new(zeros(1 << 40), zeros(1 << 10), 0);
        // Every row but the first starts past the short file.
        assert_eq!(marks(p, 100), [true; 100]);
        assert_eq!(read.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn cancelling_stops_marking() {
        let read = Arc::new(AtomicU64::new(0));
        let counting = Counting {
            len: 1 << 40,
            read: read.clone(),
        };
        // One row of a million slow chunks.
        let scan = mark_rows(Pair::new(snap(Slow), snap(counting), 0), 1);
        let began = Instant::now();
        while read.load(Ordering::Relaxed) == 0 {
            assert!(began.elapsed() < Duration::from_secs(20));
            std::thread::yield_now();
        }
        scan.cancel();
        assert_eq!(
            scan.events.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn marking_reports_read_errors() {
        let p = Pair::new(snap(MemSource(vec![0; 16])), snap(Broken), 0);
        let scan = mark_rows(p, 4);
        assert_eq!(
            scan.events.recv_timeout(Duration::from_secs(20)),
            Ok(RowEvent::Failed("unplugged".into()))
        );
        assert!(scan.events.recv().is_err());
    }
}
