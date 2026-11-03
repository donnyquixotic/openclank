//! Markdown in a reply, rendered into styled rows. Line breaks in the source
//! are kept, since a model lays out tables and lists with them; blocks are
//! separated by one blank row; and only strikethrough is enabled beyond
//! `CommonMark`, so pipes, task boxes and footnotes read as they were written.

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::row::Row;

/// `source` as rows, in order.
pub(crate) fn render(source: &str) -> Vec<Row> {
    let mut renderer = Renderer::default();
    for event in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH) {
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
            Tag::Paragraph | Tag::HtmlBlock | Tag::Table(_) | Tag::DefinitionList => self.block(),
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
            | Tag::TableHead
            | Tag::TableRow
            | Tag::TableCell
            | Tag::Superscript
            | Tag::Subscript
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock | TagEnd::Table | TagEnd::DefinitionList => {
                self.end_block();
            }
            TagEnd::Heading(_) => {
                self.styles.pop();
                self.end_block();
            }
            TagEnd::BlockQuote(_) => {
                self.end_row();
                self.levels.pop();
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
            | TagEnd::TableHead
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

    /// Adds `text`, ending the row at each line feed it holds.
    fn text(&mut self, text: &str, style: Style) {
        if let Some((_, link)) = self.links.last_mut() {
            link.push_str(text);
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

#[cfg(test)]
mod tests;
