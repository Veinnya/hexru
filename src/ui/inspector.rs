//! The panel decoding the bytes at the cursor.

use crate::app::App;
use crate::inspect::inspect;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

pub(super) const WIDTH: u16 = 32;

pub(super) fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let theme = app.config.theme;
    let bytes = app.read_view(app.cursor, 8).unwrap_or_default();
    let mut lines = vec![
        Line::styled(" Inspector", theme.title.remove_bg()),
        Line::raw(""),
    ];
    for (name, value) in inspect(&bytes, app.config.endian) {
        lines.push(Line::from(vec![
            Span::styled(format!(" {name:<10}"), theme.label),
            Span::styled(value, theme.text),
        ]));
    }
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(theme.border);
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// Keeps a style readable outside the bar it was designed for.
trait RemoveBg {
    fn remove_bg(self) -> Self;
}
impl RemoveBg for ratatui::style::Style {
    fn remove_bg(mut self) -> Self {
        self.bg = None;
        self
    }
}
