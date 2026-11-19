//! What a path you type attaches, once the turn delivering the input has
//! started: a word `@path` that names a file attaches its text, read as the
//! `read` tool reads it, and a word naming a PNG, JPEG, GIF or WebP file,
//! with `@` or without, attaches the image for a model that takes images.
//! A path you type needs no approval; a secret-excluded file is not
//! attached. Text from `exec` or piped in may hold anyone's words, so it
//! attaches nothing.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tokio_util::sync::CancellationToken;

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::permissions::Rules;
use crate::provider::ImageKind;
use crate::record::{FileAttached, ImageAttached, InputSource, RecordBody, Seq};
use crate::tools::{FileTools, MAX_PATH_CHARS, ReadArgs, ReadTool, Stop};
use crate::workspace::Location;

/// The largest image attached, in bytes: encoded, it stays within the
/// 5 MB a provider takes for one image.
const MAX_IMAGE_BYTES: u64 = 3_750_000;

/// The extensions a typed word names an image by, compared without case.
const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// A path one input names.
#[derive(Debug, PartialEq, Eq)]
struct Named {
    path: String,
    /// Written as `@path`.
    at: bool,
    image: bool,
}

impl Named {
    /// The path as the input wrote it.
    fn written(&self) -> String {
        if self.at {
            format!("@{}", self.path)
        } else {
            self.path.clone()
        }
    }
}

/// What a named path attaches.
enum Attached {
    Text(String),
    Image(ImageKind, String),
}

impl Session {
    /// Attaches what each of `inputs` names, recording it, or why it was not
    /// attached, until `cancel` fires. A word that names no file is left as
    /// text. Each file is read on a worker, so the session keeps serving
    /// input meanwhile.
    pub(super) async fn attach_files(
        &mut self,
        inputs: &[Seq],
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some(files) = self.files.clone() else {
            return Ok(());
        };
        let named: Vec<(Seq, Named)> = self
            .records
            .iter()
            .filter(|record| inputs.contains(&record.seq))
            .filter_map(|record| match &record.body {
                RecordBody::UserInput(input) if input.source == InputSource::Tui => {
                    Some((record.seq, &input.text))
                }
                _ => None,
            })
            .flat_map(|(seq, text)| named(text).into_iter().map(move |named| (seq, named)))
            .collect();
        let images = self.capabilities().images;
        for (input, named) in named {
            if cancel.is_cancelled() {
                break;
            }
            let written = named.written();
            let Named { path, image, .. } = named;
            let recorded = path.clone();
            let (reader, rules) = (Arc::clone(&files), Arc::clone(&self.rules));
            let stop = Stop::new(cancel.clone(), Instant::now() + ReadTool::Read.timeout());
            let read = self
                .on_worker(cancel, move || {
                    let location = reader.workspace().locate(&path).ok()?;
                    if !location.path().exists() {
                        return None;
                    }
                    if reader
                        .workspace()
                        .is_excluded(&location, rules.exclusions())
                    {
                        return Some(Err("it is excluded as a secret".to_owned()));
                    }
                    Some(if image {
                        read_image(location.path(), images)
                    } else {
                        text(&reader, &path, &location, &rules, &stop)
                    })
                })
                .await?;
            match read {
                None => {}
                Some(Ok(Attached::Text(text))) => {
                    self.append(RecordBody::FileAttached(FileAttached {
                        input,
                        path: recorded,
                        text,
                    }))?;
                }
                Some(Ok(Attached::Image(kind, data))) => {
                    self.append(RecordBody::ImageAttached(ImageAttached {
                        input,
                        path: recorded,
                        kind,
                        data,
                    }))?;
                }
                Some(Err(why)) => {
                    self.refuse(
                        Refusal::Attachment,
                        &format!("{written} was not attached: {why}"),
                    )?;
                }
            }
        }
        Ok(())
    }
}

/// The file's text, as the `read` tool reads it, for the model.
fn text(
    reader: &FileTools,
    path: &str,
    location: &Location,
    rules: &Rules,
    stop: &Stop,
) -> Result<Attached, String> {
    reader
        .read(&ReadArgs::whole(path), location, rules.exclusions(), stop)
        .map(|text| Attached::Text(format!("The user attached {}:\n{text}", location.shown())))
        .map_err(|failure| failure.to_string())
}

/// The image at `path`, encoded, when the model takes images (`images`)
/// and the file is one within the bound.
fn read_image(path: &Path, images: bool) -> Result<Attached, String> {
    if !images {
        return Err("this model takes no images".to_owned());
    }
    let file = File::open(path).map_err(|error| failed(&error))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(&error))?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err("it is larger than the 3.75 MB an image may be".to_owned());
    }
    let kind = ImageKind::of(&bytes)
        .ok_or_else(|| "it is not a PNG, JPEG, GIF or WebP image".to_owned())?;
    Ok(Attached::Image(kind, STANDARD.encode(&bytes)))
}

fn failed(error: &io::Error) -> String {
    format!("it could not be read: {}", error.kind())
}

/// Whether `path` ends in an image's extension.
fn names_image(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && !stem.ends_with('/')
            && IMAGE_EXTENSIONS
                .iter()
                .any(|image| extension.eq_ignore_ascii_case(image))
    })
}

/// The paths `text` names: words that start with `@`, and words that name
/// an image by their extension, without the punctuation or quotes around
/// them, each once, in order.
fn named(text: &str) -> Vec<Named> {
    let mut found: Vec<Named> = Vec::new();
    for word in text.split_whitespace() {
        let (at, path) = match word.strip_prefix('@') {
            Some(path) => (true, path),
            None => (false, word),
        };
        // A path in a sentence may carry its punctuation, or a pasted one
        // its quotes; an image is named without them.
        let bare = path
            .trim_start_matches(['(', '\'', '"'])
            .trim_end_matches([',', '.', ';', ':', '!', '?', ')', '\'', '"']);
        let image = names_image(bare);
        let path = if image { bare } else { path };
        if (at || image)
            && !path.is_empty()
            && path.len() <= MAX_PATH_CHARS
            && !found.iter().any(|held| held.path == path)
        {
            found.push(Named {
                path: path.to_owned(),
                at,
                image,
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_at_words_and_image_words_each_once() {
        let found = named(
            "see @src/lib.rs and @README.md, mail a@b.c, @src/lib.rs @ shot.PNG '/tmp/a b.jpg' \
             logo.png .png notes.txt @logo.png \"pasted.webp\" (end.gif).",
        );
        let found: Vec<(&str, bool, bool)> = found
            .iter()
            .map(|named| (named.path.as_str(), named.at, named.image))
            .collect();
        assert_eq!(
            found,
            [
                ("src/lib.rs", true, false),
                ("README.md,", true, false),
                ("shot.PNG", false, true),
                ("b.jpg", false, true),
                ("logo.png", false, true),
                ("pasted.webp", false, true),
                ("end.gif", false, true),
            ]
        );
    }

    #[test]
    fn an_image_is_known_by_its_first_bytes() {
        assert_eq!(ImageKind::of(b"\x89PNG\r\n\x1a\n"), Some(ImageKind::Png));
        assert_eq!(
            ImageKind::of(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageKind::Jpeg)
        );
        assert_eq!(ImageKind::of(b"GIF89a"), Some(ImageKind::Gif));
        assert_eq!(
            ImageKind::of(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageKind::Webp)
        );
        assert_eq!(ImageKind::of(b"not an image"), None);
    }
}
