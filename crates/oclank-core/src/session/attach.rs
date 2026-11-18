//! `@path`: a word you type in the terminal that names a file attaches the
//! file's text, read as the `read` tool reads it, once the turn delivering
//! the input has started. A path you type needs no approval; a secret-excluded
//! file is not attached. Text from `exec` or piped in may hold anyone's
//! words, so it attaches nothing.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::record::{FileAttached, InputSource, RecordBody, Seq};
use crate::tools::{MAX_PATH_CHARS, ReadArgs, ReadFailure, ReadTool, Stop};

impl Session {
    /// Attaches each file that `inputs` name as `@path`, recording its text,
    /// or why it was not attached, until `cancel` fires. A word that names no
    /// file is left as text. Each file is read on a worker, so the session
    /// keeps serving input meanwhile.
    pub(super) async fn attach_files(
        &mut self,
        inputs: &[Seq],
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some(files) = self.files.clone() else {
            return Ok(());
        };
        let named: Vec<(Seq, String)> = self
            .records
            .iter()
            .filter(|record| inputs.contains(&record.seq))
            .filter_map(|record| match &record.body {
                RecordBody::UserInput(input) if input.source == InputSource::Tui => {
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
            if cancel.is_cancelled() {
                break;
            }
            let stop = Stop::new(cancel.clone(), Instant::now() + ReadTool::Read.timeout());
            let (reader, rules) = (Arc::clone(&files), Arc::clone(&rules));
            let named = path.clone();
            let read = self
                .on_worker(cancel, move || {
                    let location = reader.workspace().locate(&named).ok()?;
                    if !location.path().exists() {
                        return None;
                    }
                    if reader
                        .workspace()
                        .is_excluded(&location, rules.exclusions())
                    {
                        return Some(Err(ReadFailure::Failed(
                            "it is excluded as a secret".to_owned(),
                        )));
                    }
                    let read = reader.read(
                        &ReadArgs::whole(&named),
                        &location,
                        rules.exclusions(),
                        &stop,
                    );
                    Some(
                        read.map(|text| format!("The user attached {}:\n{text}", location.shown())),
                    )
                })
                .await?;
            let Some(read) = read else {
                continue;
            };
            match read {
                Ok(text) => {
                    self.append(RecordBody::FileAttached(FileAttached { input, path, text }))?;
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
