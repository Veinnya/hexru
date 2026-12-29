//! Changing bytes: typing, deleting, copying and pasting.

use super::{App, Mode, Pane};
use crate::clip::{self, CopyFormat};
use std::ops::Range;

const MAX_COPY: u64 = 16 << 20;

impl App {
    fn may_edit(&mut self) -> bool {
        if self.readonly {
            self.error("The file is open read-only");
        } else {
            // A running search holds offsets that are about to go stale.
            self.scan = None;
            self.found = None;
        }
        !self.readonly
    }

    /// Refuses to change anything where only the second file has bytes.
    fn past_end(&mut self) -> bool {
        let past = !self.is_typing()
            && self.selection().is_none()
            && self.cursor > 0
            && self.cursor >= self.doc.len();
        if past {
            self.error("This is past the end of the file");
        }
        past
    }

    pub(super) fn start_typing(&mut self, mode: Mode, skip: u64) {
        if !self.may_edit() {
            return;
        }
        self.set_mode(mode);
        self.move_to(self.cursor + skip);
    }

    /// The selection, or else the byte under the cursor.
    fn target(&self) -> Range<u64> {
        let end = (self.cursor + 1).min(self.doc.len());
        self.selection().unwrap_or(self.cursor.min(end)..end)
    }

    fn leave_visual(&mut self) {
        if self.mode == Mode::Visual {
            self.set_mode(Mode::Normal);
        }
    }

    pub(super) fn delete(&mut self) {
        if !self.may_edit() || self.past_end() {
            return;
        }
        let range = self.target();
        self.doc.delete(range.clone());
        self.leave_visual();
        self.move_to(range.start);
    }

    pub(super) fn undo(&mut self) {
        if !self.may_edit() {
            return;
        }
        match self.doc.undo() {
            Some(offset) => self.move_to(offset),
            None => self.info("Nothing to undo"),
        }
    }

    pub(super) fn redo(&mut self) {
        if !self.may_edit() {
            return;
        }
        match self.doc.redo() {
            Some(offset) => self.move_to(offset),
            None => self.info("Nothing to redo"),
        }
    }

    pub(super) fn copy(&mut self, format: CopyFormat) {
        let range = self.target();
        let len = range.end - range.start;
        if len == 0 {
            return self.info("Nothing to copy");
        }
        if len > MAX_COPY {
            return self.error("That is too much to copy; the limit is 16 MiB");
        }
        let Some(bytes) = self.read_view(range.start, len as usize) else {
            return;
        };
        if let Err(e) = self.clipboard.set(clip::format(&bytes, format)) {
            return self.error(e);
        }
        if self.mode == Mode::Visual {
            self.leave_visual();
            self.move_to(range.start);
        }
        let kind = match format {
            CopyFormat::Hex => "",
            CopyFormat::Text => " as text",
            CopyFormat::CArray => " as C array",
        };
        self.info(format!("Copied {}{kind}", count(len)));
    }

    pub(super) fn paste_clipboard(&mut self, as_text: bool) {
        if !self.may_edit() {
            return;
        }
        match self.clipboard.get() {
            Ok(text) => self.paste(&text, as_text),
            Err(e) => self.error(e),
        }
    }

    /// Inserts at the cursor, over the selection, or in replace mode over
    /// what is there.
    pub(super) fn paste(&mut self, text: &str, as_text: bool) {
        if !self.may_edit() || self.past_end() {
            return;
        }
        let bytes = match clip::parse_paste(text, as_text) {
            Ok(bytes) => bytes,
            Err(e) => return self.error(e),
        };
        let len = bytes.len() as u64;
        self.half = false;
        match self.mode {
            Mode::Replace => {
                self.doc.overwrite(self.cursor, &bytes);
                self.move_to(self.cursor + len);
            }
            Mode::Insert => {
                self.doc.insert(self.cursor, &bytes);
                self.move_to(self.cursor + len);
            }
            _ => {
                let selected = self.selection().unwrap_or(self.cursor..self.cursor);
                self.doc.begin_group();
                self.doc.delete(selected.clone());
                self.doc.insert(selected.start, &bytes);
                self.doc.end_group();
                self.leave_visual();
                self.move_to(selected.start);
            }
        }
        self.info(format!("Pasted {}", count(len)));
    }

    pub(super) fn type_char(&mut self, c: char) {
        match self.pane {
            Pane::Text => {
                self.scan = None;
                let mut buf = [0; 4];
                let bytes = c.encode_utf8(&mut buf).as_bytes();
                if self.mode == Mode::Insert {
                    self.doc.insert(self.cursor, bytes);
                } else {
                    self.doc.overwrite(self.cursor, bytes);
                }
                self.move_to(self.cursor + bytes.len() as u64);
            }
            Pane::Hex => {
                if let Some(digit) = c.to_digit(16) {
                    self.type_digit(digit as u8);
                }
            }
        }
    }

    fn type_digit(&mut self, digit: u8) {
        self.scan = None;
        if self.mode == Mode::Insert && !self.half {
            self.doc.insert(self.cursor, &[digit << 4]);
            self.half = true;
            self.scroll_to_cursor();
            return;
        }
        let Some(old) = self.read_view(self.cursor, 1) else {
            return;
        };
        // Empty at the end of the file, where replacing extends it.
        let old = old.first().copied().unwrap_or(0);
        if self.half {
            self.doc.overwrite(self.cursor, &[old & 0xf0 | digit]);
            self.move_to(self.cursor + 1);
        } else {
            self.doc.overwrite(self.cursor, &[digit << 4 | old & 0x0f]);
            self.half = true;
        }
    }

    pub(super) fn backspace(&mut self) {
        self.scan = None;
        if self.mode == Mode::Insert && self.half {
            self.doc.delete(self.cursor..self.cursor + 1);
            self.move_to(self.cursor);
        } else if self.cursor > 0 && !self.half {
            if self.mode == Mode::Insert {
                self.doc.delete(self.cursor - 1..self.cursor);
            }
            self.move_to(self.cursor - 1);
        } else {
            self.half = false;
        }
    }
}

fn count(n: u64) -> String {
    match n {
        1 => "1 byte".into(),
        n => format!("{n} bytes"),
    }
}
