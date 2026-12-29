//! The fields a template found: a tree, and which field covers each offset.

use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// `length`, or `[2]` for an item of a repeat.
    pub name: String,
    pub start: u64,
    pub end: u64,
    pub parent: Option<u32>,
    pub depth: u8,
    /// It may have children.
    pub group: bool,
    /// It ran past the end.
    pub cut: bool,
    /// As displayed, at most 64 characters.
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    items: Vec<Field>,
    /// Sorted and apart; each offset belongs to the shortest field on it.
    spans: Vec<Span>,
    problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    start: u64,
    end: u64,
    field: u32,
}

impl Fields {
    /// `items` are in tree order, parents first.
    pub(super) fn new(items: Vec<Field>, problem: Option<String>) -> Self {
        let spans = spans(&items);
        Self {
            items,
            spans,
            problem,
        }
    }

    pub fn items(&self) -> &[Field] {
        &self.items
    }

    /// The first failure, as `line N: …`, without the template's name.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// The shortest field (not group) covering the offset.
    pub fn at(&self, offset: u64) -> Option<u32> {
        let span = self.spans.get(self.first_after(offset))?;
        (span.start <= offset).then_some(span.field)
    }

    /// For each offset of `range`: `None` outside fields, else whether it
    /// takes the alternate colour.
    pub fn colours(&self, range: Range<u64>) -> Vec<Option<bool>> {
        let len = range.end.saturating_sub(range.start);
        let mut colours = vec![None; len as usize];
        let first = self.first_after(range.start);
        for (i, span) in self.spans.iter().enumerate().skip(first) {
            if span.start >= range.end {
                break;
            }
            let from = span.start.max(range.start) - range.start;
            let to = span.end.min(range.end) - range.start;
            colours[from as usize..to as usize].fill(Some(i % 2 == 1));
        }
        colours
    }

    /// The index of the first span ending after `offset`.
    fn first_after(&self, offset: u64) -> usize {
        self.spans.partition_point(|s| s.end <= offset)
    }

    /// Such as `chunks[2].length`.
    pub fn path(&self, i: u32) -> String {
        let mut names = Vec::new();
        let mut next = Some(i);
        while let Some(item) = next.and_then(|i| self.items.get(i as usize)) {
            names.push(item.name.as_str());
            next = item.parent;
        }
        let mut path = String::new();
        for name in names.into_iter().rev() {
            join(&mut path, name);
        }
        path
    }

    /// Calls `f` for every item in order with its path, without building each
    /// path anew.
    pub fn for_each_path(&self, mut f: impl FnMut(u32, &Field, &str)) {
        let mut path = String::new();
        // Where the path of the enclosing item at each depth ends.
        let mut ends = Vec::new();
        for (i, item) in (0u32..).zip(&self.items) {
            ends.truncate(item.depth.into());
            path.truncate(ends.last().copied().unwrap_or(0));
            join(&mut path, &item.name);
            ends.push(path.len());
            f(i, item, &path);
        }
    }

    /// Whether item `i` here and item `j` of `other` have the same path.
    pub fn same_path(&self, i: u32, other: &Fields, j: u32) -> bool {
        let (mut i, mut j) = (Some(i), Some(j));
        while let (Some(a), Some(b)) = (i, j) {
            let a = self.items.get(a as usize);
            let b = other.items.get(b as usize);
            if a.map(|a| &a.name) != b.map(|b| &b.name) {
                return false;
            }
            (i, j) = (a.and_then(|a| a.parent), b.and_then(|b| b.parent));
        }
        i.is_none() && j.is_none()
    }
}

/// Adds the name of an item to the path of its parent.
fn join(path: &mut String, name: &str) {
    if !path.is_empty() && !name.starts_with('[') {
        path.push('.');
    }
    path.push_str(name);
}

/// Sweeps the starts and ends of the fields, keeping those that are open.
fn spans(items: &[Field]) -> Vec<Span> {
    // Where each field with bytes opens (true) and closes.
    let mut edges = Vec::new();
    for (i, item) in (0u32..).zip(items) {
        if !item.group && item.start < item.end {
            let key = (item.end - item.start, i);
            edges.push((item.start, true, key));
            edges.push((item.end, false, key));
        }
    }
    edges.sort_unstable();
    let mut open = BTreeSet::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut edges = edges.into_iter().peekable();
    while let Some((at, opens, key)) = edges.next() {
        if opens {
            open.insert(key);
        } else {
            open.remove(&key);
        }
        let Some(&(next, ..)) = edges.peek() else {
            break;
        };
        if next == at {
            continue;
        }
        let Some(&(_, field)) = open.first() else {
            continue;
        };
        match spans.last_mut() {
            Some(last) if last.field == field && last.end == at => last.end = next,
            _ => spans.push(Span {
                start: at,
                end: next,
                field,
            }),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn field(name: &str, start: u64, end: u64, parent: Option<u32>, group: bool) -> Field {
        Field {
            name: name.into(),
            start,
            end,
            parent,
            depth: 0,
            group,
            cut: false,
            value: String::new(),
        }
    }

    #[test]
    fn paths_join_names_and_items() {
        let fields = Fields::new(
            vec![
                field("chunks", 0, 4, None, true),
                field("[2]", 0, 4, Some(0), true),
                field("length", 0, 4, Some(1), false),
            ],
            None,
        );
        assert_eq!(fields.path(2), "chunks[2].length");
        assert_eq!(fields.path(1), "chunks[2]");
        assert_eq!(fields.path(0), "chunks");
        assert_eq!(fields.path(3), "");
    }

    proptest! {
        #[test]
        fn spans_match_a_plain_model(
            ranges in prop::collection::vec((0..60u64, 0..20u64, any::<bool>()), 0..40),
        ) {
            let items = ranges
                .iter()
                .map(|&(start, len, group)| field("f", start, start + len, None, group))
                .collect();
            let fields = Fields::new(items, None);
            // The shortest covering field, the earlier one on a tie.
            let owner = |offset: u64| {
                ranges
                    .iter()
                    .enumerate()
                    .filter(|&(_, &(s, len, group))| !group && (s..s + len).contains(&offset))
                    .min_by_key(|&(i, &(_, len, _))| (len, i))
                    .map(|(i, _)| i as u32)
            };
            let colours = fields.colours(0..90);
            prop_assert_eq!(colours.len(), 90);
            let mut last: Option<(u32, bool)> = None;
            for offset in 0..90 {
                let want = owner(offset);
                prop_assert_eq!(fields.at(offset), want, "{}", offset);
                let colour = colours[offset as usize];
                prop_assert_eq!(colour.is_some(), want.is_some(), "{}", offset);
                if let (Some(field), Some(colour)) = (want, colour) {
                    if let Some((before, was)) = last {
                        // One span keeps its colour; the next one differs,
                        // also across a gap.
                        let same = before == field && owner(offset - 1) == Some(field);
                        prop_assert_eq!(colour == was, same, "{}", offset);
                    }
                    last = Some((field, colour));
                }
            }
            for start in [3, 41] {
                prop_assert_eq!(&fields.colours(start..start + 9)[..], &colours[start as usize..][..9]);
            }
        }
    }
}
