//! How the confined file access's native failures read to the model: fixed
//! text naming the kind of failure, never a file's content or another
//! alias's name.

use std::io;

use oclank_core::tools::{ReadFailure, Stopped};

use super::MAX_FILE_BYTES;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::regular::SelectionError;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::procfs::ProcfsError;
use crate::filesystem::identity::regular_file::RegularFileError;

pub(super) fn is_not_found_context(error: &ContextError) -> bool {
    matches!(error, ContextError::Identity(IdentityError::Io(io)) if io.kind() == io::ErrorKind::NotFound)
}

pub(super) fn context_failure(error: ContextError) -> ReadFailure {
    match error {
        ContextError::Cancelled | ContextError::Kernel(ProcfsError::Cancelled) => {
            Stopped::Cancelled.into()
        }
        ContextError::TimedOut | ContextError::Kernel(ProcfsError::TimedOut) => {
            Stopped::TimedOut.into()
        }
        ContextError::Identity(IdentityError::Io(error))
            if error.kind() == io::ErrorKind::NotADirectory =>
        {
            ReadFailure::Failed("A component of the path is not a directory.".to_owned())
        }
        ContextError::Identity(IdentityError::Io(error)) => error.into(),
        ContextError::Changed | ContextError::Identity(IdentityError::Changed) => changed(),
        ContextError::Identity(_)
        | ContextError::Storage(_)
        | ContextError::Name(_)
        | ContextError::Kernel(_) => unsupported(),
    }
}

pub(super) fn selection_failure(error: SelectionError) -> ReadFailure {
    match error {
        SelectionError::Context(error) => context_failure(error),
        SelectionError::Profile(RegularFileError::WrongKind) => ReadFailure::Failed(
            "The path is not a regular file; links are not followed and directories are listed, not read."
                .to_owned(),
        ),
        SelectionError::Profile(RegularFileError::MultipleLinks) => ReadFailure::Failed(
            "The file has more than one hard link, which file tools do not read yet.".to_owned(),
        ),
        SelectionError::Profile(RegularFileError::Io(error)) | SelectionError::Io(error) => {
            error.into()
        }
        SelectionError::Changed | SelectionError::Profile(RegularFileError::Changed) => changed(),
        SelectionError::Profile(RegularFileError::Cancelled) => Stopped::Cancelled.into(),
        SelectionError::Profile(RegularFileError::TimedOut) => Stopped::TimedOut.into(),
        SelectionError::Profile(
            RegularFileError::Unsupported
            | RegularFileError::ChangedMount
            | RegularFileError::InvalidSize,
        )
        | SelectionError::Name(_)
        | SelectionError::Kernel(_) => unsupported(),
    }
}

pub(super) fn content_failure(error: ContentError) -> ReadFailure {
    match error {
        ContentError::TooLarge => ReadFailure::Failed(format!(
            "The file is larger than {} MiB, so it is not read.",
            MAX_FILE_BYTES / (1024 * 1024)
        )),
        ContentError::Changed => changed(),
        ContentError::Storage(_) => no_memory(),
        ContentError::Selection(error) => selection_failure(error),
    }
}

pub(super) fn no_memory() -> ReadFailure {
    ReadFailure::Failed("The file could not be held in memory.".to_owned())
}

pub(super) fn changed() -> ReadFailure {
    ReadFailure::Failed("The file changed while it was read; read it again.".to_owned())
}

fn unsupported() -> ReadFailure {
    ReadFailure::Failed("This path cannot be read safely on this filesystem.".to_owned())
}
