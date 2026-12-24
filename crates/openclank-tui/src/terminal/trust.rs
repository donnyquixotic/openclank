//! The question before a session starts in a folder not yet trusted, on a
//! screen of its own, as Claude Code and Codex ask it: the folder, what
//! trusting it allows, the sandbox when it can't be used, links to the
//! guides, and two choices at the foot,
//! which a short terminal keeps in view while Page Up, Page Down and the
//! wheel scroll what is told above them. Its screen stays up for the session
//! a yes starts; a no leaves nothing of it.

use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use openclank_core::workspace::plain;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::{cursor, queue, terminal};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};

use super::{Restore, Surface, hand_back};
use crate::mark;
use crate::row::Row;
use crate::screen;
use crate::theme::{self, Role};

/// What trusting a folder allows.
const WHAT: &str = "Trust this folder? OpenClank and the models you use can read, edit and run \
                    files here, as your permission settings allow. This folder's Git \
                    configuration can run programs whenever Git runs here, even without a \
                    model's request.";

/// The guides, by their names on the screen.
const LINKS: [(&str, &str); 3] = [
    ("Permissions", "https://openclank.ai/docs/permissions"),
    ("Sandbox", "https://openclank.ai/docs/sandbox"),
    ("Security", "https://openclank.ai/docs/security"),
];

const CHOICES: [&str; 2] = ["1. Trust and continue", "2. No, exit"];

/// How long a wait for a key lasts before the question looks whether the
/// process was asked to end.
const TICK: Duration = Duration::from_millis(50);

/// Asks on the terminal whether you trust the files in `folder`, on the
/// fullscreen view, which the session before may have left up, `kept`,
/// saying `sandbox` when set: why auto can't use the sandbox here, or that
/// it's off. Returns the view, still up, when the session may start; it may
/// not once `stopped` says the process was asked to end.
///
/// # Errors
///
/// Returns the failure to set up, draw on or read from the terminal; the
/// terminal is restored either way.
pub fn ask_trust(
    folder: &Path,
    sandbox: Option<&str>,
    kept: Option<Restore>,
    stopped: &dyn Fn() -> bool,
) -> io::Result<Option<Restore>> {
    terminal::enable_raw_mode()?;
    let restore = kept.unwrap_or_else(|| Restore(()));
    let mut backend = CrosstermBackend::new(io::stdout());
    backend.enter_fullscreen()?;
    // A session's last frame may still be up.
    backend.clear()?;
    let mut screen = Terminal::new(backend)?;
    let next = || {
        while !stopped() {
            if event::poll(TICK)? {
                return event::read().map(Some);
            }
        }
        Ok(None)
    };
    let trusted = answer(&mut screen, folder, sandbox, next, |backend, row| {
        queue!(backend, cursor::MoveTo(0, row), Print(linked()))?;
        Write::flush(backend)
    })?;
    if !trusted {
        return Ok(None);
    }
    // In place of the keys, which nothing reads any more.
    let keys = screen.size()?.height.saturating_sub(1);
    queue!(
        screen.backend_mut(),
        cursor::MoveTo(0, keys),
        terminal::Clear(terminal::ClearType::CurrentLine),
        Print(format!("Starting{}", mark::ellipsis()))
    )?;
    hand_back()?;
    Ok(Some(restore))
}

/// Draws the question on `screen` and answers it from the events `next`
/// reads, no once it reads none, letting `links` make the guides' names
/// links on their row after each draw that shows it whole.
fn answer<B: Backend>(
    screen: &mut Terminal<B>,
    folder: &Path,
    sandbox: Option<&str>,
    mut next: impl FnMut() -> Result<Option<Event>, B::Error>,
    mut links: impl FnMut(&mut B, u16) -> Result<(), B::Error>,
) -> Result<bool, B::Error> {
    let mut selected = 0;
    let mut scrolled = 0;
    loop {
        let mut drawn = Drawn::default();
        screen.draw(|frame| drawn = draw(frame, folder, sandbox, selected, scrolled))?;
        scrolled = scrolled.min(drawn.hidden);
        if let Some(row) = drawn.links {
            links(screen.backend_mut(), row)?;
        }
        let Some(event) = next()? else {
            return Ok(false);
        };
        let key = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => key,
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => scrolled = scrolled.saturating_sub(1),
                    MouseEventKind::ScrollDown => scrolled = (scrolled + 1).min(drawn.hidden),
                    _ => {}
                }
                continue;
            }
            _ => continue,
        };
        match key.code {
            KeyCode::PageUp => scrolled = scrolled.saturating_sub(drawn.page),
            KeyCode::PageDown => scrolled = (scrolled + drawn.page).min(drawn.hidden),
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

/// What a draw of the question left where.
#[derive(Default)]
struct Drawn {
    /// The screen row of the guides' names, when it's shown whole.
    links: Option<u16>,
    /// How many rows of what is told don't fit, which is as far as it
    /// scrolls.
    hidden: u16,
    /// The rows Page Up and Page Down move by: half of those shown.
    page: u16,
}

/// Draws the question with the choice at `selected` marked: the choices and
/// the keys at the foot, and what is told above them, `scrolled` rows down
/// when it doesn't fit.
fn draw(
    frame: &mut Frame<'_>,
    folder: &Path,
    sandbox: Option<&str>,
    selected: usize,
    scrolled: u16,
) -> Drawn {
    let [told, asked] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(5)]).areas(frame.area());
    let width = told.width;
    let dim = theme::style(Role::Dim);
    // Drawn on its own backend, it takes the theme's text colour itself.
    let heading = theme::bold_text()
        .map_or_else(Style::new, |text| Style::new().fg(text))
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::styled("Folder access", heading),
        Line::raw(crate::row::sanitize(&plain(folder).display().to_string()).into_owned()),
        Line::default(),
    ];
    lines.extend(Row::plain(WHAT).wrap(width));
    lines.push(Line::default());
    if let Some(sandbox) = sandbox {
        let mut row = Row::default();
        row.push(sandbox, theme::style(Role::NeedsYou));
        lines.extend(row.wrap(width));
        lines.push(Line::default());
    }
    let names = LINKS.map(|(name, _)| name).join("   ");
    let links_row = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let links_width = screen::width(&names);
    lines.push(Line::styled(
        names,
        Style::new().add_modifier(Modifier::UNDERLINED),
    ));
    let hidden = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_sub(told.height);
    let scrolled = scrolled.min(hidden);
    frame.render_widget(Paragraph::new(lines).scroll((scrolled, 0)), told);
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
    let separator = mark::separator();
    let mut keys = format!("enter to confirm{separator}esc to cancel");
    if hidden > 0 {
        keys.push_str(separator);
        keys.push_str("pgup/pgdn to read more");
    }
    lines.push(Line::styled(keys, dim));
    frame.render_widget(Paragraph::new(lines), asked);
    let shown = (scrolled..scrolled + told.height).contains(&links_row) && links_width <= width;
    Drawn {
        links: shown.then(|| told.y + links_row - scrolled),
        hidden,
        page: (told.height / 2).max(1),
    }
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
        answered_at(16, None, codes.iter().map(|&code| KeyEvent::from(code)))
    }

    /// The answer `keys` give on a screen of `height` rows saying `sandbox`,
    /// and the screen as last drawn.
    fn answered_at(
        height: u16,
        sandbox: Option<&str>,
        keys: impl IntoIterator<Item = KeyEvent>,
    ) -> (bool, Vec<String>) {
        let mut screen = Terminal::new(TestBackend::new(60, height)).unwrap();
        let mut keys = keys.into_iter().map(|key| Some(Event::Key(key)));
        let trusted = answer(
            &mut screen,
            Path::new("/work/repo"),
            sandbox,
            || Ok(keys.next().unwrap()),
            |backend: &mut TestBackend, row| {
                let rows = rows(backend);
                assert!(
                    rows[usize::from(row)].starts_with("Permissions"),
                    "{rows:?}"
                );
                Ok(())
            },
        )
        .unwrap();
        (trusted, rows(screen.backend()))
    }

    fn rows(backend: &TestBackend) -> Vec<String> {
        backend
            .buffer()
            .content
            .chunks(usize::from(backend.buffer().area.width))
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
    fn enter_trusts_and_the_second_choice_esc_and_ctrl_c_exit() {
        assert!(answered(&[KeyCode::Enter]).0);
        assert!(answered(&[KeyCode::Char('1')]).0);
        assert!(answered(&[KeyCode::Down, KeyCode::Up, KeyCode::Enter]).0);
        assert!(!answered(&[KeyCode::Down, KeyCode::Enter]).0);
        assert!(!answered(&[KeyCode::Char('2')]).0);
        assert!(!answered(&[KeyCode::Char('y'), KeyCode::Esc]).0);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!answered_at(16, None, [ctrl_c]).0);
    }

    #[test]
    fn a_short_terminal_scrolls_what_is_told_above_the_choices_it_keeps_in_view() {
        let (_, rows) = answered_at(8, None, [KeyEvent::from(KeyCode::Esc)]);
        assert_eq!(rows[0], "Folder access");
        assert!(
            !rows.iter().any(|row| row.starts_with("Permissions")),
            "{rows:?}"
        );
        assert_eq!(rows[4..7], ["❯ 1. Trust and continue", "  2. No, exit", ""]);
        assert!(rows[7].ends_with("pgup/pgdn to read more"), "{rows:?}");
        let down = [KeyCode::PageDown; 10];
        let keys = down.into_iter().chain([KeyCode::Esc]).map(KeyEvent::from);
        let (_, scrolled) = answered_at(8, None, keys);
        assert!(
            scrolled[..3]
                .iter()
                .any(|row| row.starts_with("Permissions")),
            "{scrolled:?}"
        );
        let keys = down
            .into_iter()
            .chain([KeyCode::PageUp; 10])
            .chain([KeyCode::Esc])
            .map(KeyEvent::from);
        assert_eq!(answered_at(8, None, keys).1[0], "Folder access");
    }

    #[test]
    fn the_links_are_left_plain_where_their_row_does_not_fit() {
        let mut screen = Terminal::new(TestBackend::new(20, 30)).unwrap();
        let mut keys = std::iter::once(Some(Event::Key(KeyEvent::from(KeyCode::Esc))));
        let mut linked = false;
        answer(
            &mut screen,
            Path::new("/w"),
            None,
            || Ok(keys.next().unwrap()),
            |_, _| {
                linked = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(!linked);
    }

    #[test]
    fn the_end_of_the_process_answers_no() {
        let mut screen = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let trusted = answer(
            &mut screen,
            Path::new("/work/repo"),
            None,
            || Ok(None),
            |_, _| Ok(()),
        )
        .unwrap();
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

    /// What the sandbox's check says where bubblewrap is missing.
    const UNAVAILABLE: &str = "Sandbox unavailable: bubblewrap isn't installed. Install your \
                               distribution's bubblewrap package, then switch to auto \
                               again; or run auto without the sandbox, as you: start with --mode auto \
                               --no-sandbox, or pick auto (no sandbox) in /permissions";

    #[test]
    fn the_sandbox_is_told_only_when_it_cannot_be_used_or_is_off() {
        let esc = [KeyEvent::from(KeyCode::Esc)];
        let (_, plain) = answered_at(16, None, esc);
        assert!(
            !plain.iter().any(|row| row.starts_with("Sandbox ")),
            "{plain:?}"
        );
        let (_, off) = answered_at(16, Some("Sandbox off, as --no-sandbox asked"), esc);
        assert_eq!(off[8..10], ["Sandbox off, as --no-sandbox asked", ""]);
        let (_, unavailable) = answered_at(24, Some(UNAVAILABLE), esc);
        assert!(unavailable[8].starts_with("Sandbox unavailable: bubblewrap isn't"));
        assert!(
            unavailable[8..13].join(" ").contains(
                "start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
            ),
            "{unavailable:?}"
        );
        assert!(
            unavailable[14].starts_with("Permissions"),
            "{unavailable:?}"
        );
        assert!(unavailable.contains(&"❯ 1. Trust and continue".to_owned()));
        let mut screen = Terminal::new(TestBackend::new(60, 24)).unwrap();
        screen
            .draw(|frame| {
                draw(frame, Path::new("/w"), Some(UNAVAILABLE), 0, 0);
            })
            .unwrap();
        assert_eq!(
            Some(screen.backend().buffer()[(0, 8)].fg),
            theme::style(Role::NeedsYou).fg
        );
    }

    #[test]
    fn a_short_terminal_scrolls_to_the_guides_past_the_sandboxs_row() {
        let keys = [KeyCode::PageDown; 20]
            .into_iter()
            .chain([KeyCode::Esc])
            .map(KeyEvent::from);
        let (_, scrolled) = answered_at(8, Some(UNAVAILABLE), keys);
        assert!(
            scrolled[..3]
                .iter()
                .any(|row| row.starts_with("Permissions")),
            "{scrolled:?}"
        );
    }

    #[test]
    fn the_guides_are_links_to_their_pages() {
        assert_eq!(
            linked(),
            "\x1b[4m\x1b]8;;https://openclank.ai/docs/permissions\x1b\\Permissions\x1b]8;;\x1b\\\x1b[24m   \
             \x1b[4m\x1b]8;;https://openclank.ai/docs/sandbox\x1b\\Sandbox\x1b]8;;\x1b\\\x1b[24m   \
             \x1b[4m\x1b]8;;https://openclank.ai/docs/security\x1b\\Security\x1b]8;;\x1b\\\x1b[24m"
        );
    }

    #[test]
    fn a_resolved_windows_folder_is_named_without_its_prefix() {
        let mut screen = Terminal::new(TestBackend::new(60, 16)).unwrap();
        screen
            .draw(|frame| {
                draw(frame, Path::new(r"\\?\C:\work\repo"), None, 0, 0);
            })
            .unwrap();
        assert_eq!(rows(screen.backend())[1], r"C:\work\repo");
    }

    #[test]
    fn control_characters_in_the_folder_are_shown_inert() {
        let mut screen = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let mut keys = std::iter::once(Some(Event::Key(KeyEvent::from(KeyCode::Esc))));
        answer(
            &mut screen,
            Path::new("/work/\u{1b}]0;x"),
            None,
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
