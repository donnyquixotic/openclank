//! The question before a session starts in a folder not yet trusted, on a
//! screen of its own, as Claude Code and Codex ask it: the folder, what
//! trusting it allows, links to the guides, and two choices at the foot,
//! which a short terminal keeps in view. Answering leaves nothing of it on
//! the screen.

use std::io::{self, Write};
use std::time::Duration;

use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::{cursor, queue, terminal};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

use super::{Restore, Surface};
use crate::mark;
use crate::row::Row;

/// What trusting a folder allows.
const WHAT: &str = "Trust this folder? OpenClank and the models you use can read, edit and run \
                    files here, as your permission settings allow. This folder's Git \
                    configuration can run programs whenever Git runs here, even without a \
                    model's request.";

/// The guides, by their names on the screen.
const LINKS: [(&str, &str); 3] = [
    ("Permissions", "https://oclank.ai/docs/permissions"),
    ("Sandbox", "https://oclank.ai/docs/sandbox"),
    ("Security", "https://oclank.ai/docs/security"),
];

const CHOICES: [&str; 2] = ["1. Trust and continue", "2. No, exit"];

/// How long a wait for a key lasts before the question looks whether the
/// process was asked to end.
const TICK: Duration = Duration::from_millis(50);

/// Asks on the terminal whether you trust the files in `folder`, on the
/// alternate screen, and returns whether the session may start; it may
/// not once `stopped` says the process was asked to end.
///
/// # Errors
///
/// Returns the failure to set up, draw on or read from the terminal; the
/// terminal is restored either way.
pub fn ask_trust(folder: &str, stopped: &dyn Fn() -> bool) -> io::Result<bool> {
    terminal::enable_raw_mode()?;
    let _restore = Restore;
    let mut backend = CrosstermBackend::new(io::stdout());
    backend.enter_fullscreen()?;
    let mut screen = Terminal::new(backend)?;
    let next = || {
        while !stopped() {
            if event::poll(TICK)? {
                return event::read().map(Some);
            }
        }
        Ok(None)
    };
    let answer = answer(&mut screen, folder, next, |backend, row| {
        queue!(backend, cursor::MoveTo(0, row), Print(linked()))?;
        Write::flush(backend)
    });
    let backend = screen.backend_mut();
    backend.leave_fullscreen(None)?;
    Write::flush(backend)?;
    answer
}

/// Draws the question on `screen` and answers it from the events `next`
/// reads, no once it reads none, letting `links` make the guides' names
/// links on their row after each draw that shows it.
fn answer<B: Backend>(
    screen: &mut Terminal<B>,
    folder: &str,
    mut next: impl FnMut() -> Result<Option<Event>, B::Error>,
    mut links: impl FnMut(&mut B, u16) -> Result<(), B::Error>,
) -> Result<bool, B::Error> {
    let mut selected = 0;
    loop {
        let mut row = None;
        screen.draw(|frame| row = draw(frame, folder, selected))?;
        if let Some(row) = row {
            links(screen.backend_mut(), row)?;
        }
        let Some(event) = next()? else {
            return Ok(false);
        };
        let Event::Key(key) = event else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Up => selected = 0,
            KeyCode::Down => selected = 1,
            KeyCode::Char('1') => return Ok(true),
            KeyCode::Enter => return Ok(selected == 0),
            KeyCode::Char('2') | KeyCode::Esc => return Ok(false),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(false);
            }
            _ => {}
        }
    }
}

/// Draws the question with the choice at `selected` marked, the choices
/// and the keys at the foot and what is told above them as far as it fits,
/// and returns the row of the guides' names when it's shown.
fn draw(frame: &mut Frame<'_>, folder: &str, selected: usize) -> Option<u16> {
    let [told, asked] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(5)]).areas(frame.area());
    let width = told.width;
    let dim = Style::new().add_modifier(Modifier::DIM);
    let mut lines = vec![
        Line::styled("Folder access", Style::new().add_modifier(Modifier::BOLD)),
        Line::raw(crate::row::sanitize(folder).into_owned()),
        Line::default(),
    ];
    lines.extend(Row::plain(WHAT).wrap(width));
    lines.push(Line::default());
    let names: Vec<&str> = LINKS.iter().map(|(name, _)| *name).collect();
    let links_row = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    lines.push(Line::styled(
        names.join("   "),
        Style::new().add_modifier(Modifier::UNDERLINED),
    ));
    frame.render_widget(Paragraph::new(lines), told);
    let mut lines = vec![Line::default()];
    for (index, choice) in CHOICES.iter().enumerate() {
        let lead = if index == selected {
            mark::selector()
        } else {
            "  "
        };
        lines.push(Line::raw(format!("{lead}{choice}")));
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        format!("enter to confirm{}esc to cancel", mark::separator()),
        dim,
    ));
    frame.render_widget(Paragraph::new(lines), asked);
    (links_row < told.height).then_some(links_row)
}

/// The guides' names as OSC 8 links, which a terminal that knows them makes
/// clickable and any other shows as the names.
fn linked() -> String {
    LINKS
        .iter()
        .map(|(name, url)| format!("\x1b[4m\x1b]8;;{url}\x1b\\{name}\x1b]8;;\x1b\\\x1b[24m"))
        .collect::<Vec<_>>()
        .join("   ")
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;
    use ratatui::crossterm::event::KeyEvent;

    use super::*;

    /// The answer the keys `codes` give, and the screen as last drawn.
    fn answered(codes: &[KeyCode]) -> (bool, Vec<String>) {
        answered_at(16, codes.iter().map(|&code| KeyEvent::from(code)))
    }

    /// The answer `keys` give on a screen of `height` rows, and the screen
    /// as last drawn.
    fn answered_at(height: u16, keys: impl IntoIterator<Item = KeyEvent>) -> (bool, Vec<String>) {
        let mut screen = Terminal::new(TestBackend::new(60, height)).unwrap();
        let mut keys = keys.into_iter().map(|key| Some(Event::Key(key)));
        let mut links_at = None;
        let trusted = answer(
            &mut screen,
            "/work/repo",
            || Ok(keys.next().unwrap()),
            |_, row| {
                links_at = Some(row);
                Ok(())
            },
        )
        .unwrap();
        let rows: Vec<String> = screen
            .backend()
            .buffer()
            .content
            .chunks(60)
            .map(|row| {
                row.iter()
                    .map(Cell::symbol)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        if let Some(row) = links_at {
            assert!(
                rows[usize::from(row)].starts_with("Permissions"),
                "{rows:?}"
            );
        }
        (trusted, rows)
    }

    #[test]
    fn enter_trusts_and_the_second_choice_esc_and_ctrl_c_exit() {
        assert!(answered(&[KeyCode::Enter]).0);
        assert!(answered(&[KeyCode::Char('1')]).0);
        assert!(answered(&[KeyCode::Down, KeyCode::Up, KeyCode::Enter]).0);
        assert!(!answered(&[KeyCode::Down, KeyCode::Enter]).0);
        assert!(!answered(&[KeyCode::Char('2')]).0);
        assert!(!answered(&[KeyCode::Char('y'), KeyCode::Esc]).0);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!answered_at(16, [ctrl_c]).0);
    }

    #[test]
    fn a_short_terminal_keeps_both_choices_and_the_keys_in_view() {
        let (_, rows) = answered_at(8, [KeyEvent::from(KeyCode::Esc)]);
        assert_eq!(rows[0], "Folder access");
        assert!(
            !rows.iter().any(|row| row.starts_with("Permissions")),
            "{rows:?}"
        );
        assert_eq!(
            rows[4..],
            [
                "❯ 1. Trust and continue",
                "  2. No, exit",
                "",
                "enter to confirm · esc to cancel"
            ]
        );
    }

    #[test]
    fn the_end_of_the_process_answers_no() {
        let mut screen = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let trusted = answer(&mut screen, "/work/repo", || Ok(None), |_, _| Ok(())).unwrap();
        assert!(!trusted);
    }

    #[test]
    fn the_screen_names_the_folder_and_marks_the_choice() {
        let (_, rows) = answered(&[KeyCode::Down, KeyCode::Esc]);
        assert_eq!(rows[..2], ["Folder access", "/work/repo"]);
        assert!(rows[3].starts_with("Trust this folder?"));
        assert!(rows.contains(&"  1. Trust and continue".to_owned()));
        assert!(rows.contains(&"❯ 2. No, exit".to_owned()));
        assert!(rows.contains(&"enter to confirm · esc to cancel".to_owned()));
    }

    #[test]
    fn the_guides_are_links_to_their_pages() {
        assert_eq!(
            linked(),
            "\x1b[4m\x1b]8;;https://oclank.ai/docs/permissions\x1b\\Permissions\x1b]8;;\x1b\\\x1b[24m   \
             \x1b[4m\x1b]8;;https://oclank.ai/docs/sandbox\x1b\\Sandbox\x1b]8;;\x1b\\\x1b[24m   \
             \x1b[4m\x1b]8;;https://oclank.ai/docs/security\x1b\\Security\x1b]8;;\x1b\\\x1b[24m"
        );
    }

    #[test]
    fn control_characters_in_the_folder_are_shown_inert() {
        let mut screen = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let mut keys = std::iter::once(Some(Event::Key(KeyEvent::from(KeyCode::Esc))));
        answer(
            &mut screen,
            "/work/\u{1b}]0;x",
            || Ok(keys.next().unwrap()),
            |_, _| Ok(()),
        )
        .unwrap();
        let shown: String = screen
            .backend()
            .buffer()
            .content
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
    }
}
