use std::sync::Arc;

use oclank_core::redact::Redactor;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, Cell};
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::Screen;
use crate::app::App;
use crate::testing::delta;

fn rows(buffer: &Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    buffer
        .content
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(Cell::symbol)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[test]
fn a_line_finished_across_a_resize_is_written_whole_at_the_new_width() {
    let terminal = Terminal::with_options(
        TestBackend::new(40, 6),
        TerminalOptions {
            viewport: Viewport::Inline(3),
        },
    )
    .unwrap();
    let mut screen = Screen {
        terminal,
        height: 3,
    };
    let mut app = App::new(Arc::new(Redactor::new()));
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.terminal.backend_mut().resize(80, 6);
    screen.write_finished(&mut app).unwrap();
    let backend = screen.terminal.backend();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn finished_lines_wait_while_the_terminal_has_no_cell() {
    for (width, height) in [(0, 6), (40, 0)] {
        let terminal = Terminal::with_options(
            TestBackend::new(40, 6),
            TerminalOptions {
                viewport: Viewport::Inline(3),
            },
        )
        .unwrap();
        let mut screen = Screen {
            terminal,
            height: 3,
        };
        let mut app = App::new(Arc::new(Redactor::new()));
        app.apply(&delta(1, "kept for later\n\nnext"));
        screen.terminal.backend_mut().resize(width, height);
        screen.write_finished(&mut app).unwrap();
        screen.terminal.backend_mut().resize(40, 6);
        screen.write_finished(&mut app).unwrap();
        let backend = screen.terminal.backend();
        let mut shown = rows(backend.scrollback());
        shown.extend(rows(backend.buffer()));
        assert_eq!(
            shown.iter().filter(|row| *row == "kept for later").count(),
            1,
            "{shown:#?}"
        );
    }
}
