//! Measuring how random each part of a document is, on a background thread.

use crate::document::Snapshot;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A row and its entropy; rows arrive from the top.
    Row(u16, f32),
    Done,
    Failed(String),
}

/// A running measurement. Dropping it cancels it.
pub struct Scan {
    pub events: Receiver<Event>,
    cancelled: Arc<AtomicBool>,
}

impl Scan {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Slices smaller than this are measured together with their surroundings.
const MIN_WINDOW: u64 = 1 << 10;
const BLOCK: u64 = 16 << 10;
const BLOCKS: u64 = 16;
/// Larger slices are sampled.
const WHOLE: u64 = BLOCKS * BLOCK;

/// The bytes that row `row` of `rows` stands for, out of `len`.
pub fn slice(len: u64, rows: u16, row: u16) -> Range<u64> {
    if rows == 0 {
        return 0..0;
    }
    let edge = |row: u32| {
        let at = (u128::from(row) * u128::from(len)).div_ceil(u128::from(rows));
        at.min(u128::from(len)) as u64
    };
    edge(row.into())..edge(u32::from(row) + 1)
}

/// The row whose slice holds `offset`; the last one for an offset past the end.
pub fn row_of(len: u64, rows: u16, offset: u64) -> u16 {
    if rows == 0 || len == 0 {
        return 0;
    }
    let row = u128::from(offset) * u128::from(rows) / u128::from(len);
    row.min(u128::from(rows - 1)) as u16
}

/// The entropy of `bytes` in bits per byte, from 0 to 8. Fewer than 256 bytes
/// cannot use every value, so they stay below 8.
pub fn entropy(bytes: &[u8]) -> f32 {
    let n = bytes.len();
    if n < 2 {
        return 0.0;
    }
    let mut counts = [0u64; 256];
    for &b in bytes {
        counts[usize::from(b)] += 1;
    }
    let bits: f64 = counts
        .iter()
        .filter(|&&count| count > 0)
        .map(|&count| {
            let p = count as f64 / n as f64;
            p * p.recip().log2()
        })
        .sum();
    bits as f32
}

/// Whether a row starting at `start`, out of `len`, lies wholly past the end of
/// a document of `doc_len` bytes, and so has nothing to measure.
pub fn past_end(doc_len: u64, len: u64, start: u64) -> bool {
    len > doc_len && start >= doc_len
}

/// Measures the slice of each of `rows` rows that divide `len` bytes, which
/// may be more than the document holds.
pub fn start(s: Snapshot, len: u64, rows: u16) -> Scan {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    std::thread::spawn(move || run(&s, len, rows, &stop, &events_tx));
    Scan { events, cancelled }
}

fn run(snap: &Snapshot, len: u64, rows: u16, cancelled: &AtomicBool, events: &Sender<Event>) {
    // The receiver may already be gone, which also means cancelled.
    let send = |event| {
        let _ = events.send(event);
    };
    let rows_to_measure = if snap.is_empty() { 0 } else { rows };
    for row in 0..rows_to_measure {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let slice = slice(len, rows, row);
        if past_end(snap.len(), len, slice.start) {
            break;
        }
        let range = window(snap.len(), slice.start..slice.end.min(snap.len()));
        match sample(snap, range) {
            Ok(bytes) => send(Event::Row(row, entropy(&bytes))),
            Err(e) => return send(Event::Failed(e.to_string())),
        }
    }
    send(Event::Done);
}

/// What to measure for `slice`: itself, or if it is small, the bytes around it.
fn window(len: u64, slice: Range<u64>) -> Range<u64> {
    let size = slice.end - slice.start;
    if size >= MIN_WINDOW {
        return slice;
    }
    let middle = slice.start + size / 2;
    let half = MIN_WINDOW / 2;
    middle.saturating_sub(half)..middle.saturating_add(half).min(len)
}

/// All of `range`, or evenly spread blocks of it, the first and last included.
fn sample(snap: &Snapshot, range: Range<u64>) -> io::Result<Vec<u8>> {
    let size = range.end - range.start;
    if size <= WHOLE {
        return snap.read(range.start, size as usize);
    }
    let mut bytes = Vec::with_capacity(WHOLE as usize);
    for i in 0..BLOCKS {
        let skip = u128::from(size - BLOCK) * u128::from(i) / u128::from(BLOCKS - 1);
        bytes.extend(snap.read(range.start + skip as u64, BLOCK as usize)?);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        source::{ByteSource, MemSource},
    };
    use proptest::prelude::*;
    use std::sync::Mutex;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    fn snapshot(source: Arc<dyn ByteSource>) -> Snapshot {
        Document::new(source).snapshot()
    }

    /// The values of all rows, which must arrive in order and end with `Done`.
    fn measure(source: Arc<dyn ByteSource>, rows: u16) -> Vec<f32> {
        let snap = snapshot(source);
        let len = snap.len();
        let scan = start(snap, len, rows);
        let mut values = Vec::new();
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::Row(row, value) => {
                    assert_eq!(usize::from(row), values.len());
                    values.push(value);
                }
                Event::Done => break,
                Event::Failed(e) => panic!("{e}"),
            }
        }
        assert!(scan.events.recv().is_err());
        values
    }

    /// Records every read; each is filled with one byte, alternately 0 and 1.
    struct Counting {
        len: u64,
        reads: Mutex<Vec<Range<u64>>>,
    }

    impl Counting {
        fn new(len: u64) -> Arc<Self> {
            Arc::new(Self {
                len,
                reads: Mutex::default(),
            })
        }

        fn reads(&self) -> Vec<Range<u64>> {
            self.reads.lock().unwrap().clone()
        }
    }

    impl ByteSource for Counting {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_exact_at(&self, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
            let mut reads = self.reads.lock().unwrap();
            buf.fill((reads.len() % 2) as u8);
            reads.push(off..off + buf.len() as u64);
            Ok(())
        }
    }

    proptest! {
        #[test]
        fn slices_cover_the_file_once(
            len in prop_oneof![0..300u64, any::<u64>(), u64::MAX - 300..=u64::MAX],
            rows in 0..300u16,
        ) {
            if rows == 0 || len == 0 {
                prop_assert_eq!(slice(len, rows, 0), 0..0);
                prop_assert_eq!(row_of(len, rows, 0), 0);
                prop_assert_eq!(row_of(len, rows, u64::MAX), 0);
            } else {
                let mut at = 0;
                for row in 0..rows {
                    let s = slice(len, rows, row);
                    prop_assert_eq!(s.start, at);
                    prop_assert!(s.end >= s.start);
                    prop_assert!(s.end - s.start <= len / u64::from(rows) + 1);
                    if !s.is_empty() {
                        prop_assert_eq!(row_of(len, rows, s.start), row);
                        prop_assert_eq!(row_of(len, rows, s.end - 1), row);
                    }
                    at = s.end;
                }
                prop_assert_eq!(at, len);
                prop_assert_eq!(row_of(len, rows, len), rows - 1);
                prop_assert_eq!(row_of(len, rows, u64::MAX), rows - 1);
            }
        }
    }

    fn close(value: f32, want: f32) -> bool {
        (value - want).abs() < 1e-4
    }

    #[test]
    fn entropy_of_known_data() {
        assert_eq!(entropy(&[]), 0.0);
        assert_eq!(entropy(&[7]), 0.0);
        assert_eq!(entropy(&[0; 1024]), 0.0);
        assert!(close(entropy(&[[1; 512], [2; 512]].concat()), 1.0));
        let all: Vec<u8> = (0..=255).collect();
        assert!(close(entropy(&all), 8.0));
        // Few bytes can only use few values, and so read low.
        assert!(close(entropy(&all[..16]), 4.0));
        assert!(close(entropy(&[1, 2]), 1.0));
        assert!(close(entropy(&[[1; 8], [2; 8]].concat()), 1.0));
    }

    #[test]
    fn tiny_text_does_not_look_random() {
        let value = entropy(b"abcdefgh");
        assert!(value < 5.0, "{value}");
    }

    #[test]
    fn kinds_of_data_are_told_apart() {
        let mut state = 1u64;
        let random: Vec<u8> = (0..1024)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 56) as u8
            })
            .collect();
        assert!(entropy(&random) >= 7.2);
        let text = b"The quick brown fox jumps over the lazy dog, then naps. ".repeat(19);
        let value = entropy(&text[..1024]);
        assert!(value > 1.0 && value < 7.2, "{value}");
        assert!(entropy(&[0; 1024]) < 1.0);
    }

    #[test]
    fn large_slices_are_sampled() {
        let source = Counting::new(1 << 40);
        let values = measure(source.clone(), 40);
        assert_eq!(values.len(), 40);
        // One histogram over blocks of zeros and of ones, half each.
        assert!(values.iter().all(|&v| close(v, 1.0)), "{values:?}");
        let reads = source.reads();
        assert_eq!(reads.len(), 40 * 16);
        for (row, blocks) in (0..).zip(reads.chunks(16)) {
            let s = slice(1 << 40, 40, row);
            assert_eq!(blocks[0].start, s.start);
            assert_eq!(blocks[15].end, s.end);
            assert!(blocks.iter().all(|b| b.end - b.start == 16 << 10));
            assert!(blocks.windows(2).all(|w| w[0].end <= w[1].start));
        }
    }

    #[test]
    fn only_slices_over_the_limit_are_sampled() {
        let source = Counting::new(256 << 10);
        measure(source.clone(), 1);
        let whole = 0..256 << 10;
        assert_eq!(source.reads(), [whole]);
        let source = Counting::new((256 << 10) + 1);
        measure(source.clone(), 1);
        let reads = source.reads();
        assert_eq!(reads.len(), 16);
        assert_eq!(reads[15].end, (256 << 10) + 1);
        // Positions near the top of the address space do not overflow.
        let source = Counting::new(u64::MAX);
        measure(source.clone(), 2);
        assert_eq!(source.reads()[31].end, u64::MAX);
    }

    #[test]
    fn small_slices_measure_a_kib_around_them() {
        let source = Counting::new(8000);
        measure(source.clone(), 80);
        let reads = source.reads();
        assert_eq!(reads.len(), 80);
        // Slices of 100 bytes: the window is centred and clipped to the file.
        assert_eq!(reads[0], 0..562);
        assert_eq!(reads[40], 3538..4562);
        assert_eq!(reads[79], 7438..8000);
    }

    #[test]
    fn small_files_measure_their_surroundings() {
        let data: Vec<u8> = (0..100).collect();
        let want = entropy(&data);
        let values = measure(Arc::new(MemSource(data)), 40);
        assert_eq!(values, vec![want; 40]);
        // Fewer bytes than rows leaves some slices empty.
        let values = measure(Arc::new(MemSource(vec![1, 2, 3])), 40);
        assert_eq!(values, vec![entropy(&[1, 2, 3]); 40]);
        assert_eq!(measure(Arc::new(MemSource(vec![])), 40), Vec::<f32>::new());
        assert_eq!(measure(Arc::new(MemSource(vec![1])), 0), Vec::<f32>::new());
    }

    #[test]
    fn entropy_covers_a_longer_extent() {
        let scan = start(snapshot(Arc::new(MemSource(vec![0; 100]))), 1000, 10);
        let next = || scan.events.recv_timeout(Duration::from_secs(20));
        assert_eq!(next(), Ok(Event::Row(0, 0.0)));
        assert_eq!(next(), Ok(Event::Done));
        assert!(next().is_err());
    }

    struct Broken;
    impl ByteSource for Broken {
        fn len(&self) -> u64 {
            8
        }
        fn read_exact_at(&self, _: u64, _: &mut [u8]) -> std::io::Result<()> {
            Err(std::io::Error::other("unplugged"))
        }
    }

    #[test]
    fn read_errors_are_reported() {
        let scan = start(snapshot(Arc::new(Broken)), 8, 4);
        assert_eq!(scan.events.recv(), Ok(Event::Failed("unplugged".into())));
        assert!(scan.events.recv().is_err());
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
    fn cancel_stops_the_scan() {
        let scan = start(snapshot(Arc::new(Slow)), 1 << 40, u16::MAX);
        assert!(matches!(scan.events.recv(), Ok(Event::Row(0, _))));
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
