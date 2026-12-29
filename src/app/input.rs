//! Keys, pasted text and the mouse.

use super::lists::PAGE;
use super::{Action, App, Lookup, Mode, Pane, hex_column};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as MatcherConfig, Matcher};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

const WHEEL_ROWS: i64 = 3;

impl App {
    pub fn on_key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        self.message = None;
        match self.mode {
            Mode::Confirm => self.answer(matches!(k.code, KeyCode::Char('y' | 'Y'))),
            Mode::Command
            | Mode::Search
            | Mode::Palette
            | Mode::Bookmarks
            | Mode::Strings
            | Mode::Fields => {
                self.edit_input(k);
            }
            _ => self.follow_binding(k),
        }
        self.sync_bookmarks();
    }

    fn follow_binding(&mut self, k: KeyEvent) {
        self.pending.push(k);
        match self.config.keymap.lookup(self.mode, &self.pending) {
            Lookup::Action(action) => {
                self.pending.clear();
                self.dispatch(action);
            }
            Lookup::Pending => {}
            Lookup::None => {
                // Keys that turned out not to be a binding are ordinary typing.
                for key in std::mem::take(&mut self.pending) {
                    if self.is_typing() {
                        self.type_key(key);
                    }
                }
            }
        }
    }

    fn type_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char(c) if is_plain(k) => self.type_char(c),
            KeyCode::Enter if self.pane == Pane::Text => self.type_char('\n'),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete if self.mode == Mode::Insert => self.delete(),
            _ => {}
        }
    }

    fn edit_input(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Enter => self.submit_input(),
            KeyCode::Backspace => {
                if self.input.text().is_empty() {
                    self.close_overlay();
                }
                self.input.backspace();
                self.input_changed();
            }
            KeyCode::Delete => {
                self.input.delete();
                self.input_changed();
            }
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up => self.move_in_list(-1),
            KeyCode::Down => self.move_in_list(1),
            KeyCode::PageUp => self.move_in_list(-PAGE),
            KeyCode::PageDown => self.move_in_list(PAGE),
            KeyCode::Char('d')
                if self.mode == Mode::Bookmarks && k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.delete_chosen_bookmark();
            }
            KeyCode::Tab if self.mode == Mode::Fields => self.toggle_fold(),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.clear();
                self.input_changed();
            }
            KeyCode::Char(c) if is_plain(k) => {
                self.input.insert(c);
                self.input_changed();
            }
            _ => {}
        }
    }

    fn submit_input(&mut self) {
        let mode = self.mode;
        let action = (mode == Mode::Palette)
            .then(|| self.palette_items().get(self.list_index).copied())
            .flatten();
        let row = self
            .chosen_bookmark()
            .or_else(|| self.chosen_string())
            .or_else(|| self.chosen_field());
        let text = self.input.text().to_string();
        // Closing first returns to visual mode, so that a jump selects.
        self.close_overlay();
        match mode {
            Mode::Command => self.run_command(&text),
            Mode::Search => self.submit_search(&text),
            _ => {
                if let Some(action) = action {
                    self.dispatch(action);
                } else if let Some(offset) = row {
                    self.move_to(offset);
                }
            }
        }
    }

    /// Actions matching what is typed in the palette, best first.
    pub fn palette_items(&self) -> Vec<Action> {
        if self.input().trim().is_empty() {
            return Action::all().to_vec();
        }
        let mut matcher = Matcher::new(MatcherConfig::DEFAULT);
        let query = Pattern::parse(self.input(), CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();
        let mut scored: Vec<_> = Action::all()
            .iter()
            .filter_map(|a| {
                let mut score = |text: &str| {
                    buf.clear();
                    query.score(nucleo_matcher::Utf32Str::new(text, &mut buf), &mut matcher)
                };
                // Names are what people type, so they count double.
                let name = score(a.name()).map(|s| s * 2);
                name.max(score(a.describe())).map(|s| (s, *a))
            })
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        scored.into_iter().map(|(_, a)| a).collect()
    }

    pub fn on_paste(&mut self, s: &str) {
        self.message = None;
        self.pending.clear();
        match self.mode {
            Mode::Command
            | Mode::Search
            | Mode::Palette
            | Mode::Bookmarks
            | Mode::Strings
            | Mode::Fields => {
                let line = s.lines().next().unwrap_or_default();
                for c in line.chars().filter(|c| !c.is_control()) {
                    self.input.insert(c);
                }
                self.input_changed();
            }
            Mode::Confirm => {}
            _ => self.paste(s, self.pane == Pane::Text),
        }
        self.sync_bookmarks();
    }

    pub fn on_mouse(&mut self, m: MouseEvent) {
        // Also while a popup is open, so that a drag cannot outlast its button.
        if let MouseEventKind::Up(MouseButton::Left) = m.kind {
            self.minimap.dragging = false;
        }
        if self.is_overlay() {
            return;
        }
        match m.kind {
            MouseEventKind::ScrollDown => self.scroll_by(WHEEL_ROWS),
            MouseEventKind::ScrollUp => self.scroll_by(-WHEEL_ROWS),
            MouseEventKind::Down(MouseButton::Left) => {
                if !self.press_minimap(m.column, m.row)
                    && let Some((pane, offset)) = self.byte_at(m.column, m.row)
                {
                    if self.mode == Mode::Visual {
                        self.set_mode(Mode::Normal);
                    }
                    self.pane = pane;
                    self.move_to(offset);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.minimap.dragging => {
                self.jump_in_minimap(m.column, m.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some((_, offset)) = self.byte_at(m.column, m.row) else {
                    return;
                };
                if self.mode != Mode::Visual && offset != self.cursor {
                    self.dispatch(Action::Visual);
                }
                self.move_to(offset);
            }
            _ => {}
        }
        self.sync_bookmarks();
    }

    fn byte_at(&self, x: u16, y: u16) -> Option<(Pane, u64)> {
        let inside = |r: Rect| r.contains(Position::new(x, y));
        let columns = self.view.columns;
        let (other_hex, other_text) = self.other_view;
        let areas = [
            (Pane::Hex, self.view.hex),
            (Pane::Text, self.view.text),
            (Pane::Hex, other_hex),
            (Pane::Text, other_text),
        ];
        let (pane, area) = areas.into_iter().find(|(_, r)| inside(*r))?;
        let dx = x - area.x;
        let column = match pane {
            Pane::Hex => {
                let group = self.config.layout.group;
                (0..columns).rfind(|i| hex_column(*i, group) <= dx)?
            }
            Pane::Text => dx.min(columns - 1),
        };
        let row = u64::from(y - area.y);
        Some((pane, self.top + row * self.row_bytes() + u64::from(column)))
    }
}

fn is_plain(k: KeyEvent) -> bool {
    !k.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}
