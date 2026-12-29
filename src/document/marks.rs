//! Bookmarks and how edits move them.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub offset: u64,
    /// Empty means unnamed.
    pub name: String,
}

/// Sorted by offset, at most one per offset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks(Vec<Mark>);

impl Marks {
    pub fn as_slice(&self) -> &[Mark] {
        &self.0
    }

    pub fn get(&self, offset: u64) -> Option<&Mark> {
        self.find(offset).ok().map(|i| &self.0[i])
    }

    pub fn set(&mut self, offset: u64, name: &str) {
        let name = name.to_string();
        match self.find(offset) {
            Ok(i) => self.0[i].name = name,
            Err(i) => self.0.insert(i, Mark { offset, name }),
        }
    }

    pub fn remove(&mut self, offset: u64) -> Option<Mark> {
        self.find(offset).ok().map(|i| self.0.remove(i))
    }

    /// The first mark strictly after `offset`.
    pub fn after(&self, offset: u64) -> Option<&Mark> {
        self.0.get(self.0.partition_point(|m| m.offset <= offset))
    }

    /// The last mark strictly before `offset`.
    pub fn before(&self, offset: u64) -> Option<&Mark> {
        self.0[..self.lower_bound(offset)].last()
    }

    pub fn any_in(&self, range: Range<u64>) -> bool {
        let first = self.0.get(self.lower_bound(range.start));
        first.is_some_and(|m| m.offset < range.end)
    }

    /// Follows an edit; returns the marks whose bytes went away.
    pub(super) fn splice(&mut self, off: u64, remove: u64, insert: u64) -> Vec<Mark> {
        let from = self.lower_bound(off + remove.min(insert));
        let to = self.lower_bound(off + remove);
        for mark in &mut self.0[to..] {
            mark.offset = mark.offset - remove + insert;
        }
        self.0.drain(from..to).collect()
    }

    /// Follows an undone or redone edit: brings back the marks its opposite
    /// dropped and leaves in `dropped` the ones it drops itself.
    pub(super) fn replay(&mut self, off: u64, remove: u64, insert: u64, dropped: &mut Vec<Mark>) {
        let lost = self.splice(off, remove, insert);
        for mark in std::mem::replace(dropped, lost) {
            if let Err(i) = self.find(mark.offset) {
                self.0.insert(i, mark);
            }
        }
    }

    fn find(&self, offset: u64) -> Result<usize, usize> {
        self.0.binary_search_by_key(&offset, |m| m.offset)
    }

    fn lower_bound(&self, offset: u64) -> usize {
        self.0.partition_point(|m| m.offset < offset)
    }
}
