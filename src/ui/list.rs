//! Filterable popup lists.

use super::centered;
use super::chrome::{input_line, popup};
use crate::app::App;
use crate::app::action::Action;
use crate::strings::Kind;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

const WIDTH: u16 = 76;
const ROWS: u16 = 14;
/// How many bytes a bookmark's row shows.
const PEEK: u64 = 8;
/// Where the values of the field list start.
const VALUES: usize = 29;

/// One line of a list, with text at both ends.
pub(super) struct Row {
    pub left: Line<'static>,
    pub right: Line<'static>,
}

/// Draws a filterable popup. `row(i)` is called only for visible rows;
/// `hint` stands in for them when there are none.
pub(super) fn draw(
    f: &mut Frame,
    app: &App,
    title: &str,
    hint: &str,
    len: usize,
    row: impl Fn(usize) -> Row,
) -> Rect {
    let theme = &app.config.theme;
    let screen = f.area();
    let room = Rect {
        height: screen.height.saturating_sub(1),
        ..screen
    };
    let inner = popup(f, app, centered(room, WIDTH, ROWS + 4), title);
    if inner.is_empty() {
        return inner;
    }
    input_line(f, app, Rect { height: 1, ..inner }, '>', "type to filter");

    let rows = inner.height.saturating_sub(2);
    let chosen = app.list_index();
    let first = (chosen + 1).saturating_sub(rows.into());
    let visible = (first..len).take(rows.into());
    for (y, i) in (inner.y + 2..).zip(visible) {
        let Row { left, right } = row(i);
        let place = Rect {
            y,
            height: 1,
            ..inner
        };
        // The left text matters most; the right one needs room beside it.
        let room = usize::from(place.width);
        let fits = left.width() + right.width() <= room;
        f.render_widget(Paragraph::new(cut(left, room)), place);
        if fits {
            let width = right.width() as u16;
            let end = Rect {
                x: place.right() - width,
                width,
                ..place
            };
            f.render_widget(Paragraph::new(right), end);
        }
        if i == chosen {
            f.buffer_mut().set_style(place, theme.selection);
        }
    }
    if len == 0 && rows > 0 {
        let place = Rect {
            y: inner.y + 2,
            height: 1,
            ..inner
        };
        f.render_widget(Paragraph::new(hint).style(theme.label), place);
    }
    inner
}

/// Shortens a line wider than `room`, ending it with an ellipsis.
fn cut(line: Line<'static>, room: usize) -> Line<'static> {
    if line.width() <= room {
        return line;
    }
    let mut left = room.saturating_sub(1);
    let mut spans = Vec::new();
    for span in line.spans {
        let mut text = String::new();
        for c in span.content.chars() {
            let width = Span::raw(c.to_string()).width();
            if width > left {
                text.push('…');
                spans.push(Span::styled(text, span.style));
                return Line::from(spans);
            }
            left -= width;
            text.push(c);
        }
        spans.push(Span::styled(text, span.style));
    }
    Line::from(spans)
}

pub(super) fn strings(f: &mut Frame, app: &App) {
    let theme = &app.config.theme;
    let title = format!(" Strings · {} ", state(app));
    draw(f, app, &title, "", app.strings_len(), |i| {
        let Some(found) = app.string_item(i) else {
            return Row {
                left: Line::default(),
                right: Line::default(),
            };
        };
        let left = Line::from(vec![
            Span::styled(format!(" {:#010x}  ", found.offset), theme.label),
            // A tab has no width of its own on screen.
            Span::styled(found.text.replace('\t', "→"), theme.text),
        ]);
        let right = match found.kind {
            Kind::Ascii => Line::default(),
            Kind::Utf16 => Line::styled(" UTF-16 ", theme.printable),
        };
        Row { left, right }
    });
}

pub(super) fn fields(f: &mut Frame, app: &App) {
    let found = app.fields();
    let name = app.template_name().unwrap_or_default();
    let incomplete = match found.and_then(|f| f.problem()) {
        Some(_) => ", incomplete",
        None => "",
    };
    let title = format!(" Fields: {name}{incomplete} ");
    let hint = if found.is_none() && app.template_busy() {
        " reading…"
    } else {
        ""
    };
    let rows = app.field_rows();
    let inner = draw(f, app, &title, hint, rows.len(), |i| Row {
        left: field_line(app, rows[i]),
        right: Line::default(),
    });
    // Why fields are missing, on the free line under the input.
    if let Some(problem) = found.and_then(|f| f.problem())
        && inner.height > 1
    {
        let place = Rect {
            y: inner.y + 1,
            height: 1,
            ..inner
        };
        let reason = Line::styled(format!(" {problem}"), app.config.theme.label);
        f.render_widget(Paragraph::new(cut(reason, place.width.into())), place);
    }
}

/// A field in the tree or, while filtering, under its full path.
fn field_line(app: &App, i: u32) -> Line<'static> {
    let theme = &app.config.theme;
    let Some((fields, field)) = app
        .fields()
        .and_then(|fields| Some((fields, fields.items().get(i as usize)?)))
    else {
        return Line::default();
    };
    let name = if app.input().is_empty() {
        let marker = match field.group {
            true if app.is_unfolded(i) => '▾',
            true => '▸',
            false => ' ',
        };
        let indent = usize::from(field.depth) * 2;
        format!(" {:indent$}{marker} {}", "", field.name)
    } else {
        format!(" {}", fields.path(i))
    };
    let gap = VALUES
        .saturating_sub(Span::raw(name.as_str()).width())
        .max(2);
    let mut spans = vec![Span::styled(name, theme.text), Span::raw(" ".repeat(gap))];
    // Before the value, so that a narrow list cuts the value first.
    if field.cut {
        spans.push(Span::styled("past the end  ", theme.label));
    }
    spans.push(Span::styled(format!("{} ", field.value), theme.printable));
    Line::from(spans)
}

/// How far the scan is, or how much it found.
fn state(app: &App) -> String {
    if let Some(percent) = app.strings_progress() {
        return format!("{percent}%");
    }
    let count = app.strings_found();
    match count {
        _ if app.strings_failed() => format!("failed, {} found", grouped(count)),
        0 => "No strings".into(),
        _ if app.strings_truncated() => format!("first {} strings", grouped(count)),
        1 => "1 string".into(),
        _ => format!("{} strings", grouped(count)),
    }
}

/// A number with a comma between groups of three digits.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(super) fn bookmarks(f: &mut Frame, app: &App) {
    let theme = &app.config.theme;
    let items = app.bookmark_items();
    let hint = if app.doc.marks.as_slice().is_empty() {
        match app.config.keymap.keys_for(Action::ToggleBookmark) {
            Some(keys) => format!(" No bookmarks yet. Press {keys} to add one."),
            None => " No bookmarks yet. Use :mark to add one.".to_string(),
        }
    } else {
        String::new()
    };
    draw(f, app, " Bookmarks ", &hint, items.len(), |i| {
        let mark = items[i];
        let left = Line::from(vec![
            Span::styled(format!(" {:#010x}  ", mark.offset), theme.label),
            Span::styled(mark.name.clone(), theme.text),
        ]);
        let right = Line::styled(format!(" {} ", peek(app, mark.offset)), theme.printable);
        Row { left, right }
    });
}

/// The first bytes at `offset` in hex, or `??` for each that cannot be read.
fn peek(app: &App, offset: u64) -> String {
    let len = app.doc.len().saturating_sub(offset).min(PEEK) as usize;
    let hex: Vec<String> = match app.doc.read(offset, len) {
        Ok(bytes) if app.config.layout.uppercase => {
            bytes.iter().map(|b| format!("{b:02X}")).collect()
        }
        Ok(bytes) => bytes.iter().map(|b| format!("{b:02x}")).collect(),
        Err(_) => vec!["??".to_string(); len],
    };
    hex.join(" ")
}
