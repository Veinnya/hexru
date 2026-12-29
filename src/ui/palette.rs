//! The command palette.

use super::list::{self, Row};
use crate::app::App;
use ratatui::Frame;
use ratatui::text::{Line, Span};

const NAME_WIDTH: usize = 18;

pub(super) fn draw(f: &mut Frame, app: &App) {
    let theme = &app.config.theme;
    let items = app.palette_items();
    list::draw(f, app, " Actions ", "", items.len(), |i| {
        let action = items[i];
        let keys = app.config.keymap.keys_for(action).unwrap_or_default();
        let left = Line::from(vec![
            Span::styled(format!(" {:<NAME_WIDTH$}", action.name()), theme.text),
            Span::styled(action.describe(), theme.label),
        ]);
        let right = Line::styled(format!(" {keys} "), theme.printable);
        Row { left, right }
    });
}
