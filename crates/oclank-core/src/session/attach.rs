//! `@path`: a word of typed input that names a file attaches the file's
//! text, read as the `read` tool reads it, when the turn delivering the input
//! starts. A path you type needs no approval; a secret-excluded file is not
//! attached. Piped input is data and attaches nothing.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::record::{FileAttached, InputSource, RecordBody, Seq};
use crate::tools::{MAX_PATH_CHARS, ReadArgs, ReadTool, Stop};

impl Session {
    /// Attaches each file that `inputs` name as `@path`, recording its text,
    /// or why it was not attached. A word that names no file is left as
    /// text.
    pub(super) fn attach_files(&mut self, inputs: &[Seq]) -> Result<(), SessionError> {
        let Some(files) = self.files.clone() else {
            return Ok(());
        };
        let named: Vec<(Seq, String)> = self
            .records
            .iter()
            .filter(|record| inputs.contains(&record.seq))
            .filter_map(|record| match &record.body {
                RecordBody::UserInput(input) if input.source != InputSource::Stdin => {
                    Some((record.seq, &input.text))
                }
                _ => None,
            })
            .flat_map(|(seq, text)| {
                paths(text)
                    .into_iter()
                    .map(move |path| (seq, path.to_owned()))
            })
            .collect();
        let rules = Arc::clone(&self.rules);
        for (input, path) in named {
            let Ok(location) = files.workspace().locate(&path) else {
                continue;
            };
            if !location.path().exists() {
                continue;
            }
            if files.workspace().is_excluded(&location, rules.exclusions()) {
                self.refuse(
                    Refusal::Attachment,
                    &format!("@{path} is excluded as a secret, so it was not attached."),
                )?;
                continue;
            }
            let read = files.read(
                &ReadArgs::whole(&path),
                &location,
                rules.exclusions(),
                &Stop::new(
                    CancellationToken::new(),
                    Instant::now() + ReadTool::Read.timeout(),
                ),
            );
            match read {
                Ok(text) => {
                    self.append(RecordBody::FileAttached(FileAttached {
                        input,
                        text: format!("The user attached {}:\n{text}", location.shown()),
                        path,
                    }))?;
                }
                Err(failure) => {
                    self.refuse(
                        Refusal::Attachment,
                        &format!("@{path} was not attached: {failure}"),
                    )?;
                }
            }
        }
        Ok(())
    }
}

/// The paths `text` names as `@path`: words that start with `@`, each once,
/// in order.
fn paths(text: &str) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    for path in text
        .split_whitespace()
        .filter_map(|word| word.strip_prefix('@'))
    {
        if !path.is_empty() && path.len() <= MAX_PATH_CHARS && !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::paths;

    #[test]
    fn paths_are_the_words_that_start_with_an_at_sign_each_once() {
        assert_eq!(
            paths("see @src/lib.rs and @README.md, mail a@b.c, @src/lib.rs @"),
            ["src/lib.rs", "README.md,"]
        );
    }
}
