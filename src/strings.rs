//! Finding text in a document, on a background thread.

use crate::document::Snapshot;
use crate::inspect::Endian;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ascii,
    Utf16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The first byte of the string.
    pub offset: u64,
    /// Length in characters; UTF-16 covers twice as many bytes.
    pub chars: u64,
    pub kind: Kind,
    /// The first `PREVIEW` characters.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Strings in offset order, following those of earlier batches.
    Batch(Vec<Found>),
    /// Bytes examined so far.
    Progress(u64),
    Done {
        truncated: bool,
    },
    Failed(String),
}

/// A running scan. Dropping it cancels it.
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

pub const MAX_RESULTS: usize = 100_000;
pub const PREVIEW: usize = 256;
const CHUNK: usize = 1 << 20;

/// Finds strings of at least `min` characters (never fewer than 2); `endian`
/// decides the byte order of UTF-16 that reads either way.
pub fn start(s: Snapshot, min: usize, endian: Endian) -> Scan {
    let (events_tx, events) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    // Below 2, each character of a UTF-16 string would be an ASCII one too.
    let finder = Finder::new(min.max(2) as u64, endian);
    std::thread::spawn(move || run(&s, finder, &stop, &events_tx));
    Scan { events, cancelled }
}

fn run(snap: &Snapshot, mut finder: Finder, cancelled: &AtomicBool, events: &Sender<Event>) {
    // The receiver may already be gone, which also means cancelled.
    let send = |event| {
        let _ = events.send(event);
    };
    let mut at = 0;
    while at < snap.len() && !finder.truncated {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let chunk = match snap.read(at, CHUNK) {
            Ok(chunk) => chunk,
            Err(e) => return send(Event::Failed(e.to_string())),
        };
        for (pos, &b) in (at..).zip(&chunk) {
            finder.push(pos, b);
        }
        at += chunk.len() as u64;
        if at == snap.len() {
            finder.finish();
        }
        send(Event::Batch(std::mem::take(&mut finder.batch)));
        send(Event::Progress(at));
    }
    send(Event::Done {
        truncated: finder.truncated,
    });
}

/// Follows both kinds of run from one chunk to the next.
///
/// Strings are found in offset order: an ASCII run and a UTF-16 run share at
/// most one byte, so the earlier of two long enough to report ends first.
struct Finder {
    min: u64,
    endian: Endian,
    ascii: Run,
    wide: Wide,
    batch: Vec<Found>,
    count: usize,
    truncated: bool,
}

impl Finder {
    fn new(min: u64, endian: Endian) -> Self {
        Self {
            min,
            endian,
            ascii: Run::default(),
            wide: Wide::default(),
            batch: Vec::new(),
            count: 0,
            truncated: false,
        }
    }

    fn push(&mut self, pos: u64, b: u8) {
        if printable(b) {
            self.ascii.push(pos, Some(b));
        } else {
            self.end_ascii();
        }
        if b != 0 && !printable(b) {
            self.end_wide();
            return;
        }
        let zero = b == 0;
        if self.wide.run.len > 0 && zero == self.wide.last_zero {
            self.end_wide();
        }
        if self.wide.run.len == 0 {
            self.wide.leads_zero = zero;
        }
        self.wide.last_zero = zero;
        self.wide.run.push(pos, (!zero).then_some(b));
    }

    fn finish(&mut self) {
        self.end_ascii();
        self.end_wide();
    }

    fn end_ascii(&mut self) {
        let Run { start, len, .. } = self.ascii;
        if len >= self.min {
            let text = std::mem::take(&mut self.ascii.text);
            self.report(start, len, Kind::Ascii, text);
        }
        self.ascii.clear();
    }

    fn end_wide(&mut self) {
        let Run { start, len, .. } = self.wide.run;
        let chars = len / 2;
        if chars >= self.min {
            // With a zero at both ends, little-endian starts one byte later.
            let ambiguous = self.wide.leads_zero && len % 2 == 1;
            let skip = u64::from(ambiguous && self.endian == Endian::Little);
            let mut text = std::mem::take(&mut self.wide.run.text);
            // A last character without its zero is not part of the string.
            text.truncate(chars.min(PREVIEW as u64) as usize);
            self.report(start + skip, chars, Kind::Utf16, text);
        }
        self.wide.run.clear();
    }

    fn report(&mut self, offset: u64, chars: u64, kind: Kind, text: String) {
        if self.count == MAX_RESULTS {
            self.truncated = true;
            return;
        }
        self.count += 1;
        self.batch.push(Found {
            offset,
            chars,
            kind,
            text,
        });
    }
}

/// Consecutive bytes and the first characters among them.
#[derive(Default)]
struct Run {
    start: u64,
    len: u64,
    text: String,
}

impl Run {
    fn push(&mut self, pos: u64, c: Option<u8>) {
        if self.len == 0 {
            self.start = pos;
        }
        self.len += 1;
        if let Some(c) = c
            && self.text.len() < PREVIEW
        {
            self.text.push(char::from(c));
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.text.clear();
    }
}

/// An alternation of characters and zeros.
#[derive(Default)]
struct Wide {
    run: Run,
    leads_zero: bool,
    last_zero: bool,
}

fn printable(b: u8) -> bool {
    b == b'\t' || (b' '..=b'~').contains(&b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        source::{ByteSource, MemSource},
    };
    use proptest::prelude::*;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    fn scan(data: Vec<u8>, min: usize, endian: Endian) -> (Vec<Found>, bool) {
        let n = data.len() as u64;
        let snap = Document::new(Arc::new(MemSource(data))).snapshot();
        let scan = start(snap, min, endian);
        let (mut all, mut scanned) = (Vec::new(), 0);
        loop {
            match scan.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::Batch(found) => all.extend(found),
                Event::Progress(p) => {
                    assert!(p >= scanned && p <= n);
                    scanned = p;
                }
                Event::Done { truncated } => {
                    assert!(truncated || scanned == n);
                    return (all, truncated);
                }
                Event::Failed(e) => panic!("{e}"),
            }
        }
    }

    fn found(offset: u64, kind: Kind, text: &str) -> Found {
        Found {
            offset,
            chars: text.len() as u64,
            kind,
            text: text.into(),
        }
    }

    fn wide_le(s: &str) -> Vec<u8> {
        s.bytes().flat_map(|b| [b, 0]).collect()
    }

    fn wide_be(s: &str) -> Vec<u8> {
        s.bytes().flat_map(|b| [0, b]).collect()
    }

    #[test]
    fn finds_ascii_and_both_utf16_orders() {
        let data = [
            b"\xffHello\xff".to_vec(),
            wide_le("Wide"),
            vec![0xff],
            wide_be("Big!"),
            vec![0xff],
            wide_be("both"),
            vec![0, 0xff],
        ]
        .concat();
        let want = |either| {
            vec![
                found(1, Kind::Ascii, "Hello"),
                found(7, Kind::Utf16, "Wide"),
                found(16, Kind::Utf16, "Big!"),
                found(either, Kind::Utf16, "both"),
            ]
        };
        assert_eq!(scan(data.clone(), 4, Endian::Little), (want(26), false));
        assert_eq!(scan(data, 4, Endian::Big), (want(25), false));
    }

    #[test]
    fn respects_the_minimum() {
        let data = b"abc\xffdefg\xffhi\tj\nklm\nnopq".to_vec();
        let want = vec![
            found(4, Kind::Ascii, "defg"),
            found(9, Kind::Ascii, "hi\tj"),
            found(18, Kind::Ascii, "nopq"),
        ];
        assert_eq!(scan(data, 4, Endian::Little).0, want);
        // Only complete pairs count.
        let data = b"a\0b\0c\0d\xffe\0f\0g\0h".to_vec();
        assert_eq!(scan(data, 4, Endian::Little).0, vec![]);
        assert_eq!(scan(vec![], 4, Endian::Little), (vec![], false));
    }

    #[test]
    fn runs_may_share_a_boundary_byte() {
        let data = b"abcd\0e\0f\0g\0".to_vec();
        let want = vec![found(0, Kind::Ascii, "abcd"), found(3, Kind::Utf16, "defg")];
        assert_eq!(scan(data, 4, Endian::Little).0, want);
        let data = b"\0a\0b\0c\0defg".to_vec();
        let want = vec![found(0, Kind::Utf16, "abcd"), found(7, Kind::Ascii, "defg")];
        assert_eq!(scan(data, 4, Endian::Little).0, want);
    }

    #[test]
    fn strings_across_chunks_are_whole() {
        let mib = 1 << 20;
        let mut data = vec![0xff; 3 * mib];
        data[mib - 3..mib + 3].copy_from_slice(b"across");
        data[2 * mib - 5..2 * mib + 5].copy_from_slice(&wide_le("split"));
        data[3 * mib - 4..].copy_from_slice(b"tail");
        let want = vec![
            found(mib as u64 - 3, Kind::Ascii, "across"),
            found(2 * mib as u64 - 5, Kind::Utf16, "split"),
            found(3 * mib as u64 - 4, Kind::Ascii, "tail"),
        ];
        assert_eq!(scan(data, 4, Endian::Little).0, want);
    }

    #[test]
    fn long_strings_are_bounded() {
        let n = 3 << 20;
        let preview = "a".repeat(PREVIEW);
        for (data, chars, kind) in [
            (vec![b'a'; n], n, Kind::Ascii),
            (wide_le(&"a".repeat(n / 2)), n / 2, Kind::Utf16),
        ] {
            let want = Found {
                offset: 0,
                chars: chars as u64,
                kind,
                text: preview.clone(),
            };
            assert_eq!(scan(data, 4, Endian::Little).0, vec![want]);
        }
    }

    #[test]
    fn stops_at_the_limit() {
        for (count, truncated) in [(MAX_RESULTS, false), (MAX_RESULTS + 1, true)] {
            // Several chunks of padding follow, holding no further string.
            let mut data = b"abcdefghij\xff".repeat(count);
            data.resize(data.len() + (2 << 20), 0xff);
            let (all, got) = scan(data, 4, Endian::Little);
            assert_eq!((all.len(), got), (MAX_RESULTS, truncated));
            assert_eq!(all[MAX_RESULTS - 1].offset, (MAX_RESULTS as u64 - 1) * 11);
        }
    }

    /// The same rules, applied to the whole buffer at once.
    fn model(data: &[u8], min: usize, endian: Endian) -> Vec<Found> {
        let printable = |b: u8| b == b'\t' || (b' '..=b'~').contains(&b);
        let mut all = Vec::new();
        let mut add = |offset: usize, kind, chars: Vec<u8>| {
            if chars.len() >= min {
                let text: String = chars.iter().take(PREVIEW).map(|&b| b as char).collect();
                all.push(Found {
                    offset: offset as u64,
                    chars: chars.len() as u64,
                    kind,
                    text,
                });
            }
        };
        let mut at = 0;
        for run in data.split(|&b| !printable(b)) {
            add(at, Kind::Ascii, run.to_vec());
            at += run.len() + 1;
        }
        let wide = |b: u8| b == 0 || printable(b);
        let mut i = 0;
        while i < data.len() {
            let mut j = i + 1;
            if wide(data[i]) {
                while j < data.len() && wide(data[j]) && (data[j] == 0) != (data[j - 1] == 0) {
                    j += 1;
                }
                let run = &data[i..j];
                let (skip, high) = match (run[0] == 0, run[run.len() - 1] == 0, endian) {
                    (false, ..) => (0, 0),
                    (true, false, _) | (true, true, Endian::Big) => (0, 1),
                    (true, true, Endian::Little) => (1, 0),
                };
                let chars = run[skip..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| p[high])
                    .collect();
                add(i + skip, Kind::Utf16, chars);
            }
            i = j;
        }
        all.sort_by_key(|f| f.offset);
        all
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]
        #[test]
        fn matches_a_simple_model(
            // Weighted so that long alternations are common.
            data in prop::collection::vec(
                prop_oneof![
                    4 => Just(0),
                    2 => Just(b'a'),
                    2 => Just(b'b'),
                    1 => Just(b'\n'),
                    1 => Just(0xff),
                ],
                0..80,
            ),
            min in 2..6usize,
            big in any::<bool>(),
        ) {
            let endian = if big { Endian::Big } else { Endian::Little };
            let want = model(&data, min, endian);
            prop_assert_eq!(scan(data, min, endian).0, want);
        }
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
        let snap = Document::new(Arc::new(Broken)).snapshot();
        let scan = start(snap, 4, Endian::Little);
        assert_eq!(scan.events.recv(), Ok(Event::Failed("unplugged".into())));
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
        let snap = Document::new(Arc::new(Slow)).snapshot();
        let scan = start(snap, 4, Endian::Little);
        assert!(matches!(scan.events.recv(), Ok(Event::Batch(_))));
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
