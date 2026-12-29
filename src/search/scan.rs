//! Scanning on a background thread.

use super::Pattern;
use crate::document::Snapshot;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

const CHUNK: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Backward,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// Bytes examined so far.
    Progress(u64),
    Found(Range<u64>),
    NotFound,
    Failed(String),
}

/// A running scan. Dropping it cancels it.
pub struct Scan {
    pub events: Receiver<ScanEvent>,
    cancelled: Arc<AtomicBool>,
}

impl Scan {
    pub(crate) fn new(events: Receiver<ScanEvent>, cancelled: Arc<AtomicBool>) -> Self {
        Self { events, cancelled }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Finds the nearest match starting at or after `from` (forward) or before
/// it (backward), wrapping around once.
pub fn start(s: Snapshot, p: Pattern, from: u64, d: Direction) -> Scan {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        from: from.min(s.len()),
        snap: s,
        pattern: p,
        cancelled: cancelled.clone(),
        events: events_tx,
    };
    std::thread::spawn(move || worker.run(d));
    Scan::new(events, cancelled)
}

struct Worker {
    snap: Snapshot,
    pattern: Pattern,
    from: u64,
    cancelled: Arc<AtomicBool>,
    events: Sender<ScanEvent>,
}

impl Worker {
    fn run(&self, d: Direction) {
        let (before, after) = (0..self.from, self.from..self.snap.len());
        let regions = match d {
            Direction::Forward => [after, before],
            Direction::Backward => [before, after],
        };
        let mut scanned = 0;
        for region in regions {
            let mut left = region;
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
                    Ok(Some(m)) => return self.send(ScanEvent::Found(m)),
                    Err(e) => return self.send(ScanEvent::Failed(e.to_string())),
                }
                match d {
                    Direction::Forward => left.start = chunk.end,
                    Direction::Backward => left.end = chunk.start,
                }
                scanned += n;
                self.send(ScanEvent::Progress(scanned));
            }
        }
        self.send(ScanEvent::NotFound);
    }

    fn send(&self, event: ScanEvent) {
        // The receiver may already be gone, which also means cancelled.
        let _ = self.events.send(event);
    }

    /// The first or last match that starts inside `chunk`.
    fn search(&self, chunk: &Range<u64>, d: Direction) -> io::Result<Option<Range<u64>>> {
        // One byte of context keeps `^` and `\b` honest at chunk starts.
        let base = chunk.start.saturating_sub(1);
        let len = (chunk.end - base) as usize + self.pattern.lookahead();
        let bytes = self.snap.read(base, len)?;
        let limit = (chunk.end - base) as usize;
        let mut at = (chunk.start - base) as usize;
        let mut last = None;
        while let Some(m) = self.pattern.find_at(&bytes, at) {
            if m.start >= limit {
                break;
            }
            at = self.pattern.after(&m);
            last = Some(m);
            if d == Direction::Forward {
                break;
            }
        }
        Ok(last.map(|m| base + m.start as u64..base + m.end as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        source::{ByteSource, MemSource},
    };
    use crate::inspect::Endian;
    use crate::search::parse;
    use std::sync::Arc;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    fn find(data: Vec<u8>, p: &str, from: u64, d: Direction) -> Option<Range<u64>> {
        let snap = Document::new(Arc::new(MemSource(data))).snapshot();
        let scan = start(snap, parse(p, Endian::Little).unwrap(), from, d);
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                ScanEvent::Progress(_) => {}
                ScanEvent::Found(r) => return Some(r),
                ScanEvent::NotFound => return None,
                ScanEvent::Failed(e) => panic!("{e}"),
            }
        }
    }

    #[test]
    fn match_spanning_chunk_boundary() {
        let at = (1 << 20) - 2;
        let mut data = vec![0; 3 << 20];
        data[at..at + 4].copy_from_slice(b"ABCD");
        let want = Some(at as u64..at as u64 + 4);
        for p in ["41 42 43 44", "/A[B-C]+D/"] {
            assert_eq!(find(data.clone(), p, 0, Direction::Forward), want);
            let end = data.len() as u64;
            assert_eq!(find(data.clone(), p, end, Direction::Backward), want);
        }
    }

    #[test]
    fn anchors_only_match_real_ends() {
        let mut data = vec![b'a'; (2 << 20) + 5];
        assert_eq!(
            find(data.clone(), "/^a/", 1, Direction::Forward),
            Some(0..1)
        );
        let n = data.len() as u64;
        assert_eq!(
            find(data.clone(), "/a$/", 0, Direction::Forward),
            Some(n - 1..n)
        );
        data[0] = b'b';
        assert_eq!(find(data, "/^a/", 0, Direction::Forward), None);
    }

    #[test]
    fn backward_finds_nearest_previous() {
        let data = b"ab--ab--ab".to_vec();
        assert_eq!(
            find(data.clone(), "\"ab\"", 8, Direction::Backward),
            Some(4..6)
        );
        assert_eq!(find(data, "\"ab\"", 0, Direction::Backward), Some(8..10));
    }

    #[test]
    fn overlapping_matches_step_by_one() {
        let data = vec![0; 6];
        assert_eq!(
            find(data.clone(), "00 00", 1, Direction::Forward),
            Some(1..3)
        );
        assert_eq!(find(data, "00 00", 4, Direction::Backward), Some(3..5));
    }

    #[test]
    fn wraps_once_then_not_found() {
        let data = b"ab------".to_vec();
        assert_eq!(
            find(data.clone(), "\"ab\"", 3, Direction::Forward),
            Some(0..2)
        );
        assert_eq!(find(data.clone(), "\"zz\"", 3, Direction::Forward), None);
        assert_eq!(find(data, "\"zz\"", 3, Direction::Backward), None);
        assert_eq!(find(vec![], "00", 0, Direction::Forward), None);
    }

    struct Slow;
    impl ByteSource for Slow {
        fn len(&self) -> u64 {
            1 << 40
        }
        fn read_exact_at(&self, _: u64, buf: &mut [u8]) -> std::io::Result<()> {
            std::thread::sleep(Duration::from_millis(5));
            buf.fill(0);
            Ok(())
        }
    }

    #[test]
    fn cancel_stops_scan() {
        let snap = Document::new(Arc::new(Slow)).snapshot();
        let p = parse("ff", Endian::Little).unwrap();
        let scan = start(snap, p, 0, Direction::Forward);
        assert!(matches!(scan.events.recv(), Ok(ScanEvent::Progress(_))));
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
}
