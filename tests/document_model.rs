use hexru::document::{Document, Mark, source::MemSource};
use proptest::prelude::*;
use std::sync::Arc;

fn doc(b: &[u8]) -> Document {
    Document::new(Arc::new(MemSource(b.to_vec())))
}
fn all(d: &Document) -> Vec<u8> {
    d.read(0, d.len() as usize).unwrap()
}

#[derive(Debug, Clone)]
enum Op {
    Over(u64, Vec<u8>),
    Ins(u64, Vec<u8>),
    Del(u64, u64),
    Undo,
    Redo,
}

fn marks(d: &Document) -> Vec<(u64, &str)> {
    let marks = d.marks.as_slice().iter();
    marks.map(|m| (m.offset, m.name.as_str())).collect()
}

/// A byte and the name of the mark on it, if any.
type Tagged = (u8, Option<String>);

fn tags(model: &[Tagged]) -> Vec<(u64, &str)> {
    let tagged = model.iter().enumerate();
    tagged
        .filter_map(|(i, (_, name))| Some((i as u64, name.as_deref()?)))
        .collect()
}

fn op() -> impl Strategy<Value = Op> {
    let bytes = || prop::collection::vec(any::<u8>(), 0..12);
    prop_oneof![
        3 => (any::<u64>(), bytes()).prop_map(|(o, b)| Op::Over(o, b)),
        3 => (any::<u64>(), bytes()).prop_map(|(o, b)| Op::Ins(o, b)),
        3 => (any::<u64>(), 0..20u64).prop_map(|(o, n)| Op::Del(o, n)),
        2 => Just(Op::Undo),
        1 => Just(Op::Redo),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn matches_vec_model(
        start in prop::collection::vec(any::<u8>(), 0..64),
        ops in prop::collection::vec(op(), 0..60),
    ) {
        let mut d = doc(&start);
        let mut states = vec![start];
        let mut at = 0;
        for op in ops {
            let mut m = states[at].clone();
            let len = m.len() as u64;
            match op {
                Op::Over(o, b) => {
                    let o = o % (len + 1);
                    d.overwrite(o, &b);
                    let end = (o as usize + b.len()).min(m.len());
                    m.splice(o as usize..end, b);
                }
                Op::Ins(o, b) => {
                    let o = o % (len + 1);
                    d.insert(o, &b);
                    m.splice(o as usize..o as usize, b);
                }
                Op::Del(o, n) => {
                    let o = o % (len + 1);
                    d.delete(o..o + n);
                    m.drain(o as usize..((o + n).min(len)) as usize);
                }
                Op::Undo => {
                    prop_assert_eq!(d.undo().is_some(), at > 0);
                    at = at.saturating_sub(1);
                    prop_assert_eq!(&all(&d), &states[at]);
                    continue;
                }
                Op::Redo => {
                    let can = at + 1 < states.len();
                    prop_assert_eq!(d.redo().is_some(), can);
                    if can { at += 1; }
                    prop_assert_eq!(&all(&d), &states[at]);
                    continue;
                }
            }
            prop_assert_eq!(&all(&d), &m);
            // Empty edits are not undo steps; everything else is.
            if d.undo_depth() > at {
                states.truncate(at + 1);
                states.push(m);
                at += 1;
            } else {
                prop_assert_eq!(&m, &states[at]);
            }
        }
    }

    #[test]
    fn marks_match_a_tagged_model(
        start in prop::collection::vec(any::<u8>(), 0..64),
        placed in prop::collection::vec((any::<usize>(), "[a-z]{0,3}"), 0..16),
        ops in prop::collection::vec(op(), 0..60),
    ) {
        let mut d = doc(&start);
        let mut m: Vec<Tagged> = start.iter().map(|&b| (b, None)).collect();
        for (o, name) in placed {
            if !m.is_empty() {
                let o = o % m.len();
                d.marks.set(o as u64, &name);
                m[o].1 = Some(name);
            }
        }
        let mut states = vec![m];
        let mut at = 0;
        for op in ops {
            let mut m = states[at].clone();
            let len = m.len() as u64;
            let untagged = |b: Vec<u8>| b.into_iter().map(|b| (b, None));
            match op {
                Op::Over(o, b) => {
                    let o = (o % (len + 1)) as usize;
                    d.overwrite(o as u64, &b);
                    for (i, b) in b.into_iter().enumerate() {
                        match m.get_mut(o + i) {
                            Some(byte) => byte.0 = b,
                            None => m.push((b, None)),
                        }
                    }
                }
                Op::Ins(o, b) => {
                    let o = (o % (len + 1)) as usize;
                    d.insert(o as u64, &b);
                    m.splice(o..o, untagged(b));
                }
                Op::Del(o, n) => {
                    let o = o % (len + 1);
                    d.delete(o..o + n);
                    m.drain(o as usize..((o + n).min(len)) as usize);
                }
                Op::Undo => {
                    d.undo();
                    at = at.saturating_sub(1);
                    prop_assert_eq!(marks(&d), tags(&states[at]));
                    continue;
                }
                Op::Redo => {
                    d.redo();
                    at = (at + 1).min(states.len() - 1);
                    prop_assert_eq!(marks(&d), tags(&states[at]));
                    continue;
                }
            }
            prop_assert_eq!(marks(&d), tags(&m));
            if d.undo_depth() > at {
                states.truncate(at + 1);
                states.push(m);
                at += 1;
            }
        }
    }
}

#[test]
fn marks_are_sorted_and_searchable() {
    let mut d = doc(b"abcdef");
    d.marks.set(4, "d");
    d.marks.set(1, "a");
    d.marks.set(4, "e");
    assert_eq!(marks(&d), [(1, "a"), (4, "e")]);
    assert_eq!(d.marks.get(4).map(|m| m.name.as_str()), Some("e"));
    assert!(d.marks.get(2).is_none());
    assert_eq!(d.marks.after(1).map(|m| m.offset), Some(4));
    assert_eq!(d.marks.after(0).map(|m| m.offset), Some(1));
    assert!(d.marks.after(4).is_none());
    assert_eq!(d.marks.before(4).map(|m| m.offset), Some(1));
    assert_eq!(d.marks.before(9).map(|m| m.offset), Some(4));
    assert!(d.marks.before(1).is_none());
    assert!(d.marks.any_in(4..5));
    assert!(!d.marks.any_in(2..4));
    assert_eq!(
        d.marks.remove(1),
        Some(Mark {
            offset: 1,
            name: "a".into()
        })
    );
    assert!(d.marks.remove(1).is_none());
    assert_eq!(marks(&d), [(4, "e")]);
}

#[test]
fn marks_follow_insert_and_delete() {
    let mut d = doc(b"abcdef");
    d.marks.set(3, "");
    d.insert(3, b"12");
    assert_eq!(marks(&d), [(5, "")]);
    d.delete(0..1);
    assert_eq!(marks(&d), [(4, "")]);
    d.insert(5, b"z");
    assert_eq!(marks(&d), [(4, "")]);
}

#[test]
fn overwriting_keeps_marks() {
    let mut d = doc(b"ab");
    d.marks.set(1, "m");
    d.overwrite(0, b"XYZ");
    assert_eq!(marks(&d), [(1, "m")]);
    d.overwrite(1, b"123456");
    assert_eq!(marks(&d), [(1, "m")]);
}

#[test]
fn undo_restores_deleted_marks() {
    let mut d = doc(b"abcdef");
    d.marks.set(2, "here");
    d.delete(1..4);
    assert!(marks(&d).is_empty());
    d.undo();
    assert_eq!(marks(&d), [(2, "here")]);
    d.redo();
    assert!(marks(&d).is_empty());
    d.undo();
    assert_eq!(marks(&d), [(2, "here")]);
}

#[test]
fn redo_restores_marks_on_inserted_bytes() {
    let mut d = doc(b"abc");
    d.insert(0, b"12");
    d.marks.set(1, "new");
    d.undo();
    assert!(marks(&d).is_empty());
    d.redo();
    assert_eq!(marks(&d), [(1, "new")]);
}

#[test]
fn marks_set_between_edit_and_undo_are_kept() {
    let mut d = doc(b"abcdef");
    d.marks.set(2, "old");
    d.delete(2..3);
    d.marks.set(2, "new");
    d.undo();
    // The newer mark follows its byte; the old one returns beside it.
    assert_eq!(marks(&d), [(2, "old"), (3, "new")]);

    d.insert(0, b"1");
    d.marks.set(0, "typed");
    d.undo();
    d.marks.set(0, "kept");
    d.redo();
    assert_eq!(
        marks(&d),
        [(0, "typed"), (1, "kept"), (3, "old"), (4, "new")]
    );
}

#[test]
fn revision_changes_on_edit_undo_redo() {
    let mut d = doc(b"abc");
    let mut seen = vec![d.revision()];
    let mut changed = |d: &Document| {
        assert!(!seen.contains(&d.revision()));
        seen.push(d.revision());
    };
    d.overwrite(0, b"X");
    changed(&d);
    d.undo();
    changed(&d);
    d.redo();
    changed(&d);
    let last = d.revision();
    d.delete(1..1);
    assert!(d.redo().is_none());
    assert_eq!(d.revision(), last);
}

#[test]
fn group_undoes_together() {
    let mut d = doc(b"abcdef");
    d.begin_group();
    d.overwrite(0, b"X");
    d.insert(3, b"YZ");
    d.end_group();
    assert_eq!(all(&d), b"XbcYZdef");
    assert_eq!(d.undo(), Some(0));
    assert_eq!(all(&d), b"abcdef");
    assert!(d.undo().is_none());
    d.redo();
    assert_eq!(all(&d), b"XbcYZdef");
}

#[test]
fn new_edit_clears_redo() {
    let mut d = doc(b"abc");
    d.overwrite(0, b"X");
    d.undo();
    d.overwrite(1, b"Y");
    assert!(d.redo().is_none());
    assert_eq!(all(&d), b"aYc");
}

#[test]
fn modified_clears_when_undone_to_save_point() {
    let mut d = doc(b"abc");
    assert!(!d.is_modified());
    d.overwrite(0, b"X");
    d.mark_saved();
    assert!(!d.is_modified());
    d.overwrite(1, b"Y");
    assert!(d.is_modified());
    d.undo();
    assert!(!d.is_modified());
    d.undo();
    assert!(d.is_modified());
    // The saved state is now unreachable, so no depth may claim to be it.
    d.overwrite(2, b"Z");
    assert!(d.is_modified());
}

#[test]
fn snapshot_is_unaffected_by_later_edits() {
    let mut d = doc(b"abc");
    d.insert(1, b"12");
    let s = d.snapshot();
    d.delete(0..4);
    d.insert(0, b"zzz");
    assert_eq!(s.len(), 5);
    assert_eq!(s.read(0, 99).unwrap(), b"a12bc");
}

#[test]
fn empty_document_insert_then_undo() {
    let mut d = doc(b"");
    assert!(d.is_empty());
    d.insert(0, b"abc");
    assert_eq!(d.len(), 3);
    d.undo();
    assert_eq!(d.len(), 0);
    assert_eq!(d.read(0, 10).unwrap(), b"");
    assert_eq!(d.read(50, 10).unwrap(), b"");
}

#[test]
fn edited_marks_added_bytes_only() {
    let mut d = doc(b"abcd");
    d.overwrite(1, b"X");
    assert_eq!(d.is_edited(0..4), [false, true, false, false]);
}

#[test]
fn typing_does_not_grow_pieces() {
    let mut d = doc(&[0; 100]);
    for i in 0..50 {
        d.overwrite(10 + i, &[1]);
    }
    assert!(d.piece_count() <= 3, "{}", d.piece_count());
}
