//! The edited document: a piece table over an untouched original.

mod marks;
pub mod save;
pub mod source;

pub use marks::{Mark, Marks};

use source::ByteSource;
use std::io;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Original,
    Added,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Piece {
    pub origin: Origin,
    pub start: u64,
    pub len: u64,
}

/// An immutable view of the document, cheap to clone and safe to send to
/// another thread.
#[derive(Clone)]
pub struct Snapshot {
    src: Arc<dyn ByteSource>,
    added: Arc<Vec<u8>>,
    pieces: Arc<Vec<Piece>>,
    len: u64,
}

impl Snapshot {
    fn new(src: Arc<dyn ByteSource>) -> Self {
        let len = src.len();
        let mut pieces = Vec::new();
        if len > 0 {
            pieces.push(Piece {
                origin: Origin::Original,
                start: 0,
                len,
            });
        }
        Self {
            src,
            added: Arc::default(),
            pieces: Arc::new(pieces),
            len,
        }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the unedited bytes are known to come from the file now at `path`.
    pub fn is_file(&self, path: &std::path::Path) -> bool {
        self.src.is_file(path)
    }

    /// Reads up to `len` bytes; the result is shorter at the end.
    pub fn read(&self, off: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = off.saturating_add(len as u64).min(self.len);
        let mut out = vec![0; end.saturating_sub(off) as usize];
        let mut done = 0;
        for (_, piece) in self.pieces_in(off..end) {
            let n = piece.len as usize;
            let buf = &mut out[done..done + n];
            match piece.origin {
                Origin::Original => self.src.read_exact_at(piece.start, buf)?,
                Origin::Added => {
                    let start = piece.start as usize;
                    buf.copy_from_slice(&self.added[start..start + n]);
                }
            }
            done += n;
        }
        Ok(out)
    }

    /// The pieces covering `range`, trimmed to it, with their offsets.
    pub(crate) fn pieces_in(&self, range: Range<u64>) -> impl Iterator<Item = (u64, Piece)> + '_ {
        let mut at = 0;
        self.pieces
            .iter()
            .map(move |p| {
                let start = at;
                at += p.len;
                (start, *p)
            })
            .skip_while({
                let from = range.start;
                move |(start, p)| start + p.len <= from
            })
            .take_while(move |(start, _)| *start < range.end)
            .map(move |(start, p)| {
                let from = start.max(range.start);
                let to = (start + p.len).min(range.end);
                let trimmed = Piece {
                    start: p.start + (from - start),
                    len: to - from,
                    ..p
                };
                (from, trimmed)
            })
    }

    /// Replaces `remove` bytes at `off`, returning the pieces taken out.
    fn splice(&mut self, off: u64, remove: u64, insert: &[Piece]) -> Vec<Piece> {
        let pieces = Arc::make_mut(&mut self.pieces);
        let from = split_at(pieces, off);
        let to = split_at(pieces, off + remove);
        let removed: Vec<Piece> = pieces.splice(from..to, insert.iter().copied()).collect();
        // Join from the right so the left index stays valid.
        for i in [from + insert.len(), from] {
            merge_with_previous(pieces, i);
        }
        self.len = self.len - remove + total(insert);
        removed
    }
}

fn total(pieces: &[Piece]) -> u64 {
    pieces.iter().map(|p| p.len).sum()
}

/// Ensures a piece boundary at `off` and returns the index of the piece there.
fn split_at(pieces: &mut Vec<Piece>, off: u64) -> usize {
    let mut at = 0;
    for i in 0..pieces.len() {
        if at == off {
            return i;
        }
        let p = pieces[i];
        if off < at + p.len {
            let left = off - at;
            pieces[i].len = left;
            let right = Piece {
                start: p.start + left,
                len: p.len - left,
                ..p
            };
            pieces.insert(i + 1, right);
            return i + 1;
        }
        at += p.len;
    }
    pieces.len()
}

fn merge_with_previous(pieces: &mut Vec<Piece>, i: usize) {
    if i == 0 || i >= pieces.len() {
        return;
    }
    let (a, b) = (pieces[i - 1], pieces[i]);
    if a.origin == b.origin && a.start + a.len == b.start {
        pieces[i - 1].len += b.len;
        pieces.remove(i);
    }
}

struct Edit {
    off: u64,
    removed: Vec<Piece>,
    inserted: Vec<Piece>,
    /// Marks lost when this was last applied, at the offsets they had before.
    dropped: Vec<Mark>,
}

pub struct Document {
    pub marks: Marks,
    state: Snapshot,
    undo: Vec<Vec<Edit>>,
    redo: Vec<Vec<Edit>>,
    group: Vec<Edit>,
    group_depth: usize,
    /// Undo depth matching the file on disk, if still reachable.
    saved: Option<usize>,
    revision: u64,
}

impl Document {
    pub fn new(src: Arc<dyn ByteSource>) -> Self {
        Self {
            marks: Marks::default(),
            state: Snapshot::new(src),
            undo: Vec::new(),
            redo: Vec::new(),
            group: Vec::new(),
            group_depth: 0,
            saved: Some(0),
            revision: 0,
        }
    }

    pub fn len(&self) -> u64 {
        self.state.len
    }

    pub fn is_empty(&self) -> bool {
        self.state.is_empty()
    }

    /// Changes whenever the contents may have.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn read(&self, off: u64, len: usize) -> io::Result<Vec<u8>> {
        self.state.read(off, len)
    }

    /// Replaces bytes in place, extending the document past its end.
    pub fn overwrite(&mut self, off: u64, bytes: &[u8]) {
        let off = off.min(self.len());
        let remove = (bytes.len() as u64).min(self.len() - off);
        self.replace(off, remove, bytes);
    }

    pub fn insert(&mut self, off: u64, bytes: &[u8]) {
        self.replace(off.min(self.len()), 0, bytes);
    }

    pub fn delete(&mut self, range: Range<u64>) {
        let start = range.start.min(self.len());
        let end = range.end.clamp(start, self.len());
        self.replace(start, end - start, &[]);
    }

    fn replace(&mut self, off: u64, remove: u64, bytes: &[u8]) {
        if remove == 0 && bytes.is_empty() {
            return;
        }
        let mut inserted = Vec::new();
        if !bytes.is_empty() {
            let added = Arc::make_mut(&mut self.state.added);
            inserted.push(Piece {
                origin: Origin::Added,
                start: added.len() as u64,
                len: bytes.len() as u64,
            });
            added.extend_from_slice(bytes);
        }
        let removed = self.state.splice(off, remove, &inserted);
        let dropped = self.marks.splice(off, remove, bytes.len() as u64);
        self.revision += 1;
        self.redo.clear();
        if self.saved.is_some_and(|s| s > self.undo.len()) {
            self.saved = None;
        }
        self.group.push(Edit {
            off,
            removed,
            inserted,
            dropped,
        });
        if self.group_depth == 0 {
            self.flush_group();
        }
    }

    /// Edits until the matching `end_group` undo as one step.
    pub fn begin_group(&mut self) {
        self.group_depth += 1;
    }

    pub fn end_group(&mut self) {
        self.group_depth = self.group_depth.saturating_sub(1);
        if self.group_depth == 0 {
            self.flush_group();
        }
    }

    fn flush_group(&mut self) {
        if !self.group.is_empty() {
            self.undo.push(std::mem::take(&mut self.group));
        }
    }

    /// Undoes one step and returns the offset it touched.
    pub fn undo(&mut self) -> Option<u64> {
        self.flush_group();
        let mut step = self.undo.pop()?;
        for e in step.iter_mut().rev() {
            self.state.splice(e.off, total(&e.inserted), &e.removed);
            self.marks
                .replay(e.off, total(&e.inserted), total(&e.removed), &mut e.dropped);
        }
        self.revision += 1;
        let off = step.first().map(|e| e.off);
        self.redo.push(step);
        off
    }

    pub fn redo(&mut self) -> Option<u64> {
        let mut step = self.redo.pop()?;
        for e in &mut step {
            self.state.splice(e.off, total(&e.removed), &e.inserted);
            self.marks
                .replay(e.off, total(&e.removed), total(&e.inserted), &mut e.dropped);
        }
        self.revision += 1;
        let off = step.first().map(|e| e.off);
        self.undo.push(step);
        off
    }

    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn is_modified(&self) -> bool {
        !self.group.is_empty() || self.saved != Some(self.undo.len())
    }

    pub fn mark_saved(&mut self) {
        self.flush_group();
        self.saved = Some(self.undo.len());
    }

    /// Drops undo and redo; the document then counts as unsaved.
    pub(crate) fn forget_history(&mut self) {
        self.flush_group();
        self.undo.clear();
        self.redo.clear();
        self.saved = None;
    }

    /// Makes later reads see the current contents of `path`. Returns whether
    /// unedited bytes come from that file at all.
    pub fn refresh_from(&mut self, path: &std::path::Path) -> bool {
        let same = self.state.src.is_file(path);
        if same {
            self.state.src.drop_cache();
            self.revision += 1;
        }
        same
    }

    /// Starts over on `src`, dropping undo history but keeping the marks.
    pub(crate) fn reset(&mut self, src: Arc<dyn ByteSource>, saved: bool) {
        let marks = std::mem::take(&mut self.marks);
        let revision = self.revision + 1;
        *self = Self {
            marks,
            revision,
            ..Self::new(src)
        };
        if !saved {
            self.saved = None;
        }
    }

    /// For each byte in `range`, whether it differs in origin from the file.
    pub fn is_edited(&self, range: Range<u64>) -> Vec<bool> {
        let range = range.start..range.end.min(self.len());
        self.state
            .pieces_in(range)
            .flat_map(|(_, p)| std::iter::repeat_n(p.origin == Origin::Added, p.len as usize))
            .collect()
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.clone()
    }

    pub fn piece_count(&self) -> usize {
        self.state.pieces.len()
    }
}
