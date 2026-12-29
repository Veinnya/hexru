//! Drawing. Nothing here changes the document.

mod chrome;
mod hexview;
mod inspector;
mod layout;
mod list;
mod minimap;
mod palette;

use crate::app::App;
use crate::app::action::Mode;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.buffer_mut().set_style(area, app.config.theme.background);
    f.buffer_mut().set_style(area, app.config.theme.text);

    // The bytes matter most, so small windows drop the title, then the
    // status, then the message row.
    let h = area.height;
    let (title, status, bottom) = (u16::from(h >= 4), u16::from(h >= 3), u16::from(h >= 2));
    let row = |y: u16, height: u16| Rect { y, height, ..area };
    let body = row(area.y + title, h - title - status - bottom);

    let plan = layout::plan(app, body);
    app.set_minimap(plan.minimap, plan.minimap_fits);
    hexview::draw(f, app, plan.bytes, plan.shape);
    minimap::draw(f, app, plan.minimap);
    if let Some(side) = plan.inspector {
        inspector::draw(f, app, side);
    }
    let split = plan.shape.sides(plan.bytes).0.width;
    chrome::title(f, app, row(area.y, title), split);
    chrome::status(f, app, row(body.bottom(), status));
    chrome::bottom(f, app, row(body.bottom() + status, bottom));
    match app.mode {
        Mode::Palette => palette::draw(f, app),
        Mode::Bookmarks => list::bookmarks(f, app),
        Mode::Strings => list::strings(f, app),
        Mode::Fields => list::fields(f, app),
        Mode::Confirm => chrome::confirm(f, app),
        _ => {}
    }
}

/// Writes one character if it lies inside `clip`.
fn put(buf: &mut Buffer, clip: Rect, x: u16, y: u16, c: char, style: Style) {
    if clip.contains((x, y).into())
        && let Some(cell) = buf.cell_mut((x, y))
    {
        cell.set_char(c).set_style(style);
    }
}

/// A box of the given size in the middle of `area`, shrunk to fit.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let (width, height) = (width.min(area.width), height.min(area.height));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 3,
        width,
        height,
    }
}
