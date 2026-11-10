//! Complete bounded content is released only after original native selection and hash rechecks.

use std::collections::TryReserveError;
use std::io::Read;
use std::time::Instant;

use oclank_core::record::ContentHash;
use tokio_util::sync::CancellationToken;

use super::{Procfs, SelectedRegular, SelectionError, checkpoint};

/// Why an acquisition cannot publish a complete checked byte sequence.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ContentError {
    #[error("file exceeds the consumer's acquisition bound")]
    TooLarge,
    #[error("complete file content changed during acquisition")]
    Changed,
    #[error("complete file content storage is unavailable")]
    Storage(#[from] TryReserveError),
    #[error(transparent)]
    Selection(#[from] SelectionError),
}

/// Complete raw bytes and their BLAKE3 hash; this value is no edit or absence observation.
pub(crate) struct CompleteContent {
    bytes: Vec<u8>,
    hash: ContentHash,
}

impl CompleteContent {
    /// Borrows the original complete raw bytes, before any presentation or redaction.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The original complete raw bytes, owned.
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Borrows the hash of every raw byte, independent of a consumer's displayed range.
    pub(crate) const fn hash(&self) -> &ContentHash {
        &self.hash
    }
}

impl SelectedRegular<'_, '_> {
    /// Acquires a whole file within the consumer's existing bound and rechecks around hashing.
    ///
    /// Permission, synced intent or implicit-input timing, exclusions and baseline eligibility
    /// remain the actual consumer's obligations. An oversized file is never acquired as a prefix.
    pub(crate) fn acquire_complete(
        &self,
        kernel: &Procfs,
        limit: usize,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<CompleteContent, ContentError> {
        self.acquire_complete_hashed_by(kernel, limit, deadline, cancel, ContentHash::of)
    }

    fn acquire_complete_hashed_by(
        &self,
        kernel: &Procfs,
        limit: usize,
        deadline: Instant,
        cancel: &CancellationToken,
        hash: impl FnOnce(&[u8]) -> ContentHash,
    ) -> Result<CompleteContent, ContentError> {
        self.recheck(deadline, cancel)?;
        let length = usize::try_from(self.byte_len()).map_err(|_| ContentError::TooLarge)?;
        if length > limit {
            return Err(ContentError::TooLarge);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length)?;
        bytes.resize(length, 0);
        let complete = self.with_reader(kernel, deadline, cancel, |reader| {
            read_complete(reader, &mut bytes, deadline, cancel)
        })?;
        if !complete {
            return Err(ContentError::Changed);
        }
        let hash = hash(&bytes);
        self.recheck(deadline, cancel)?;
        Ok(CompleteContent { bytes, hash })
    }
}

fn read_complete(
    reader: &mut impl Read,
    bytes: &mut [u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<bool, SelectionError> {
    for chunk in bytes.chunks_mut(8192) {
        let mut remaining = chunk;
        while !remaining.is_empty() {
            checkpoint(deadline, cancel)?;
            let count = reader.read(remaining)?;
            checkpoint(deadline, cancel)?;
            if count == 0 {
                return Ok(false);
            }
            remaining = &mut remaining[count..];
        }
    }
    checkpoint(deadline, cancel)?;
    let count = reader.read(&mut [0; 1])?;
    checkpoint(deadline, cancel)?;
    Ok(count == 0)
}

#[cfg(test)]
mod tests;
