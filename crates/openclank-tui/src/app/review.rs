//! The review view `/diff` opens: the files changed in your folder, then
//! one file's change, each read by the engine off the turn. In the full-screen view a file takes the
//! conversation's place and scrolls as a thread does; in scrollback it
//! scrolls in the live area.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

use openclank_core::frontend::{ChangesRead, Command};
use openclank_core::redact::Redactor;
use openclank_core::workspace::changes::{Change, Content, MAX_SHOWN, Shown, Status};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use super::{App, Open};
use crate::mark;
use crate::row::Row;
use crate::screen;
use crate::transcript::{diff_rows, push_counted};

/// How many rows Page Up and Page Down scroll a file in scrollback.
const PAGE: usize = 10;

/// The view: the list of files, or one of them open.
#[derive(Default)]
pub(crate) struct Changes {
    files: Vec<Change>,
    /// From 0.
    pub(crate) selected: usize,
    /// Whether a read is running, whose result replaces what shows.
    reading: bool,
    /// The number of the read asked for last.
    asked: u64,
    /// The selected file's change, while it's open.
    open: Option<Shown>,
    /// How many screen rows an open file is scrolled up from its end, in
    /// scrollback.
    pub(crate) up: usize,
    /// How many screen rows the open file took when last drawn in
    /// scrollback, which bounds `up`.
    pub(crate) rows: Cell<usize>,
}

/// What a key did to the view.
pub(crate) enum Keyed {
    Stay,
    Close,
    /// The engine reads or stops reading.
    Send(Command),
}

impl Changes {
    /// The view of your folder while its list is read, with the command
    /// that reads it.
    pub(crate) fn opened() -> (Self, Command) {
        let mut view = Self {
            reading: true,
            ..Self::default()
        };
        let read = view.read(None);
        (view, read)
    }

    /// The number of the read asked for last.
    #[cfg(test)]
    pub(crate) const fn asked(&self) -> u64 {
        self.asked
    }

    /// Whether a file is open.
    pub(crate) const fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The read of the file at `at`, or of the list, numbered anew: the
    /// view takes only the answer to the read it asked for last.
    fn read(&mut self, at: Option<usize>) -> Command {
        static REQUESTS: AtomicU64 = AtomicU64::new(0);
        self.asked = REQUESTS.fetch_add(1, Ordering::Relaxed);
        Command::ReadChanges {
            request: self.asked,
            file: at.and_then(|at| self.files.get(at)).cloned(),
        }
    }

    /// Takes in what a read found; `Err` with what to say when the view
    /// closes instead.
    pub(crate) fn arrived(&mut self, request: u64, read: &ChangesRead) -> Result<(), String> {
        if !self.reading || request != self.asked {
            return Ok(());
        }
        self.reading = false;
        match read {
            ChangesRead::Listed(files) if files.is_empty() => {
                Err("No changes since the last commit.".to_owned())
            }
            ChangesRead::Listed(files) => {
                self.files.clone_from(files);
                Ok(())
            }
            ChangesRead::Shown(shown) => {
                self.open = Some(shown.clone());
                self.up = 0;
                Ok(())
            }
            ChangesRead::Failed(why) => Err(why.clone()),
        }
    }

    /// What `code` does: the list moves, opens a file and closes; an open
    /// file scrolls, goes to the file before or after it, and goes back to
    /// the list; Esc stops a read.
    pub(crate) fn key(&mut self, code: KeyCode) -> Keyed {
        let last = self.files.len().saturating_sub(1);
        match (code, self.reading, self.open.is_some()) {
            // A list being read closes; a file being read goes back to it.
            (KeyCode::Esc, true, ..) if self.files.is_empty() => return Keyed::Close,
            (KeyCode::Esc, true, ..) => {
                self.reading = false;
                return Keyed::Send(Command::StopReading);
            }
            (_, true, ..) => {}
            (KeyCode::Esc, _, true) => self.open = None,
            (KeyCode::Esc, ..) => return Keyed::Close,
            (KeyCode::Up | KeyCode::PageUp, _, true) => {
                let by = if code == KeyCode::Up { 1 } else { PAGE };
                self.up = (self.up + by).min(self.rows.get().saturating_sub(1));
            }
            (KeyCode::Down | KeyCode::PageDown, _, true) => {
                // Within the rows drawn last, which a wider screen makes fewer.
                let by = if code == KeyCode::Down { 1 } else { PAGE };
                self.up = self
                    .up
                    .min(self.rows.get().saturating_sub(1))
                    .saturating_sub(by);
            }
            (KeyCode::Left | KeyCode::Right, _, true) => {
                let to = if code == KeyCode::Left {
                    self.selected.checked_sub(1)
                } else {
                    Some(self.selected + 1).filter(|&to| to <= last)
                };
                if let Some(to) = to {
                    self.selected = to;
                    self.open = None;
                    self.reading = true;
                    return Keyed::Send(self.read(Some(to)));
                }
            }
            (KeyCode::Up, ..) => self.selected = self.selected.saturating_sub(1),
            (KeyCode::Down, ..) => self.selected = (self.selected + 1).min(last),
            (KeyCode::Enter, ..) => {
                self.reading = true;
                return Keyed::Send(self.read(Some(self.selected)));
            }
            _ => {}
        }
        Keyed::Stay
    }

    /// The list, or what says it's being read, with where the selection is;
    /// `None` while a file is open.
    pub(crate) fn list_rows(&self, redactor: &Redactor) -> Option<(Vec<Row>, Option<usize>)> {
        if self.open.is_some() {
            return None;
        }
        let sep = mark::separator();
        let (added, removed) = self
            .files
            .iter()
            .fold((0, 0), |(a, r), file| match file.content {
                Content::Text { added, removed } => (a + added, r + removed),
                _ => (a, r),
            });
        let what = "Changes since the last commit";
        let count = self.files.len();
        let files = if count == 1 { "file" } else { "files" };
        let mut heading = Row::default();
        // The counts wait for the changes to be read.
        let mut rows = if self.reading {
            heading.push(what, Style::new());
            vec![heading, Row::plain("Reading changes…")]
        } else {
            let counts = format!("{what}{sep}{count} {files}{sep}+{added} -{removed}");
            push_counted(&mut heading, &counts, Style::new());
            vec![heading]
        };
        let paths: Vec<_> = self
            .files
            .iter()
            .map(|file| redactor.redact(&file.path))
            .collect();
        let widest = paths
            .iter()
            .map(|path| screen::width(path))
            .max()
            .unwrap_or(0);
        let mut selected = None;
        for (at, (file, path)) in self.files.iter().zip(&paths).enumerate() {
            let (selector, style) = if at == self.selected && !self.reading {
                selected = Some(rows.len());
                (mark::selector(), Style::new().add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::new())
            };
            let mut row = Row::default();
            let pad = " ".repeat(usize::from(widest - screen::width(path)));
            push_counted(
                &mut row,
                &format!("{selector}{path}{pad}  {}", described(file)),
                style,
            );
            rows.push(row);
        }
        let arrows = format!("{} move", mark::arrows());
        rows.push(Row::plain(
            &[arrows.as_str(), "Enter open", "Esc close"].join(sep),
        ));
        Some((rows, selected))
    }

    /// The open file: its heading, and its change; `None` while none is
    /// open.
    pub(crate) fn file(&self, redactor: &Redactor) -> Option<(String, Vec<Vec<Row>>)> {
        let shown = self.open.as_ref()?;
        let file = self.files.get(self.selected)?;
        let sep = mark::separator();
        let heading = format!(
            "Esc files, {} file{sep}{}{sep}{} of {}{sep}{}",
            mark::arrows_sideways(),
            redactor.redact(&file.path),
            self.selected + 1,
            self.files.len(),
            described(file)
        );
        let rows: Vec<Row> = match shown {
            Shown::Diff { text, cut } => {
                let mut rows = diff_rows(without_names(text));
                if *cut {
                    rows.push(Row::plain(&format!(
                        "Cut at {} MB; read the rest elsewhere.",
                        MAX_SHOWN >> 20
                    )));
                }
                rows
            }
            Shown::Binary(size) => vec![Row::plain(&size.map_or_else(
                || "Binary file, not shown".to_owned(),
                |size| format!("Binary file, not shown, {size} bytes"),
            ))],
            Shown::Link(target) => vec![Row::plain(&format!("A link to {target}"))],
            Shown::Gone => vec![Row::plain("Gone since the list was read")],
            Shown::Listed => vec![Row::plain("A repository inside yours, not looked into")],
        };
        Some((heading, vec![rows]))
    }
}

impl App {
    /// Opens the view of your folder and asks for its list.
    pub(super) fn open_changes(&mut self) -> Command {
        let (view, read) = Changes::opened();
        self.picker = Some(Open::Changes(view));
        read
    }

    /// What `code` does to the open view; closing it stops any read.
    pub(super) fn changes_key(&mut self, code: KeyCode) -> Option<Command> {
        let Some(Open::Changes(view)) = &mut self.picker else {
            return None;
        };
        match view.key(code) {
            Keyed::Stay => None,
            Keyed::Close => {
                self.picker = None;
                Some(Command::StopReading)
            }
            Keyed::Send(command) => Some(command),
        }
    }
}

/// `diff`'s lines without the ones before its first hunk that name the
/// file, which the heading names; a rename's and a mode's lines stay.
fn without_names(diff: &str) -> impl Iterator<Item = &str> {
    let mut hunks = false;
    diff.lines().filter(move |line| {
        hunks |= line.starts_with("@@");
        hunks
            || !["diff --git ", "index ", "--- ", "+++ "]
                .iter()
                .any(|name| line.starts_with(name))
    })
}

/// What the list says of `file`'s change.
fn described(file: &Change) -> String {
    let status = match file.status {
        Status::Changed => "",
        Status::New => "new  ",
        Status::Deleted => "deleted  ",
    };
    let content = match file.content {
        Content::Text { added, removed } => format!("+{added} -{removed}"),
        Content::Binary => "binary".to_owned(),
        Content::Large(size) => format!("{} MB", size >> 20),
        Content::Link => "link".to_owned(),
        Content::Submodule => "submodule".to_owned(),
        Content::Repository => "repository".to_owned(),
    };
    format!("{status}{content}")
}
