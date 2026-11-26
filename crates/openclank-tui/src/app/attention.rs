//! What tells you the session's state from outside its viewport: the tab
//! title, with the state and the folder, and one bell when something starts
//! to need you or a turn ends, after the terminal reported losing focus.

use std::mem;
use std::path::Path;

use super::App;
use crate::mark::{self, Mark};

/// The tab title's folder and the bell's state.
#[derive(Debug, Default)]
pub(super) struct Attention {
    /// The folder's name, without control characters.
    folder: String,
    /// Whether the terminal reported losing focus since it last reported
    /// gaining it.
    away: bool,
    /// Whether the bell is due.
    bell: bool,
}

/// What the bell watches.
#[derive(Clone, Copy)]
pub(super) struct Watched {
    working: bool,
    needs_you: usize,
}

impl App {
    /// The tab title: the state's mark, "needs you" when something does,
    /// and the folder's name.
    pub(crate) fn title(&self) -> String {
        if self.needs_you() > 0 {
            let sep = mark::separator();
            format!(
                "{} needs you{sep}{}",
                Mark::NeedsYou.glyph(),
                self.attention.folder
            )
        } else if self.working() {
            format!("{} {}", Mark::Working.glyph(), self.attention.folder)
        } else {
            format!("{} {}", Mark::Waiting.glyph(), self.attention.folder)
        }
    }

    /// Takes the folder's name for the title from `folder`, as the start
    /// line shows it, without its control characters.
    pub(super) fn name_folder(&mut self, folder: &str) {
        let name = Path::new(folder)
            .file_name()
            .map_or_else(|| folder.into(), |name| name.to_string_lossy());
        self.attention.folder = name.chars().filter(|c| !c.is_control()).collect();
    }

    /// Notes the terminal's report that it gained or lost focus.
    pub(crate) const fn focus(&mut self, gained: bool) {
        self.attention.away = !gained;
    }

    /// Whether the bell is due, once.
    pub(crate) const fn take_bell(&mut self) -> bool {
        mem::replace(&mut self.attention.bell, false)
    }

    /// What the bell compares after an event.
    pub(super) fn watched(&self) -> Watched {
        Watched {
            working: self.working(),
            needs_you: self.needs_you(),
        }
    }

    /// Makes the bell due when, since `before`, a turn ended or something
    /// more needs you, while the terminal reports it lost focus.
    pub(super) fn ring_since(&mut self, before: Watched) {
        let after = self.watched();
        let ended = before.working && !after.working;
        if self.attention.away && (ended || after.needs_you > before.needs_you) {
            self.attention.bell = true;
        }
    }
}

#[cfg(test)]
mod tests;
