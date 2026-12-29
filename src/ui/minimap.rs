//! The strip beside the bytes: entropy and markers.

use super::put;
use crate::app::App;
use crate::config::theme::Theme;
use crate::entropy;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

/// Two shade cells and one for markers.
pub(super) const WIDTH: u16 = 3;

fn shade(t: &Theme, value: f32) -> (char, Style) {
    match value {
        v if v < 1.0 => ('░', t.entropy_low),
        v if v < 5.0 => ('▒', t.entropy_low),
        v if v < 7.2 => ('▓', t.entropy_mid),
        _ => ('█', t.entropy_high),
    }
}

pub(super) fn draw(f: &mut Frame, app: &App, area: Rect) {
    let theme = app.config.theme;
    let len = app.extent();
    let cursor = entropy::row_of(len, area.height, app.cursor);
    let buf = f.buffer_mut();
    for (row, value) in (0..area.height).zip(app.entropy_rows()) {
        let y = area.y + row;
        if let Some(value) = *value {
            let (c, style) = shade(&theme, value);
            put(buf, area, area.x, y, c, style);
            put(buf, area, area.x + 1, y, c, style);
        }
        if row == cursor {
            put(buf, area, area.x + 2, y, '◂', theme.text);
        } else if app.diff_rows().get(usize::from(row)) == Some(&true) {
            put(buf, area, area.x + 2, y, '≠', theme.diff);
        } else if app.doc.marks.any_in(entropy::slice(len, area.height, row)) {
            put(buf, area, area.x + 2, y, '•', theme.bookmark);
        }
    }
}
