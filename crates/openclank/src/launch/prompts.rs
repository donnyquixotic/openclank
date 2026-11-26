//! The prompts you sent, kept in the data directory's `history.jsonl` with
//! the project folder each was sent in, as Claude Code keeps them, so Up
//! and Ctrl+R reach them in a later session there. They arrive redacted.

use std::borrow::Cow;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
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
    /// Returns the failure to read the file, naming it; a missing one
    /// holds nothing.
    pub(crate) fn earlier(&self) -> io::Result<Vec<String>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                let named = format!("{}: {error}", self.path.display());
                return Err(io::Error::new(error.kind(), named));
            }
        };
        let mut sent: Vec<String> = Vec::new();
        // A line cut short by a crash mid-write doesn't parse, even inside a
        // character, and is passed over.
        for line in bytes
            .split(|&byte| byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Line<'_>>(line).ok())
        {
            if line.project == self.project {
                sent.retain(|earlier| *earlier != line.text);
                sent.push(line.text.into_owned());
            }
        }
        Ok(sent)
    }
}

impl openclank_tui::settings::Prompts for PromptFile {
    fn keep(&self, text: &str) -> Result<(), String> {
        let line = Line {
            project: Cow::Borrowed(&self.project),
            text: Cow::Borrowed(text),
        };
        let mut bytes = serde_json::to_vec(&line).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        append(&self.path, &bytes).map_err(|error| format!("{}: {error}", self.path.display()))
    }
}

/// Appends `line` to the file at `path`, on a line of its own after one a
/// crash cut short.
fn append(path: &Path, line: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    if file.metadata()?.len() > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    file.write_all(line)
}

#[cfg(test)]
mod tests {
    use openclank_tui::settings::Prompts;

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
    fn a_line_cut_short_is_passed_over_and_the_next_one_starts_anew() {
        let data = Scratch::created("prompts-cut");
        let file = PromptFile::new(&data, Path::new("/work/a"));
        file.keep("kept").unwrap();
        let mut cut = fs::read(data.join(FILE)).unwrap();
        // Cut inside the two bytes of an "é".
        cut.extend_from_slice(b"{\"project\":\"/work/a\",\"text\":\"bonjour \xc3");
        fs::write(data.join(FILE), cut).unwrap();
        assert_eq!(file.earlier().unwrap(), ["kept"]);
        file.keep("after").unwrap();
        assert_eq!(file.earlier().unwrap(), ["kept", "after"]);
    }
}
