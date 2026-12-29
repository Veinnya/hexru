//! The offset, hex and text columns.

use super::layout::Shape;
use super::put;
use crate::app::action::Mode;
use crate::app::{App, Pane, hex_column};
use crate::config::OffsetBase;
use crate::config::theme::Theme;
use crate::search;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use std::ops::Range;

/// Bytes read around the screen so that matches crossing its edge show.
const MATCH_CONTEXT: u64 = 64;

fn class_style(t: &Theme, byte: u8) -> Style {
    match byte {
        0 => t.zero,
        0xff => t.full,
        b' ' | b'\t' | b'\n' | b'\r' => t.whitespace,
        0x21..=0x7e => t.printable,
        0x80.. => t.high,
        _ => t.control,
    }
}

/// Where the parts of a side start, counted from its left edge.
struct Grid {
    columns: u16,
    digits: u16,
    group: u8,
    hex_x: u16,
    hex_width: u16,
    text_x: Option<u16>,
}

impl Grid {
    fn new(shape: Shape, group: u8) -> Grid {
        let hex_x = 1 + shape.digits + 2;
        let hex_width = hex_column(shape.columns - 1, group) + 2;
        Grid {
            columns: shape.columns,
            digits: shape.digits,
            group,
            hex_x,
            hex_width,
            text_x: shape.text.then_some(hex_x + hex_width + 2),
        }
    }

    /// The hex and text areas of `side`, for clicks.
    fn areas(&self, side: Rect) -> (Rect, Rect) {
        let part = |x: u16, width: u16| {
            let x = side.x + x;
            Rect { x, width, ..side }.intersection(side)
        };
        let text = self.text_x.map(|x| part(x, self.columns));
        (part(self.hex_x, self.hex_width), text.unwrap_or_default())
    }
}

/// What one side shows. A cell is `None` where its file has no byte, and
/// `Some(None)` where the byte cannot be read.
struct Side {
    cells: Vec<Option<Option<u8>>>,
    /// The offset shown at the start of each row, if any.
    labels: Vec<Option<u64>>,
    /// Which of the two field colours a byte takes, if it is in a field.
    fields: Vec<Option<bool>>,
    bookmarked: Vec<bool>,
    edited: Vec<bool>,
    differs: Vec<bool>,
    matched: Vec<bool>,
    selection: Range<u64>,
    /// The cursor's styles in the hex and text columns.
    cursor: (Style, Style),
    half_typed: bool,
    /// Whether the cursor shows where there is no byte.
    blank_cursor: bool,
}

pub(super) fn draw(f: &mut Frame, app: &mut App, area: Rect, shape: Shape) {
    let grid = Grid::new(shape, app.config.layout.group);
    let (left, right) = shape.sides(area);
    let (hex, text) = grid.areas(left);
    app.set_viewport(area.height, shape.columns, hex, text);
    let (hex, text) = right.map(|r| grid.areas(r)).unwrap_or_default();
    app.set_other_view(hex, text);
    app.set_text_shown(shape.text);
    if area.is_empty() {
        return;
    }

    let shown = usize::from(area.height) * usize::from(shape.columns);
    let differs = app.differs(app.top..app.top.saturating_add(shown as u64));
    let mine = left_side(app, area.height, shape.columns, differs.clone());
    let theirs = right.map(|r| (r, right_side(app, area.height, shape.columns, differs)));
    let buf = f.buffer_mut();
    draw_side(buf, app, &grid, left, &mine);
    if let Some((right, side)) = theirs {
        for y in area.y..area.bottom() {
            put(buf, area, left.right(), y, '│', app.config.theme.border);
        }
        draw_side(buf, app, &grid, right, &side);
    }
}

/// The open document, with everything that can be done to it.
fn left_side(app: &mut App, rows: u16, columns: u16, differs: Vec<bool>) -> Side {
    let (top, len) = (app.top, app.doc.len());
    let shown = u64::from(rows) * u64::from(columns);
    // While comparing, the view may start past the end of this file.
    let start = top.min(len);
    let end = top.saturating_add(shown).min(len);
    let bytes = app.read_view(start, (end - start) as usize);
    let cells = (0..shown)
        .map(|i| {
            let inside = top.saturating_add(i) < len;
            inside.then(|| bytes.as_ref().and_then(|b| b.get(i as usize)).copied())
        })
        .collect();
    let typing = matches!(app.mode, Mode::Insert | Mode::Replace) || len == 0;
    let starts = row_starts(top, rows, columns);
    let labels: Vec<_> = starts
        .map(|at| (at < len || (at == len && typing && app.cursor == len)).then_some(at))
        .collect();
    let bookmarked = labels
        .iter()
        .map(|at| at.is_some_and(|at| app.doc.marks.any_in(at..at + u64::from(columns))))
        .collect();
    let theme = app.config.theme;
    let fields = app.fields().map(|f| f.colours(start..end));
    Side {
        cells,
        labels,
        fields: fields.unwrap_or_default(),
        bookmarked,
        edited: app.doc.is_edited(start..end),
        differs,
        matched: matches(app, start, end),
        selection: app.selection().unwrap_or(0..0),
        cursor: match app.pane {
            Pane::Hex => (theme.cursor, theme.cursor_inactive),
            Pane::Text => (theme.cursor_inactive, theme.cursor),
        },
        half_typed: app.is_half_typed(),
        blank_cursor: typing || app.other().is_some(),
    }
}

/// The compared file, which is only shown.
fn right_side(app: &mut App, rows: u16, columns: u16, differs: Vec<bool>) -> Side {
    let top = app.top;
    let shown = usize::from(rows) * usize::from(columns);
    let read = app.read_other_view(top, shown);
    let pair = app.pair();
    let offset = |at| pair.as_ref().and_then(|p| p.right_offset(at));
    let cells = match read {
        Some(bytes) => bytes.into_iter().map(|b| b.map(Some)).collect(),
        None => (0..shown as u64)
            .map(|i| offset(top.saturating_add(i)).map(|_| None))
            .collect(),
    };
    let marker = app.config.theme.cursor_inactive;
    Side {
        cells,
        labels: row_starts(top, rows, columns).map(offset).collect(),
        fields: Vec::new(),
        bookmarked: Vec::new(),
        edited: Vec::new(),
        differs,
        matched: Vec::new(),
        selection: 0..0,
        cursor: (marker, marker),
        half_typed: false,
        blank_cursor: true,
    }
}

fn row_starts(top: u64, rows: u16, columns: u16) -> impl Iterator<Item = u64> {
    (0..rows).map(move |row| top.saturating_add(u64::from(row) * u64::from(columns)))
}

fn draw_side(buf: &mut Buffer, app: &App, grid: &Grid, area: Rect, side: &Side) {
    let theme = app.config.theme;
    let nibbles: &[u8; 16] = if app.config.layout.uppercase {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let hex_x = area.x + grid.hex_x;
    let text_x = grid.text_x.map(|x| area.x + x);
    let columns = grid.columns;
    for (row, label) in (0..area.height).zip(&side.labels) {
        let y = area.y + row;
        if side.bookmarked.get(usize::from(row)) == Some(&true) {
            put(buf, area, area.x, y, '▸', theme.bookmark);
        }
        if let Some(offset) = *label {
            let width = usize::from(grid.digits);
            let label = match app.config.layout.offsets {
                OffsetBase::Hex => format!("{offset:0width$x}"),
                OffsetBase::Decimal => format!("{offset:0width$}"),
            };
            for (x, c) in (area.x + 1..).zip(label.chars()) {
                put(buf, area, x, y, c, theme.offset);
            }
        }

        for column in 0..columns {
            let i = usize::from(row) * usize::from(columns) + usize::from(column);
            let at = app.top.saturating_add(i as u64);
            let x = hex_x + hex_column(column, grid.group);
            let is_cursor = at == app.cursor;
            let Some(byte) = side.cells.get(i).copied().flatten() else {
                if is_cursor && side.blank_cursor {
                    put(buf, area, x, y, ' ', side.cursor.0);
                    put(buf, area, x + 1, y, ' ', side.cursor.0);
                    if let Some(text_x) = text_x {
                        put(buf, area, text_x + column, y, ' ', side.cursor.1);
                    }
                }
                continue;
            };
            let (hi, lo, c) = match byte {
                Some(b) => (
                    nibbles[usize::from(b >> 4)] as char,
                    nibbles[usize::from(b & 15)] as char,
                    if matches!(b, 0x20..=0x7e) {
                        b as char
                    } else {
                        '.'
                    },
                ),
                None => ('?', '?', '?'),
            };
            let mut style = byte.map_or(theme.error, |b| {
                match side.fields.get(i).copied().flatten() {
                    Some(false) => theme.field,
                    Some(true) => theme.field_alt,
                    None => class_style(&theme, b),
                }
            });
            if side.edited.get(i) == Some(&true) {
                style = style.patch(theme.edited);
            }
            let selected = side.selection.contains(&at);
            // Attributes add up, so this would hide the selection and cursor
            // in a theme without colour.
            if side.differs.get(i) == Some(&true) && !selected && !is_cursor {
                style = style.patch(theme.diff);
            }
            if side.matched.get(i) == Some(&true) {
                style = style.patch(theme.matched);
            }
            if selected {
                style = style.patch(theme.selection);
            }
            let (mut hi_style, mut lo_style, mut text_style) = (style, style, style);
            if is_cursor {
                lo_style = style.patch(side.cursor.0);
                hi_style = if side.half_typed {
                    style.patch(theme.cursor_inactive)
                } else {
                    lo_style
                };
                text_style = style.patch(side.cursor.1);
            }
            put(buf, area, x, y, hi, hi_style);
            put(buf, area, x + 1, y, lo, lo_style);
            if let Some(text_x) = text_x {
                put(buf, area, text_x + column, y, c, text_style);
            }
            // Join selected neighbours into one block.
            if selected && column + 1 < columns && side.selection.contains(&(at + 1)) {
                for gap in x + 2..hex_x + hex_column(column + 1, grid.group) {
                    put(buf, area, gap, y, ' ', theme.selection);
                }
            }
        }
    }
}

/// For each byte on screen, whether it is part of a search match.
fn matches(app: &App, top: u64, end: u64) -> Vec<bool> {
    let mut out = vec![false; (end - top) as usize];
    let Some(pattern) = app.pattern() else {
        return out;
    };
    let from = top.saturating_sub(MATCH_CONTEXT);
    // The visible bytes were just read, and any error already reported.
    let Ok(bytes) = app.doc.read(from, (end - from + MATCH_CONTEXT) as usize) else {
        return out;
    };
    let lead = (top - from) as usize;
    for m in search::matches_in(pattern, &bytes) {
        let to = m.end.saturating_sub(lead).min(out.len());
        let from = m.start.saturating_sub(lead).min(to);
        out[from..to].fill(true);
    }
    out
}
