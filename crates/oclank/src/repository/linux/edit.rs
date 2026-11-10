//! Preparing an edit or a write on Linux. The target is selected from the
//! held worktree without following links; every spelling, each directory a
//! creation makes included, is checked against the restrictions before any
//! content is opened; an existing file must still be what this session's
//! last read of it found; and the change is computed and described without
//! releasing anything to the model.

use std::ffi::OsStr;
use std::io;

use oclank_core::permissions::{FileRestrictions, Spelling, SpellingRole};
use oclank_core::record::{AfterImage, ContentHash, Mode, PolicyDenial, Preimage};
use oclank_core::tools::{
    Change, LockFailure, MAX_EDIT_BYTES, Preparation, PreparedWrite, ReadFailure, Stop, Target,
    WorktreeLock, WriteBackend, WriteCall, WriteFailure, WriteTool, apply_edit, changed_since_read,
    describe, not_read, too_large_to_edit,
};

use super::resolve::Resolution;
use super::{
    RepositoryReads, content_failure, context_failure, is_not_found_context, selection_failure,
};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{
    RetainedRegular, SelectedRegular, SelectionError,
};
use crate::filesystem::identity::context::descendants::write::RetainedDirectory;
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::regular_file::RegularFileError;

/// What the model is told of a change whose target is a directory.
const DIRECTORY: &str = "The path is a directory.";

/// What the model is told of a change whose target is a device, a FIFO or
/// another entry that is not a regular file.
const NOT_REGULAR: &str = "The path is not a regular file.";

/// What preparing a call found, with every spelling it classified.
pub(super) struct Prepared {
    pub(super) spellings: Vec<Spelling>,
    pub(super) result: Result<PreparedEdit, Refusal>,
}

/// Why preparation computed no change.
#[derive(Debug)]
pub(super) enum Refusal {
    Denied(PolicyDenial),
    Failed(WriteFailure),
}

impl From<WriteFailure> for Refusal {
    fn from(failure: WriteFailure) -> Self {
        Self::Failed(failure)
    }
}

impl From<ReadFailure> for Refusal {
    fn from(failure: ReadFailure) -> Self {
        Self::Failed(match failure {
            ReadFailure::Stopped(stopped) => WriteFailure::Stopped(stopped),
            ReadFailure::Io(error) => WriteFailure::Io(error),
            ReadFailure::Failed(message) => WriteFailure::Refused(message),
        })
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Failed(WriteFailure::Io(error))
    }
}

/// A change computed from its target, held until it is installed.
pub(super) struct PreparedEdit {
    reads: RepositoryReads,
    tool: WriteTool,
    /// The path as the model wrote it, which results name.
    requested: String,
    /// The target's components beneath the worktree.
    names: Vec<String>,
    found: Found,
    /// The new contents, whose hash `change.after` records.
    after: Vec<u8>,
    /// Lines the change removes and adds, as its diff counts them.
    lines: (usize, usize),
    /// The line naming the resolved path, when a link was followed.
    note: Option<String>,
    change: Change,
}

/// The target as preparation found it.
enum Found {
    /// An existing file, the object this session's last read observed.
    Existing(RetainedRegular),
    /// Absent from the component `missing` on; the ones before it are
    /// existing directories, the deepest of which is `ancestor`.
    Absent {
        missing: usize,
        ancestor: RetainedDirectory,
    },
}

impl WriteBackend for RepositoryReads {
    fn implements(&self, tool: WriteTool) -> bool {
        match tool {
            WriteTool::Edit | WriteTool::Write => true,
        }
    }

    fn prepare(
        &self,
        call: &WriteCall,
        restrictions: &FileRestrictions,
        stop: &Stop,
    ) -> PreparedWrite {
        let Prepared { spellings, result } = self.prepare_edit(call, restrictions, stop);
        let preparation = match result {
            Ok(prepared) => Preparation::Ready(Box::new(prepared)),
            Err(Refusal::Denied(denial)) => Preparation::Denied(denial),
            Err(Refusal::Failed(failure)) => Preparation::Failed(failure),
        };
        PreparedWrite {
            spellings,
            preparation,
        }
    }

    fn lock(&self, stop: &Stop) -> Result<WorktreeLock, LockFailure> {
        lock::worktree(self.reach.context.origins().data(), &self.worktree, stop)
    }
}

impl RepositoryReads {
    /// Classifies, selects and reads the target of `call` and computes its
    /// change. Every spelling is checked against `restrictions` before any
    /// content is opened.
    pub(super) fn prepare_edit(
        &self,
        call: &WriteCall,
        restrictions: &FileRestrictions,
        stop: &Stop,
    ) -> Prepared {
        let mut request = Request {
            reads: self,
            call,
            restrictions,
            stop,
            spellings: Vec::new(),
            links: Vec::new(),
            note: None,
        };
        let result = request.prepare();
        Prepared {
            spellings: request.spellings,
            result,
        }
    }
}

/// One call being prepared, and the spellings it has classified so far.
struct Request<'a> {
    reads: &'a RepositoryReads,
    call: &'a WriteCall,
    restrictions: &'a FileRestrictions,
    stop: &'a Stop,
    spellings: Vec<Spelling>,
    /// The target's other spellings, through the links it was resolved by.
    links: Vec<Vec<String>>,
    /// The line naming the resolved path, when a link was followed.
    note: Option<String>,
}

impl Request<'_> {
    fn prepare(&mut self) -> Result<PreparedEdit, Refusal> {
        let requested = self.reads.names(self.call.path())?;
        let walked = self.reads.walked(self.call.path())?;
        let resolution = self.reads.resolve(&walked, self.stop);
        let names = match &resolution {
            Ok(Resolution::Resolved(resolved)) => {
                self.links = resolved
                    .spellings
                    .iter()
                    .filter(|spelling| **spelling != resolved.expanded)
                    .cloned()
                    .collect();
                self.note = resolved.note();
                resolved.expanded.clone()
            }
            Ok(Resolution::Excluded) | Err(_) => {
                requested.iter().map(|name| (*name).to_owned()).collect()
            }
        };
        let result = match resolution {
            Ok(Resolution::Resolved(_)) => self.select(&names),
            Ok(Resolution::Excluded) => Err(Refusal::Denied(PolicyDenial::SecretExclusion)),
            Err(failure) => Err(failure.into()),
        };
        // A refusal found before the target's kind was known is published
        // only once the requested spelling passes the live check, which
        // treats it as replaced, the stricter role.
        if result.is_err() && self.spellings.is_empty() && !names.is_empty() {
            self.classify_target(&names, SpellingRole::Replaced)?;
        }
        result
    }

    /// Selects the directories of `names` from the root without following
    /// links, then prepares the change of its last component.
    fn select(&mut self, names: &[String]) -> Result<PreparedEdit, Refusal> {
        let Some((file, parents)) = names.split_last() else {
            return Err(refused(DIRECTORY));
        };
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        let mut directory = self
            .reads
            .reach
            .context
            .directory(deadline, cancel)
            .map_err(context_failure)?;
        for (index, name) in parents.iter().enumerate() {
            match directory.select_directory(OsStr::new(name), deadline, cancel) {
                Ok(DirectoryContext::Excluded) => {
                    return Err(Refusal::Denied(PolicyDenial::SecretExclusion));
                }
                Ok(DirectoryContext::NotExcluded(next)) => directory = next,
                Err(error) if is_not_found_context(&error) => {
                    return self.creation(names, index, &directory);
                }
                Err(error) => return Err(context_failure(error).into()),
            }
        }
        match directory.select_regular(OsStr::new(file), deadline, cancel) {
            Ok(None) => Err(Refusal::Denied(PolicyDenial::SecretExclusion)),
            Ok(Some(selected)) => self.replacement(names, &selected),
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                self.creation(names, parents.len(), &directory)
            }
            Err(SelectionError::Profile(RegularFileError::WrongKind)) => {
                Err(self.wrong_kind(&directory, file))
            }
            Err(error) => Err(selection_failure(error).into()),
        }
    }

    /// Prepares the replacement of the existing file `selected`, which must
    /// be the object this session last read, unchanged.
    fn replacement(
        &mut self,
        names: &[String],
        selected: &SelectedRegular<'_, '_>,
    ) -> Result<PreparedEdit, Refusal> {
        self.classify_target(names, SpellingRole::Replaced)?;
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        let path = self.call.path();
        let stored = names.join("/");
        let (hash, mode) = {
            let mut observations = self.reads.observations()?;
            let Some(observation) = observations.get(&stored) else {
                return Err(not_read(path).into());
            };
            if !selected
                .is_unchanged(observation.object(), deadline, cancel)
                .map_err(selection_failure)?
            {
                observations.retire(&stored);
                return Err(changed_since_read(path).into());
            }
            (observation.hash().clone(), observation.mode())
        };
        let limit = usize::try_from(MAX_EDIT_BYTES).unwrap_or(usize::MAX);
        // Other bytes in the observed object are a change like any other.
        let acquired = selected
            .acquire_complete(&self.reads.reach.kernel, limit, deadline, cancel)
            .and_then(|content| {
                (*content.hash() == hash)
                    .then_some(content)
                    .ok_or(ContentError::Changed)
            });
        let content = match acquired {
            Ok(content) => content,
            Err(error) if is_change(&error) => {
                self.reads.observations()?.retire(&stored);
                return Err(changed_since_read(path).into());
            }
            Err(ContentError::TooLarge) => return Err(too_large_to_edit().into()),
            Err(error) => return Err(content_failure(error).into()),
        };
        self.stop.check().map_err(WriteFailure::from)?;
        let object = selected.retain()?;
        let target = Target::Existing(Preimage {
            path: stored,
            hash,
            mode: Some(mode),
        });
        self.ready(
            names,
            Found::Existing(object),
            target,
            mode,
            Some(content.bytes()),
        )
    }

    /// Prepares the creation of `names`, absent from the component at
    /// `missing` on, beneath `parent`, the deepest existing directory.
    fn creation(
        &mut self,
        names: &[String],
        missing: usize,
        parent: &ContextDirectory<'_>,
    ) -> Result<PreparedEdit, Refusal> {
        for end in missing + 1..names.len() {
            self.classify(&names[..end], SpellingRole::Created)?;
        }
        self.classify_target(names, SpellingRole::Created)?;
        let absent: Vec<&OsStr> = names[missing..].iter().map(OsStr::new).collect();
        match parent.select_missing(&absent, self.stop.deadline(), self.stop.cancel()) {
            Ok(Some(_)) => {}
            Ok(None) | Err(MissingError::Excluded) => {
                return Err(Refusal::Denied(PolicyDenial::SecretExclusion));
            }
            Err(error) => return Err(missing_failure(error)),
        }
        if matches!(self.call, WriteCall::Edit(_)) {
            return Err(refused(&format!(
                "{} does not exist; create it with write.",
                self.call.path()
            )));
        }
        let target = Target::Created(names.join("/"));
        let found = Found::Absent {
            missing,
            ancestor: parent.retain()?,
        };
        self.ready(names, found, target, Mode::Regular, None)
    }

    /// The change of `target`, which holds `before` or is absent, to the
    /// new contents with `mode`.
    fn ready(
        &self,
        names: &[String],
        found: Found,
        target: Target,
        mode: Mode,
        before: Option<&[u8]>,
    ) -> Result<PreparedEdit, Refusal> {
        let after = match self.call {
            WriteCall::Edit(args) => apply_edit(args, before.unwrap_or_default())?,
            WriteCall::Write(args) => args.content().as_bytes().to_vec(),
        };
        let described = describe(self.call, before, &after);
        self.stop.check().map_err(WriteFailure::from)?;
        Ok(PreparedEdit {
            reads: self.reads.clone(),
            tool: self.call.tool(),
            requested: self.call.path().to_owned(),
            names: names.to_vec(),
            found,
            lines: (described.removed, described.added),
            change: Change {
                target,
                after: AfterImage {
                    hash: ContentHash::of(&after),
                    mode,
                },
                display: with_resolution(described.display, self.note.as_deref()),
            },
            note: self.note.clone(),
            after,
        })
    }

    /// Records the target's spelling `names`, and each spelling of it
    /// through a link, with `role`, and denies them when one reaches a
    /// restriction.
    fn classify_target(&mut self, names: &[String], role: SpellingRole) -> Result<(), Refusal> {
        self.classify(names, role)?;
        for link in std::mem::take(&mut self.links) {
            self.classify(&link, role)?;
        }
        Ok(())
    }

    /// Records the spelling of `names` with `role`, and denies it when it
    /// reaches a restriction.
    fn classify(&mut self, names: &[String], role: SpellingRole) -> Result<(), Refusal> {
        let components = names.iter().map(|name| name.as_bytes().to_vec()).collect();
        let spelling = Spelling::new(components, role)
            .ok_or_else(|| refused("The path cannot be classified."))?;
        let denial = self.restrictions.denial(&spelling);
        self.spellings.push(spelling);
        denial.map_or(Ok(()), |denial| Err(Refusal::Denied(denial)))
    }

    /// Why `name` in `parent`, which is not a regular file, cannot change.
    fn wrong_kind(&self, parent: &ContextDirectory<'_>, name: &str) -> Refusal {
        let (deadline, cancel) = (self.stop.deadline(), self.stop.cancel());
        match parent.select_directory(OsStr::new(name), deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(_)) => refused(DIRECTORY),
            Ok(DirectoryContext::Excluded) => Refusal::Denied(PolicyDenial::SecretExclusion),
            Err(error) if is_not_directory(&error) => refused(NOT_REGULAR),
            Err(error) => context_failure(error).into(),
        }
    }
}

/// Whether acquisition failed because the file itself changed while it was
/// read, which is a change since the observation.
const fn is_change(error: &ContentError) -> bool {
    matches!(
        error,
        ContentError::Changed
            | ContentError::Selection(
                SelectionError::Changed | SelectionError::Profile(RegularFileError::Changed)
            )
    )
}

fn is_not_directory(error: &ContextError) -> bool {
    matches!(error, ContextError::Identity(IdentityError::Io(io)) if io.kind() == io::ErrorKind::NotADirectory)
}

/// `display` with `note`, when there is one, after its header line.
fn with_resolution(display: String, note: Option<&str>) -> String {
    let Some(note) = note else {
        return display;
    };
    match display.split_once('\n') {
        Some((header, rest)) => format!("{header}\n{note}\n{rest}"),
        None => format!("{display}\n{note}\n"),
    }
}

fn missing_failure(error: MissingError) -> Refusal {
    match error {
        MissingError::Changed => refused("The path changed while it was checked; try again."),
        MissingError::TooLong => refused("The path is too long."),
        MissingError::Storage(_) => refused("The path could not be held in memory."),
        MissingError::Context(error) => context_failure(error).into(),
        MissingError::Io(error) => error.into(),
        MissingError::Excluded => Refusal::Denied(PolicyDenial::SecretExclusion),
    }
}

fn refused(message: &str) -> Refusal {
    Refusal::Failed(WriteFailure::Refused(message.to_owned()))
}

mod install;
mod lock;
#[cfg(test)]
mod tests;
