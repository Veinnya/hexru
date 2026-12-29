//! Title, status, command line, messages and prompts.

use super::{centered, put};
use crate::app::App;
use crate::app::action::Mode;
use crate::inspect::Endian;
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

const MAX_MESSAGE_ROWS: u16 = 4;
/// With less room than this, the status line leaves the field out.
const MIN_FIELD_ROOM: usize = 12;
/// The least of a field's path worth showing.
const MIN_PATH_ROOM: usize = 4;

/// `split` is the width of the left side while comparing.
pub(super) fn title(f: &mut Frame, app: &App, area: Rect, split: u16) {
    let theme = &app.config.theme;
    let name = app.path.file_name().unwrap_or(app.path.as_os_str());
    let name = name.to_string_lossy();
    let mut marks = String::new();
    if app.doc.is_modified() {
        marks += " [+]";
    }
    if app.readonly {
        marks += " [RO]";
    }
    let Some(other) = app.other() else {
        let size = human_size(app.doc.len()) + " ";
        let left = format!(" {name}{marks}");
        return bar(f, area, left.into(), size, theme.title);
    };
    let first = Rect {
        width: split,
        ..area
    }
    .intersection(area);
    let rest = Rect {
        x: first.right() + 1,
        width: area.width.saturating_sub(first.width + 1),
        ..area
    }
    .intersection(area);
    f.buffer_mut().set_style(area, theme.title);
    // Names give way to the markers and the shift, which are said nowhere else.
    let room = usize::from(first.width).saturating_sub(marks.len() + 1);
    let left = match shorten(&name, room) {
        short if short.is_empty() => marks,
        short => format!(" {short}{marks}"),
    };
    bar(f, first, left.into(), String::new(), theme.title);
    let name = other.path.file_name().unwrap_or(other.path.as_os_str());
    let shift = format!("shift {:+} ", other.shift);
    // A space goes on each side of the name.
    let room = usize::from(rest.width).saturating_sub(shift.len() + 2);
    let name = match shorten(&name.to_string_lossy(), room) {
        short if short.is_empty() => short,
        short => format!(" {short}"),
    };
    bar(f, rest, name.into(), shift, theme.title);
    put(
        f.buffer_mut(),
        area,
        first.right(),
        area.y,
        '│',
        theme.border,
    );
}

/// Cuts `name` to `room` columns on screen, ending it with `…`.
fn shorten(name: &str, room: usize) -> String {
    let width = |s: &str| Span::raw(s).width();
    if width(name) <= room {
        return name.into();
    }
    if room == 0 {
        return String::new();
    }
    let ends = name.char_indices().map(|(i, _)| i);
    let end = ends.take_while(|&i| width(&name[..i]) < room).last();
    format!("{}…", &name[..end.unwrap_or(0)])
}

/// Like `shorten`, but cuts the start of `text`.
fn shorten_start(text: &str, room: usize) -> String {
    let width = |s: &str| Span::raw(s).width();
    if width(text) <= room {
        return text.into();
    }
    if room == 0 {
        return String::new();
    }
    let mut starts = text.char_indices().map(|(i, _)| i);
    let start = starts.find(|&i| width(&text[i..]) < room);
    format!("…{}", &text[start.unwrap_or(text.len())..])
}

/// The field under the cursor in at most `room` columns. The mark of a cut
/// field stays whole; a long path and a long value share what it leaves.
fn field_text(app: &App, room: usize) -> Option<String> {
    let i = app.field_at_cursor()?;
    let fields = app.fields()?;
    let field = fields.items().get(i as usize)?;
    let path = fields.path(i);
    let mark = if field.cut { " past the end" } else { "" };
    let value = match field.value.as_str() {
        "" => String::new(),
        value => format!(" = {value}"),
    };
    let width = |s: &str| Span::raw(s).width();
    let room = room.saturating_sub(width(mark));
    if room < width(&path).min(MIN_PATH_ROOM) {
        return None;
    }
    let left_over = room.saturating_sub(width(&value));
    let path = shorten_start(&path, left_over.max(room / 2).max(MIN_PATH_ROOM));
    let value = shorten(&value, room.saturating_sub(width(&path)));
    Some(path + mark + &value)
}

pub(super) fn status(f: &mut Frame, app: &App, area: Rect) {
    let theme = &app.config.theme;
    let (name, style) = match app.mode {
        Mode::Insert => ("INSERT", theme.mode_insert),
        Mode::Replace => ("REPLACE", theme.mode_replace),
        Mode::Visual => ("VISUAL", theme.mode_visual),
        Mode::Command => ("COMMAND", theme.mode_normal),
        Mode::Search => ("SEARCH", theme.mode_normal),
        Mode::Palette => ("PALETTE", theme.mode_normal),
        Mode::Bookmarks => ("BOOKMARKS", theme.mode_normal),
        Mode::Strings => ("STRINGS", theme.mode_normal),
        Mode::Fields => ("FIELDS", theme.mode_normal),
        Mode::Confirm => ("CONFIRM", theme.mode_replace),
        Mode::Normal => ("NORMAL", theme.mode_normal),
    };
    let mut left = vec![
        Span::styled(format!(" {name} "), style),
        Span::raw(format!("  {:#010x}  {}", app.cursor, app.cursor)),
    ];
    if let Some(s) = app.selection() {
        left.push(Span::raw(format!("  sel {} B", s.end - s.start)));
    }
    if let Some((mine, theirs)) = app.differing_pair() {
        let hex = |b: Option<u8>| b.map_or("--".into(), |b| format!("{b:02x}"));
        let pair = format!("  differs: {} / {}", hex(mine), hex(theirs));
        left.push(Span::raw(pair));
    }
    let endian = match app.config.endian {
        Endian::Little => "LE",
        Endian::Big => "BE",
    };
    let last = app.extent().saturating_sub(1).max(1);
    let percent = u128::from(app.cursor.min(last)) * 100 / u128::from(last);
    let searching = app
        .search_progress()
        .map(|p| format!("searching {p}% (esc stops)  "));
    let comparing = || app.marking_progress().map(|p| format!("comparing {p}%  "));
    let progress = searching.or_else(comparing).unwrap_or_default();
    let right = format!("{progress}{endian}  {percent}% ");
    let mut left = Line::from(left);
    // Two spaces before the field and at least one after it.
    let taken = left.width() + Span::raw(&right).width() + 3;
    let room = usize::from(area.width).saturating_sub(taken);
    if room >= MIN_FIELD_ROOM
        && let Some(field) = field_text(app, room)
    {
        left.push_span(format!("  {field}"));
    }
    bar(f, area, left, right, theme.status);
}

/// A full-width row with text at both ends; the left one wins when narrow.
fn bar(f: &mut Frame, area: Rect, left: Line, right: String, style: ratatui::style::Style) {
    f.buffer_mut().set_style(area, style);
    let room = usize::from(area.width).saturating_sub(left.width());
    f.render_widget(Paragraph::new(left), area);
    let right = Line::raw(right);
    if right.width() < room {
        let width = right.width() as u16;
        let place = Rect {
            x: area.right() - width,
            width,
            ..area
        };
        f.render_widget(Paragraph::new(right), place);
    }
}

pub(super) fn bottom(f: &mut Frame, app: &App, area: Rect) {
    let theme = &app.config.theme;
    let prompt = match app.mode {
        Mode::Command => Some((
            ':',
            "offset, w, q, mark, diff, shift, set, theme, template or any action",
        )),
        Mode::Search => Some(('/', "7f 45 ??   \"text\"   /regex/   u32:1234")),
        _ => None,
    };
    if let Some((sign, hint)) = prompt {
        input_line(f, app, area, sign, hint);
    } else if let Some(message) = app.message() {
        let style = if message.error {
            theme.error
        } else {
            theme.text
        };
        let text = Paragraph::new(message.text.as_str())
            .style(style)
            .wrap(Wrap { trim: true });
        // Long messages grow upwards over the rows above.
        let screen = f.area();
        let rows = (text.line_count(area.width.max(1)) as u16)
            .min(MAX_MESSAGE_ROWS)
            .min(screen.height)
            .max(area.height);
        let place = Rect {
            y: area.bottom() - rows.min(area.bottom()),
            height: rows.min(area.bottom()),
            ..area
        };
        f.render_widget(Clear, place);
        f.buffer_mut().set_style(place, theme.background);
        f.render_widget(text, place);
    }
}

/// An editable line. When it is too long, the part around its cursor shows.
pub(super) fn input_line(f: &mut Frame, app: &App, area: Rect, sign: char, hint: &str) {
    if area.is_empty() {
        return;
    }
    let theme = &app.config.theme;
    let input = Span::raw(app.input());
    let room = area.width.saturating_sub(2);
    let width = input.width() as u16;
    let before = Span::raw(app.input_before_cursor()).width() as u16;
    let hidden = width
        .saturating_sub(room)
        .min(before.saturating_sub(room / 2));
    f.render_widget(Paragraph::new(sign.to_string()).style(theme.label), area);
    let rest = Rect {
        x: area.x + 1,
        width: area.width - 1,
        ..area
    };
    let text = if app.input().is_empty() {
        Paragraph::new(hint.to_string()).style(theme.label)
    } else {
        Paragraph::new(Line::from(input)).scroll((0, hidden))
    };
    f.render_widget(text, rest);
    let x = area.x + 1 + (before - hidden).min(room);
    f.set_cursor_position((x.min(area.right() - 1), area.y));
}

pub(super) fn confirm(f: &mut Frame, app: &App) {
    let Some(prompt) = app.confirm_prompt() else {
        return;
    };
    let theme = &app.config.theme;
    let width = f.area().width.min(56);
    let text = Paragraph::new(vec![
        Line::raw(prompt),
        Line::raw(""),
        Line::styled("y/n", theme.label),
    ])
    .alignment(Alignment::Center)
    .wrap(Wrap { trim: true })
    .style(theme.text);
    let rows = text.line_count(width.saturating_sub(4).max(1)) as u16;
    let area = centered(f.area(), width, rows + 2);
    let inner = popup(f, app, area, "");
    f.render_widget(text, inner);
}

/// Clears `area`, draws a border and returns the space inside.
pub(super) fn popup(f: &mut Frame, app: &App, area: Rect, title: &str) -> Rect {
    let theme = &app.config.theme;
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border)
        .title(title.to_string())
        .title_style(theme.label)
        .style(theme.background);
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    inner.inner(ratatui::layout::Margin::new(1, 0))
}

fn human_size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = "KiB";
    for next in ["MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_are_readable() {
        for (n, want) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1536, "1.5 KiB"),
            (20 << 30, "20.0 GiB"),
            (u64::MAX, "16.0 EiB"),
        ] {
            assert_eq!(super::human_size(n), want);
        }
    }
}
