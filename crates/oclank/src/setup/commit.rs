//! Saving what setup chose as one change: the key first, then the
//! configuration, under the configuration's lock, with the key put back as
//! it was when the configuration cannot be written.

use std::path::PathBuf;

use oclank_core::provider::{EndpointId, ModelRef};

use super::{Context, KeyAnswer, SetupError};
use crate::config::{self, Change, EndpointConfig, NewEntry};
use crate::keys::{Kept, KeyStore};

/// What a commit left: the configuration's path, and where a pasted key
/// went.
pub(super) struct Committed {
    pub(super) path: PathBuf,
    pub(super) key: Option<Kept>,
}

/// Saves the key and writes the configuration, one process at a time; if
/// the configuration cannot be written, the key the endpoint had before
/// goes back, so that nothing is half saved.
pub(super) fn commit(
    cx: &mut Context<'_>,
    id: &EndpointId,
    answer: KeyAnswer,
    model: &ModelRef,
    mut endpoint: EndpointConfig,
    entry: Option<&NewEntry>,
) -> Result<Committed, SetupError> {
    let _lock = config::lock(cx.dir)?;
    let store = KeyStore::new(cx.keychain, cx.dir, cx.variable);
    let saved = match answer {
        KeyAnswer::Pasted(key) => Some(store.save(id, &key, &mut cx.redactor)?),
        KeyAnswer::Variable(_) | KeyAnswer::None => None,
    };
    if let Some(saved) = &saved {
        endpoint.key = Some(saved.kept.source());
    }
    let change = Change {
        model,
        endpoint: &endpoint,
        entry,
    };
    match config::write(cx.dir, &change) {
        Ok(path) => Ok(Committed {
            path,
            key: saved.map(|saved| saved.kept),
        }),
        Err(config) => match saved {
            Some(saved) => match store.undo(id, saved.undo) {
                Ok(()) => Err(SetupError::Config(config)),
                Err(key) => Err(SetupError::Restore {
                    config: Box::new(config),
                    key: Box::new(key),
                }),
            },
            None => Err(SetupError::Config(config)),
        },
    }
}
