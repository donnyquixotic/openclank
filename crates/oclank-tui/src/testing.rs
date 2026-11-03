//! Helpers the tests share: rows drawn as a terminal would show them.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::row::Row;

/// `rows` wrapped to `width` and drawn into a buffer just tall enough.
pub(crate) fn draw(rows: &[Row], width: u16) -> Buffer {
    let lines: Vec<_> = rows.iter().flat_map(|row| row.wrap(width)).collect();
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
    for (y, line) in (0..height).zip(&lines) {
        buffer.set_line(0, y, line, width);
    }
    buffer
}

/// `rows` wrapped to `width`, as the text of each line.
pub(crate) fn texts(rows: &[Row], width: u16) -> Vec<String> {
    rows.iter()
        .flat_map(|row| row.wrap(width))
        .map(|line| line.to_string())
        .collect()
}
