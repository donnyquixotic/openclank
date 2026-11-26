//! The prompts you sent, kept in the data directory's `history.jsonl` with
//! the project folder each was sent in, as Claude Code keeps them, so Up
//! and Ctrl+R reach them in a later session there. They arrive redacted.

use std::borrow::Cow;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The file's name in the data directory.
const FILE: &str = "history.jsonl";

/// The history file, seen from one project folder.
pub(crate) struct PromptFile {
    path: PathBuf,
    project: String,
}

/// One line of the file; a text with an escape in it is read owned.
#[derive(Serialize, Deserialize)]
struct Line<'a> {
    #[serde(borrow)]
    project: Cow<'a, str>,
    #[serde(borrow)]
    text: Cow<'a, str>,
}

impl PromptFile {
    /// The history in `data`, for the project folder `project`.
    pub(crate) fn new(data: &Path, project: &Path) -> Self {
        Self {
            path: data.join(FILE),
            project: project.display().to_string(),
        }
    }

    /// What was sent in this project, oldest first, each text once, where
    /// it was last sent.
    ///
    /// # Errors
    ///
    /// Returns the failure to read the file; a missing one holds nothing.
    pub(crate) fn earlier(&self) -> io::Result<Vec<String>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut sent: Vec<String> = Vec::new();
        // A line cut short by a crash mid-write doesn't parse, and is passed
        // over.
        for line in text
            .lines()
            .filter_map(|line| serde_json::from_str::<Line<'_>>(line).ok())
        {
            if line.project == self.project {
                sent.retain(|earlier| *earlier != line.text);
                sent.push(line.text.into_owned());
            }
        }
        Ok(sent)
    }
}

impl oclank_tui::settings::Prompts for PromptFile {
    fn keep(&self, text: &str) -> Result<(), String> {
        let line = Line {
            project: Cow::Borrowed(&self.project),
            text: Cow::Borrowed(text),
        };
        let mut bytes = serde_json::to_vec(&line).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|error| format!("{}: {error}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use oclank_tui::settings::Prompts;

    use super::*;
    use crate::fixture::Scratch;

    #[test]
    fn each_project_reaches_its_own_prompts_once_each_oldest_first() {
        let data = Scratch::created("prompts");
        let here = PromptFile::new(&data, Path::new("/work/a"));
        let there = PromptFile::new(&data, Path::new("/work/b"));
        assert_eq!(here.earlier().unwrap(), Vec::<String>::new());
        for text in ["first", "second", "first", "multi\nline"] {
            here.keep(text).unwrap();
        }
        there.keep("elsewhere").unwrap();
        assert_eq!(here.earlier().unwrap(), ["second", "first", "multi\nline"]);
        assert_eq!(there.earlier().unwrap(), ["elsewhere"]);
    }

    #[test]
    fn a_line_cut_short_is_passed_over() {
        let data = Scratch::created("prompts-cut");
        let file = PromptFile::new(&data, Path::new("/work/a"));
        file.keep("kept").unwrap();
        fs::write(
            data.join(FILE),
            format!(
                "{}{{\"project\":\"/work/a\",\"te",
                fs::read_to_string(data.join(FILE)).unwrap()
            ),
        )
        .unwrap();
        assert_eq!(file.earlier().unwrap(), ["kept"]);
    }
}
