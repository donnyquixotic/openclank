//! Markdown in a reply, rendered into styled rows. Line breaks in the source
//! are kept, since a model lays out lists with them; blocks are separated by
//! one blank row; a table is drawn in columns and a quote in italics.
//! Tables and strikethrough are enabled beyond `CommonMark`, so task boxes
//! and footnotes read as they were written.

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::row::Row;
use crate::screen;

/// `source` as rows, in order.
pub(crate) fn render(source: &str) -> Vec<Row> {
    let mut renderer = Renderer::default();
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    for event in Parser::new_ext(source, options) {
        renderer.event(event);
    }
    renderer.end_row();
    renderer.rows
}

/// A container the rows inside it are drawn within: its first row starts
/// with `first` when it has one, and every other row with `rest`.
struct Level {
    first: Option<String>,
    rest: String,
    style: Style,
}

#[derive(Default)]
struct Renderer {
    rows: Vec<Row>,
    row: Option<Row>,
    levels: Vec<Level>,
    /// Inline styles, innermost last.
    styles: Vec<Style>,
    /// The next number of each open list, innermost last; `None` for a
    /// bulleted one.
    lists: Vec<Option<u64>>,
    /// The destination and the text so far of each open link.
    links: Vec<(String, String)>,
    /// Whether the next block is drawn after a blank row.
    gap: bool,
    in_code: bool,
    /// The table being read, drawn once it ends, when its columns' widths
    /// are known.
    table: Option<Table>,
}

/// A table's columns and cells as read.
struct Table {
    alignments: Vec<Alignment>,
    /// Each row's cells, each cell its text in styled pieces.
    rows: Vec<Vec<Vec<(String, Style)>>>,
    /// How many of the rows are the head.
    head: usize,
}

const fn code_style() -> Style {
    Style::new().fg(Color::Cyan)
}

const fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

impl Renderer {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                let style = if self.in_code {
                    code_style()
                } else {
                    self.style()
                };
                self.text(&text, style);
            }
            Event::Code(text) => self.text(&text, self.style().patch(code_style())),
            Event::InlineMath(text)
            | Event::DisplayMath(text)
            | Event::Html(text)
            | Event::InlineHtml(text) => self.text(&text, self.style()),
            Event::FootnoteReference(label) => self.text(&format!("[^{label}]"), self.style()),
            Event::TaskListMarker(done) => {
                self.text(if done { "[x] " } else { "[ ] " }, self.style());
            }
            Event::SoftBreak | Event::HardBreak => self.end_row(),
            Event::Rule => {
                self.block();
                self.text("───", dim());
                self.end_block();
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock | Tag::DefinitionList => self.block(),
            Tag::Table(alignments) => {
                self.block();
                self.table = Some(Table {
                    alignments,
                    rows: Vec::new(),
                    head: 0,
                });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                if let Some(row) = self.table.as_mut().and_then(|table| table.rows.last_mut()) {
                    row.push(Vec::new());
                }
            }
            Tag::Heading { level, .. } => {
                self.block();
                let style = if level == HeadingLevel::H1 {
                    Style::new().bold().underlined()
                } else {
                    Style::new().bold()
                };
                self.styles.push(style);
            }
            Tag::BlockQuote(_) => {
                self.block();
                self.levels.push(Level {
                    first: None,
                    rest: "│ ".to_owned(),
                    style: dim(),
                });
                self.styles.push(Style::new().italic());
            }
            Tag::CodeBlock(_) => {
                self.block();
                self.levels.push(Level {
                    first: None,
                    rest: "  ".to_owned(),
                    style: Style::new(),
                });
                self.in_code = true;
            }
            Tag::List(start) => {
                self.block();
                self.lists.push(start);
            }
            Tag::Item => self.item(),
            Tag::Emphasis => self.styles.push(Style::new().italic()),
            Tag::Strong => self.styles.push(Style::new().bold()),
            Tag::Strikethrough => self.styles.push(Style::new().crossed_out()),
            Tag::Link { dest_url, .. } => {
                self.links.push((dest_url.into_string(), String::new()));
                self.styles.push(Style::new().underlined());
            }
            Tag::Image { .. } => self.text("[image: ", dim()),
            // Not enabled by the parser's options; their text still shows.
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Superscript
            | Tag::Subscript
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock | TagEnd::DefinitionList => {
                self.end_block();
            }
            TagEnd::Table => self.end_table(),
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.head = table.rows.len();
                }
            }
            TagEnd::Heading(_) => {
                self.styles.pop();
                self.end_block();
            }
            TagEnd::BlockQuote(_) => {
                self.end_row();
                self.levels.pop();
                self.styles.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                self.end_row();
                self.levels.pop();
                self.in_code = false;
                self.gap = true;
            }
            TagEnd::List(_) => {
                self.end_row();
                self.lists.pop();
                self.gap = true;
            }
            TagEnd::Item => {
                self.end_row();
                self.levels.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                if let Some((url, text)) = self.links.pop()
                    && !url.is_empty()
                    && url != text
                {
                    self.text(&format!(" ({url})"), dim());
                }
            }
            TagEnd::Image => self.text("]", dim()),
            TagEnd::FootnoteDefinition
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::TableRow
            | TagEnd::TableCell
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::MetadataBlock(_) => {}
        }
    }

    /// Opens a list item, numbered or bulleted by its list.
    fn item(&mut self) {
        self.end_row();
        // Items of one list follow each other without a blank row.
        self.gap = false;
        let depth = self.lists.len();
        let bullet = match self.lists.last_mut() {
            Some(Some(next)) => {
                let bullet = format!("{next}. ");
                *next += 1;
                bullet
            }
            _ if depth > 1 => "◦ ".to_owned(),
            _ => "• ".to_owned(),
        };
        self.levels.push(Level {
            rest: " ".repeat(bullet.chars().count()),
            first: Some(bullet),
            style: Style::new(),
        });
    }

    /// Starts a block: the open row ends, and a blank row separates it from
    /// the block before.
    fn block(&mut self) {
        self.end_row();
        if self.gap {
            let lead: String = self
                .levels
                .iter()
                .map(|level| level.rest.as_str())
                .collect();
            let lead = lead.trim_end();
            let lead = if lead.is_empty() {
                Vec::new()
            } else {
                vec![Span::styled(lead.to_owned(), dim())]
            };
            self.rows.push(Row::new(lead, Vec::new()));
            self.gap = false;
        }
    }

    fn end_block(&mut self) {
        self.end_row();
        self.gap = true;
    }

    fn style(&self) -> Style {
        self.styles
            .iter()
            .fold(Style::new(), |style, inner| style.patch(*inner))
    }

    /// Draws the table read, each column as wide as its widest cell, with
    /// a rule under its head.
    fn end_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        let widths: Vec<u16> = (0..columns)
            .map(|column| {
                table
                    .rows
                    .iter()
                    .filter_map(|row| row.get(column))
                    .map(|cell| cell_width(cell))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for (index, cells) in table.rows.iter().enumerate() {
            let head = index < table.head;
            let row = self.open_row();
            for (column, &width) in widths.iter().enumerate() {
                if column > 0 {
                    row.push(" │ ", dim());
                }
                let cell = cells.get(column).map_or(&[][..], Vec::as_slice);
                let pad = usize::from(width.saturating_sub(cell_width(cell)));
                let left = match table.alignments.get(column) {
                    Some(Alignment::Right) => pad,
                    Some(Alignment::Center) => pad / 2,
                    _ => 0,
                };
                row.push(&" ".repeat(left), Style::new());
                for (text, style) in cell {
                    let style = if head { style.bold() } else { *style };
                    row.push(text, style);
                }
                if column + 1 < columns {
                    row.push(&" ".repeat(pad - left), Style::new());
                }
            }
            self.end_row();
            if index + 1 == table.head {
                let rule: Vec<String> = widths
                    .iter()
                    .map(|&width| "─".repeat(usize::from(width)))
                    .collect();
                self.open_row().push(&rule.join("─┼─"), dim());
                self.end_row();
            }
        }
        self.end_block();
    }

    /// Adds `text`, ending the row at each line feed it holds, or to the
    /// table cell being read.
    fn text(&mut self, text: &str, style: Style) {
        if let Some((_, link)) = self.links.last_mut() {
            link.push_str(text);
        }
        if let Some(cell) = self
            .table
            .as_mut()
            .and_then(|table| table.rows.last_mut())
            .and_then(|row| row.last_mut())
        {
            cell.push((text.to_owned(), style));
            return;
        }
        for piece in text.split_inclusive('\n') {
            let (content, ends) = piece
                .strip_suffix('\n')
                .map_or((piece, false), |content| (content, true));
            self.open_row().push(content, style);
            if ends {
                self.end_row();
            }
        }
    }

    fn open_row(&mut self) -> &mut Row {
        let levels = &mut self.levels;
        self.row.get_or_insert_with(|| {
            let lead = levels
                .iter_mut()
                .map(|level| {
                    let text = level.first.take().unwrap_or_else(|| level.rest.clone());
                    Span::styled(text, level.style)
                })
                .collect();
            let hang = levels
                .iter()
                .map(|level| Span::styled(level.rest.clone(), level.style))
                .collect();
            Row::new(lead, hang)
        })
    }

    fn end_row(&mut self) {
        if let Some(row) = self.row.take() {
            self.rows.push(row);
        }
    }
}

/// How many cells a table cell's text takes.
fn cell_width(cell: &[(String, Style)]) -> u16 {
    cell.iter()
        .map(|(text, _)| screen::width(text))
        .fold(0, u16::saturating_add)
}

#[cfg(test)]
mod tests;
