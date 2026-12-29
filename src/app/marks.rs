//! Bookmarks: toggling, jumping and remembering them.

use super::App;
use crate::bookmarks::Store;
use crate::document::Marks;
use std::path::PathBuf;

/// Where bookmarks are kept, and what was last kept there.
pub(super) struct Remembered {
    store: Option<Store>,
    marks: Marks,
    /// A stored file that could not be loaded, to be kept when replaced.
    unread: Option<PathBuf>,
}

impl Remembered {
    pub(super) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            store: dir.map(Store::new),
            marks: Marks::default(),
            unread: None,
        }
    }
}

impl App {
    /// Loads what was remembered for the file, leaving out marks past its end.
    pub(super) fn load_bookmarks(&mut self) {
        let Some(store) = &self.remembered.store else {
            return;
        };
        match store.load(&self.path) {
            Ok(saved) => {
                let len = self.doc.len();
                for mark in saved.as_slice().iter().take_while(|m| m.offset < len) {
                    self.doc.marks.set(mark.offset, &mark.name);
                }
                self.remembered.marks = self.doc.marks.clone();
            }
            Err(e) => {
                self.remembered.unread = Some(store.stored_file(&self.path));
                self.error(e);
            }
        }
    }

    /// Remembers changed bookmarks, unless they belong to unsaved edits.
    pub fn sync_bookmarks(&mut self) {
        if !self.doc.is_modified() && self.doc.marks != self.remembered.marks {
            self.remember_bookmarks();
        }
    }

    pub(super) fn remember_bookmarks(&mut self) {
        let Some(store) = &self.remembered.store else {
            return;
        };
        // Also after a failure, so that it is reported once and not per key.
        self.remembered.marks = self.doc.marks.clone();
        let saved = store.stored_file(&self.path);
        if self.remembered.unread.as_ref() == Some(&saved) {
            if let Err(e) = store.set_aside(&saved) {
                let text =
                    format!("Cannot remember bookmarks: cannot move the old file aside: {e}");
                return self.error(text);
            }
            self.remembered.unread = None;
        }
        if let Err(e) = store.save(&self.path, &self.doc.marks) {
            self.error(format!("Cannot remember bookmarks: {e}"));
        }
    }

    pub(super) fn toggle_bookmark(&mut self) {
        if self.doc.marks.remove(self.cursor).is_none() {
            self.set_bookmark("");
        }
    }

    /// Adds or renames the bookmark at the cursor; an empty name keeps the old.
    pub(super) fn set_bookmark(&mut self, name: &str) {
        if self.cursor >= self.doc.len() {
            return self.error("Nothing to bookmark here");
        }
        if !name.is_empty() || self.doc.marks.get(self.cursor).is_none() {
            self.doc.marks.set(self.cursor, name);
        }
    }

    pub(super) fn next_bookmark(&mut self) {
        let next = self.doc.marks.after(self.cursor);
        let first = self.doc.marks.as_slice().first();
        self.jump_to_bookmark(next.map(|m| m.offset), first.map(|m| m.offset));
    }

    pub(super) fn prev_bookmark(&mut self) {
        let prev = self.doc.marks.before(self.cursor);
        let last = self.doc.marks.as_slice().last();
        self.jump_to_bookmark(prev.map(|m| m.offset), last.map(|m| m.offset));
    }

    fn jump_to_bookmark(&mut self, ahead: Option<u64>, around: Option<u64>) {
        match (ahead, around) {
            (Some(offset), _) => self.move_to(offset),
            (None, Some(offset)) => {
                self.move_to(offset);
                self.info("Bookmarks wrapped around");
            }
            (None, None) => self.error("No bookmarks yet"),
        }
    }
}
