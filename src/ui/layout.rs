//! Which parts fit the window, and where.

use super::{inspector, minimap};
use crate::app::{App, hex_column};
use crate::config::{Columns, OffsetBase};
use ratatui::layout::Rect;

const MAX_AUTO_COLUMNS: u16 = 256;

/// The shape of the byte area: one side, or two while comparing.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub digits: u16,
    /// Bytes per row.
    pub columns: u16,
    pub text: bool,
    comparing: bool,
}

impl Shape {
    fn new(app: &App, width: u16) -> Shape {
        let mut shape = Shape {
            digits: offset_digits(app),
            columns: 1,
            text: true,
            comparing: app.other().is_some(),
        };
        // Comparing, a full row of bytes matters more than the text columns.
        if shape.comparing {
            let wanted = match app.config.layout.columns {
                Columns::Fixed(n) => n.min(8),
                Columns::Auto => 8,
            };
            shape.text = shape.width(app, wanted) <= width;
        }
        shape.columns = shape.most_columns(app, width);
        shape
    }

    /// Width of one side for rows of `n` bytes: margins, offset, hex and text.
    fn side_width(&self, app: &App, n: u16) -> u16 {
        let hex = hex_column(n - 1, app.config.layout.group) + 2;
        let text = if self.text { 2 + n } else { 0 };
        1 + self.digits + 2 + hex + text + 1
    }

    /// Width of everything, with a separator between two sides.
    fn width(&self, app: &App, n: u16) -> u16 {
        let side = self.side_width(app, n);
        if self.comparing { 2 * side + 1 } else { side }
    }

    fn most_columns(&self, app: &App, width: u16) -> u16 {
        let fits = |n: &u16| self.width(app, *n) <= width;
        if let Columns::Fixed(n) = app.config.layout.columns {
            // Hidden bytes could still be edited, so show fewer per row instead.
            return (1..=n).rev().find(fits).unwrap_or(1);
        }
        let mut eights = (8..=MAX_AUTO_COLUMNS).step_by(8).rev();
        eights
            .find(fits)
            .or_else(|| (1..8).rev().find(fits))
            .unwrap_or(1)
    }

    /// The left side of `area` and, while comparing, the right one.
    pub fn sides(&self, area: Rect) -> (Rect, Option<Rect>) {
        if !self.comparing {
            return (area, None);
        }
        let width = area.width.saturating_sub(1) / 2;
        let left = Rect { width, ..area }.intersection(area);
        let right = Rect {
            x: left.right() + 1,
            width,
            ..area
        };
        (left, Some(right.intersection(area)))
    }
}

fn offset_digits(app: &App) -> u16 {
    let last = app.doc.len().max(app.other().map_or(0, |o| o.len()));
    match app.config.layout.offsets {
        OffsetBase::Hex if last > 1 << 32 => 16,
        OffsetBase::Hex => 8,
        OffsetBase::Decimal => (last.checked_ilog10().unwrap_or(0) as u16 + 1).max(8),
    }
}

pub(super) struct Layout {
    pub bytes: Rect,
    pub shape: Shape,
    pub inspector: Option<Rect>,
    /// Empty while the minimap is not shown.
    pub minimap: Rect,
    /// Whether the minimap takes nothing away from the bytes.
    pub minimap_fits: bool,
}

/// The inspector goes first, then the text columns, then bytes per row. The
/// minimap only gets what is left over.
pub(super) fn plan(app: &App, body: Rect) -> Layout {
    let mut bytes = body;
    let beside = body.width.saturating_sub(inspector::WIDTH);
    let with_text = Shape {
        digits: offset_digits(app),
        columns: 8,
        text: true,
        comparing: app.other().is_some(),
    };
    let inspector = (app.config.layout.inspector && with_text.width(app, 8) <= beside).then(|| {
        bytes.width = beside;
        Rect {
            x: bytes.right(),
            width: inspector::WIDTH,
            ..body
        }
    });

    let mut shape = Shape::new(app, bytes.width);
    let narrowed = bytes.width.saturating_sub(minimap::WIDTH);
    let minimap_fits =
        Shape::new(app, narrowed).text == shape.text && shape.width(app, shape.columns) <= narrowed;
    let mut strip = Rect::default();
    if minimap_fits && app.config.layout.minimap {
        bytes.width = narrowed;
        strip = Rect {
            x: bytes.right(),
            width: minimap::WIDTH,
            ..body
        };
        shape = Shape::new(app, narrowed);
    }
    Layout {
        bytes,
        shape,
        inspector,
        minimap: strip,
        minimap_fits,
    }
}
