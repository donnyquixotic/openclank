//! The Linux repository context and its `read`: every component is selected
//! from the held worktree without following links, exclusions are decided
//! from metadata before the permission decision, and content is acquired
//! whole within its bound only after the intent is durable. Each complete
//! read is kept as this session's observation of the file it returned.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{
    GrepArgs, ListArgs, MAX_EDIT_BYTES, Prepared, PreparedRead, ReadArgs, ReadBackend, ReadCall,
    ReadFailure, ReadTool, Stop, Stopped,
};
use tokio_util::sync::CancellationToken;

use super::request::{self, OutsideWorktree};
use super::{Opened, text};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::context::{ContextError, ContextObservation, RootContext};
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::filesystem::identity::outside::binding_lock::{BindingLock, BindingLockError};
use crate::filesystem::identity::outside::context_origins::ContextOrigins;
use crate::filesystem::identity::procfs::{Procfs, ProcfsError};
use crate::filesystem::identity::protection::InvocationUser;
use crate::filesystem::identity::regular_file::RegularFileError;
use guidance::TurnGuidance;
use observations::{Observation, Observations};

/// The largest file a read acquires; a larger one is refused whole, never
/// read as a prefix.
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

// Every file a read acquires is small enough to edit, so every complete
// read is an observation.
const _: () = assert!(MAX_FILE_BYTES as u64 <= MAX_EDIT_BYTES);

/// How long launch spends observing the root's native context.
const OBSERVE_FOR: Duration = Duration::from_secs(5);

/// How often launch tries the data directory's lock, which another session
/// holds only while it starts.
const LOCK_ATTEMPTS: u32 = 20;

/// What a model is told when a read reaches an excluded path after its
/// decision allowed it.
pub(super) const EXCLUDED: &str = "The requested path is excluded from file tools.";

/// Why a session in a repository offers no file tool.
#[derive(Debug, thiserror::Error)]
pub(super) enum ReadsUnavailable {
    #[error(transparent)]
    Lock(#[from] BindingLockError),
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error(transparent)]
    Kernel(#[from] ProcfsError),
    #[error("the worktree lies in an excluded location")]
    Excluded,
}

/// The repository `cwd` lies in, or `None` outside a supported one.
pub(super) fn open(cwd: &Path, data: &Path) -> Option<Opened> {
    RepositoryDiscovery::open(cwd)
        .ok()
        .map(|discovery| opened(&discovery, data))
}

/// The session's binding to `discovery`'s roots, with read tools when the
/// root's native context can be observed.
fn opened(discovery: &RepositoryDiscovery, data: &Path) -> Opened {
    let repository = discovery.repository().recorded_path().to_owned();
    let worktree = discovery.worktree().recorded_path().to_owned();
    // A session that cannot reach the repository's files still chats.
    let reads = observe(discovery, data).ok().map(|reach| {
        Arc::new(RepositoryReads::new(reach, worktree.clone())) as Arc<dyn ReadBackend>
    });
    Opened {
        repository,
        worktree,
        reads,
    }
}

/// The root's native context, observed under the data directory's lock,
/// which is released once the origins are retained.
pub(super) fn observe(
    discovery: &RepositoryDiscovery,
    data: &Path,
) -> Result<Reach, ReadsUnavailable> {
    let origins = {
        let lock = lock(discovery, data)?;
        ContextOrigins::retain(discovery, &lock)?
    };
    let deadline = Instant::now() + OBSERVE_FOR;
    match RootContext::observe(origins, deadline, &CancellationToken::new())? {
        RootContext::Excluded => Err(ReadsUnavailable::Excluded),
        RootContext::NotExcluded(context) => Ok(Reach {
            context,
            kernel: Procfs::open()?,
        }),
    }
}

fn lock(discovery: &RepositoryDiscovery, data: &Path) -> Result<BindingLock, ReadsUnavailable> {
    let mut attempt = 1;
    loop {
        match BindingLock::acquire(
            data,
            discovery.repository(),
            discovery.worktree(),
            InvocationUser::capture(),
        ) {
            Err(BindingLockError::LockBusy) if attempt < LOCK_ATTEMPTS => {
                attempt += 1;
                thread::sleep(Duration::from_millis(50));
            }
            result => return Ok(result?),
        }
    }
}

/// The observed root and the kernel route content is acquired through.
pub(super) struct Reach {
    context: ContextObservation,
    kernel: Procfs,
}

/// The read tools on one repository's worktree.
#[derive(Clone)]
struct RepositoryReads {
    reach: Arc<Reach>,
    worktree: String,
    exclusions: SecretExclusions,
    /// What the running turn has supplied, shared by every prepared read.
    guidance: Arc<Mutex<TurnGuidance>>,
    /// What this session's reads found, which its edits must still find.
    observations: Arc<Mutex<Observations>>,
}

impl RepositoryReads {
    fn new(reach: Reach, worktree: String) -> Self {
        Self {
            reach: Arc::new(reach),
            worktree,
            exclusions: SecretExclusions::default(),
            guidance: Arc::default(),
            observations: Arc::default(),
        }
    }
}

impl ReadBackend for RepositoryReads {
    fn implements(&self, tool: ReadTool) -> bool {
        match tool {
            ReadTool::Grep | ReadTool::List | ReadTool::Read => true,
        }
    }

    fn turn_guidance(&self, stop: &Stop) -> Result<String, ReadFailure> {
        let root = self
            .reach
            .context
            .directory(stop.deadline(), stop.cancel())
            .map_err(context_failure)?;
        let observed = self.observe_guidance(&root, &[], stop)?;
        let mut turn = self.turn()?;
        turn.reset();
        turn.supply(vec![(String::new(), observed)])
    }

    fn prepare(&self, call: &ReadCall, stop: &Stop) -> Prepared {
        match call {
            ReadCall::Read(args) => match self
                .forget(args.path())
                .and_then(|_| self.locate(args.path(), stop, |_, _| Ok(()), |_| Ok(())))
            {
                Ok(Located::Excluded) => Prepared::Excluded,
                Ok(Located::Missing | Located::Found(())) => {
                    Prepared::Ready(Box::new(PreparedFileRead {
                        reads: self.clone(),
                        args: args.clone(),
                    }))
                }
                // The run reports what preparation found, even if the path
                // has changed since.
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
            ReadCall::List(args) => match self.list_excluded(args.path(), stop) {
                Ok(true) => Prepared::Excluded,
                Ok(false) => Prepared::Ready(Box::new(PreparedList {
                    reads: self.clone(),
                    args: args.clone(),
                })),
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
            ReadCall::Grep(args) => match self.search_excluded(args.path(), stop) {
                Ok(true) => Prepared::Excluded,
                Ok(false) => Prepared::Ready(Box::new(PreparedGrep {
                    reads: self.clone(),
                    args: args.clone(),
                })),
                Err(failure) => Prepared::Ready(Box::new(Refused(failure))),
            },
        }
    }
}

/// What a request names once its components are selected.
pub(super) enum Located<T> {
    Excluded,
    Missing,
    Found(T),
}

impl RepositoryReads {
    /// Selects `requested` without following links, showing `visit` each
    /// directory on the way with its path from the root, and applies
    /// `found` to the selected regular file.
    fn locate<T>(
        &self,
        requested: &str,
        stop: &Stop,
        visit: impl FnMut(&ContextDirectory<'_>, &[&str]) -> Result<(), ReadFailure>,
        found: impl FnOnce(&SelectedRegular<'_, '_>) -> Result<T, ReadFailure>,
    ) -> Result<Located<T>, ReadFailure> {
        let names = self.names(requested)?;
        if self.excluded(&names) {
            return Ok(Located::Excluded);
        }
        let Some((file, parents)) = names.split_last() else {
            return Err(ReadFailure::Failed(
                "The path is the repository root, a directory; read a file in it.".to_owned(),
            ));
        };
        self.descend(parents, &[file], stop, visit, |directory| {
            match directory.select_regular(OsStr::new(file), stop.deadline(), stop.cancel()) {
                Ok(None) => Ok(Located::Excluded),
                Ok(Some(selected)) => found(&selected).map(Located::Found),
                Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    missing(directory, &[file], stop)
                }
                Err(error) => Err(selection_failure(error)),
            }
        })
    }

    /// The normal components of `requested` beneath the worktree.
    fn names<'a>(&self, requested: &'a str) -> Result<Vec<&'a str>, ReadFailure> {
        request::components(requested, &self.worktree).map_err(outside)
    }

    /// Whether a configured exclusion covers the path `names`.
    fn excluded(&self, names: &[&str]) -> bool {
        self.exclusions
            .as_slice()
            .iter()
            .any(|pattern| pattern.matches_components(names.iter().map(|name| name.as_bytes())))
    }

    /// Whether a configured exclusion covers the file `name` in the
    /// directory at `scope` from the root.
    fn excludes_file(&self, scope: &[&str], name: &str) -> bool {
        let mut path = scope.to_vec();
        path.push(name);
        self.excluded(&path)
    }

    /// The guidance source of `directory`, at `scope` from the root; one a
    /// configured exclusion covers is omitted without being read.
    fn observe_guidance(
        &self,
        directory: &ContextDirectory<'_>,
        scope: &[&str],
        stop: &Stop,
    ) -> Result<guidance::Observed, ReadFailure> {
        if self.excludes_file(scope, guidance::FILE) {
            return Ok(guidance::Observed::Omitted);
        }
        guidance::observe(directory, &self.reach.kernel, stop)
    }

    /// Selects the directories `names` from the root without following
    /// links, showing `visit` each with its path from the root, the root
    /// included, and applies `at` to the last. When a directory is missing,
    /// the rest of `names` and then `beyond` is what is checked absent.
    fn descend<T>(
        &self,
        names: &[&str],
        beyond: &[&str],
        stop: &Stop,
        mut visit: impl FnMut(&ContextDirectory<'_>, &[&str]) -> Result<(), ReadFailure>,
        at: impl FnOnce(&ContextDirectory<'_>) -> Result<Located<T>, ReadFailure>,
    ) -> Result<Located<T>, ReadFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let mut directory = self
            .reach
            .context
            .directory(deadline, cancel)
            .map_err(context_failure)?;
        visit(&directory, &[])?;
        for (index, name) in names.iter().enumerate() {
            match directory.select_directory(OsStr::new(name), deadline, cancel) {
                Ok(DirectoryContext::Excluded) => return Ok(Located::Excluded),
                Ok(DirectoryContext::NotExcluded(next)) => {
                    directory = next;
                    visit(&directory, &names[..=index])?;
                }
                Err(error) if is_not_found_context(&error) => {
                    let absent: Vec<&str> = names[index..].iter().chain(beyond).copied().collect();
                    return missing(&directory, &absent, stop);
                }
                Err(error) => return Err(context_failure(error)),
            }
        }
        at(&directory)
    }

    fn read(&self, args: &ReadArgs, stop: &Stop) -> Result<String, ReadFailure> {
        let stored = self.forget(args.path())?;
        let mut observed = Vec::new();
        let visit = |directory: &ContextDirectory<'_>, scope: &[&str]| {
            let source = self.observe_guidance(directory, scope, stop)?;
            observed.push((scope.join("/"), source));
            Ok(())
        };
        let located = self.locate(args.path(), stop, visit, |selected| {
            let content = selected
                .acquire_complete(
                    &self.reach.kernel,
                    MAX_FILE_BYTES,
                    stop.deadline(),
                    stop.cancel(),
                )
                .map_err(content_failure)?;
            stop.check()?;
            let shown = text::render(content.bytes(), args.offset(), args.limit())
                .map_err(|error| ReadFailure::Failed(error.to_string()))?;
            Ok((
                shown,
                Observation::new(selected.retain()?, content.hash().clone()),
            ))
        })?;
        match located {
            Located::Found((shown, observation)) => {
                // Guidance is supplied only with the file it precedes.
                let shown = self.turn()?.supply(observed)? + &shown;
                self.observations()?.record(stored, observation);
                Ok(shown)
            }
            Located::Missing => Ok(format!("The file {} does not exist.", args.path())),
            Located::Excluded => Err(ReadFailure::Failed(EXCLUDED.to_owned())),
        }
    }

    fn turn(&self) -> Result<MutexGuard<'_, TurnGuidance>, ReadFailure> {
        self.guidance.lock().map_err(|_| {
            ReadFailure::Failed("Repository guidance state is unavailable.".to_owned())
        })
    }

    /// Retires the observation of `requested` as a read of it starts, so an
    /// attempt that fails, in preparation or when it runs, leaves no earlier
    /// observation usable, and returns its stored spelling.
    fn forget(&self, requested: &str) -> Result<String, ReadFailure> {
        let stored = self.names(requested)?.join("/");
        self.observations()?.retire(&stored);
        Ok(stored)
    }

    fn observations(&self) -> Result<MutexGuard<'_, Observations>, ReadFailure> {
        self.observations.lock().map_err(|_| {
            ReadFailure::Failed("This session's read state is unavailable.".to_owned())
        })
    }
}

/// An absent first component, checked under its parent, of `names`.
pub(super) fn missing<T>(
    parent: &ContextDirectory<'_>,
    names: &[&str],
    stop: &Stop,
) -> Result<Located<T>, ReadFailure> {
    let names: Vec<&OsStr> = names.iter().map(OsStr::new).collect();
    match parent.select_missing(&names, stop.deadline(), stop.cancel()) {
        Ok(Some(_)) => Ok(Located::Missing),
        Ok(None) | Err(MissingError::Excluded) => Ok(Located::Excluded),
        Err(MissingError::Changed) => Err(changed()),
        Err(MissingError::TooLong) => Err(ReadFailure::Failed("The path is too long.".to_owned())),
        Err(MissingError::Storage(_)) => Err(no_memory()),
        Err(MissingError::Context(error)) => Err(context_failure(error)),
        Err(MissingError::Io(error)) => Err(error.into()),
    }
}

struct PreparedGrep {
    reads: RepositoryReads,
    args: GrepArgs,
}

impl PreparedRead for PreparedGrep {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.grep(&self.args, stop)
    }
}

struct PreparedList {
    reads: RepositoryReads,
    args: ListArgs,
}

impl PreparedRead for PreparedList {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.list(&self.args, stop)
    }
}

struct PreparedFileRead {
    reads: RepositoryReads,
    args: ReadArgs,
}

impl PreparedRead for PreparedFileRead {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        self.reads.read(&self.args, stop)
    }
}

/// A call that failed before its decision, which reports that failure.
struct Refused(ReadFailure);

impl PreparedRead for Refused {
    fn run(self: Box<Self>, _: &Stop) -> Result<String, ReadFailure> {
        Err(self.0)
    }
}

fn outside(error: OutsideWorktree) -> ReadFailure {
    ReadFailure::Failed(error.to_string())
}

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

fn no_memory() -> ReadFailure {
    ReadFailure::Failed("The file could not be held in memory.".to_owned())
}

fn changed() -> ReadFailure {
    ReadFailure::Failed("The file changed while it was read; read it again.".to_owned())
}

fn unsupported() -> ReadFailure {
    ReadFailure::Failed("This path cannot be read safely on this filesystem.".to_owned())
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Sessions get no write backend until installation and undo baselines exist"
    )
)]
mod edit;
mod grep;
mod guidance;
mod list;
mod observations;
#[cfg(test)]
mod tests;
