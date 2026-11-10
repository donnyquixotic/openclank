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
    MAX_EDIT_BYTES, Prepared, ReadArgs, ReadBackend, ReadCall, ReadFailure, ReadTool, Stop,
};
use tokio_util::sync::CancellationToken;

use super::request::{self, OutsideWorktree};
use super::{Opened, text};
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::{SelectedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::context::{ContextError, ContextObservation, RootContext};
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::filesystem::identity::outside::binding_lock::{BindingLock, BindingLockError};
use crate::filesystem::identity::outside::context_origins::ContextOrigins;
use crate::filesystem::identity::procfs::{Procfs, ProcfsError};
use crate::filesystem::identity::protection::InvocationUser;
use failures::{
    changed, content_failure, context_failure, is_not_found_context, no_memory, selection_failure,
};
use guidance::TurnGuidance;
use observations::{Observation, Observations};
use prepared::{PreparedFileRead, PreparedGrep, PreparedList, Refused};
use resolve::{Aliases, Resolved};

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

/// The session's binding to `discovery`'s roots, with file tools when the
/// root's native context can be observed.
fn opened(discovery: &RepositoryDiscovery, data: &Path) -> Opened {
    let repository = discovery.repository().recorded_path().to_owned();
    let worktree = discovery.worktree().recorded_path().to_owned();
    // A session that cannot reach the repository's files still chats.
    let backend = observe(discovery, data)
        .ok()
        .map(|reach| Arc::new(RepositoryReads::new(reach, worktree.clone())));
    let reads = backend
        .as_ref()
        .map(|backend| Arc::clone(backend) as Arc<dyn ReadBackend>);
    let writes = backend.map(|backend| backend as Arc<dyn oclank_core::tools::WriteBackend>);
    Opened {
        repository,
        worktree,
        reads,
        writes,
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
    /// The tools on `reach`'s worktree `worktree`, whose edits take the
    /// worktree lock beneath its data root.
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
        let observed = self.observe_guidance(&root, &[], &Aliases::default(), stop)?;
        let mut turn = self.turn()?;
        turn.reset();
        turn.supply(vec![(String::new(), observed)])
    }

    fn prepare(&self, call: &ReadCall, stop: &Stop) -> Prepared {
        match call {
            ReadCall::Read(args) => match self.forget(args.path()).and_then(|_| {
                self.locate(
                    args.path(),
                    stop,
                    |_, _, _| Ok(()),
                    |_, resolved| {
                        self.observations()?.retire(&resolved.stored());
                        Ok(())
                    },
                )
            }) {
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
    /// Resolves `requested` through its links and selects it without
    /// following any, showing `visit` each directory on the way with its
    /// path from the root, and applies `found` to the selected regular file
    /// and the resolution.
    fn locate<T>(
        &self,
        requested: &str,
        stop: &Stop,
        mut visit: impl FnMut(&ContextDirectory<'_>, &[&str], &Aliases) -> Result<(), ReadFailure>,
        found: impl FnOnce(&SelectedRegular<'_, '_>, &Resolved) -> Result<T, ReadFailure>,
    ) -> Result<Located<T>, ReadFailure> {
        let Some(resolved) = self.resolved(requested, stop)? else {
            return Ok(Located::Excluded);
        };
        let names = resolved.names();
        let Some((file, parents)) = names.split_last() else {
            return Err(ReadFailure::Failed(
                "The path is the repository root, a directory; read a file in it.".to_owned(),
            ));
        };
        let aliases = resolved.aliases();
        let visit =
            |directory: &ContextDirectory<'_>, scope: &[&str]| visit(directory, scope, &aliases);
        self.descend(parents, &[file], stop, visit, |directory| {
            match directory.select_regular(OsStr::new(file), stop.deadline(), stop.cancel()) {
                Ok(None) => Ok(Located::Excluded),
                Ok(Some(selected)) => found(&selected, &resolved).map(Located::Found),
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
    fn excludes_file(&self, scope: &[&str], aliases: &Aliases, name: &str) -> bool {
        let mut path = scope.to_vec();
        path.push(name);
        self.excluded(&path)
            || self.excluded_beneath(aliases, &path)
            || self.excluded_along(aliases, name)
    }

    /// The guidance source of `directory`, at `scope` from the root; one a
    /// configured exclusion covers is omitted without being read.
    fn observe_guidance(
        &self,
        directory: &ContextDirectory<'_>,
        scope: &[&str],
        aliases: &Aliases,
        stop: &Stop,
    ) -> Result<guidance::Observed, ReadFailure> {
        if self.excludes_file(scope, aliases, guidance::FILE) {
            return Ok(guidance::Observed::Omitted);
        }
        let name = OsStr::new(guidance::FILE);
        match directory.link_text(name, stop.deadline(), stop.cancel()) {
            Ok(None) => guidance::observe(directory, &self.reach.kernel, stop),
            Ok(Some(_)) => self.linked_guidance(scope, stop),
            Err(error) => Err(resolve::link_failure(error)),
        }
    }

    /// The guidance source a link named `AGENTS.md` in the directory at
    /// `scope` resolves to, which keeps that directory's scope; a target
    /// that is excluded or leaves the worktree is omitted.
    fn linked_guidance(
        &self,
        scope: &[&str],
        stop: &Stop,
    ) -> Result<guidance::Observed, ReadFailure> {
        let mut path = scope.to_vec();
        path.push(guidance::FILE);
        let resolved = match self.resolved_names(&path, stop) {
            Ok(Some(resolved)) => resolved,
            // A target that is excluded or leaves the worktree is omitted,
            // as an excluded source is; any other failure is the read's.
            Ok(None) => return Ok(guidance::Observed::Omitted),
            Err(ReadFailure::Failed(why)) if why == resolve::LEAVES || why == resolve::TOO_MANY => {
                return Ok(guidance::Observed::Omitted);
            }
            Err(failure) => return Err(failure),
        };
        let names = resolved.names();
        let Some((last, parents)) = names.split_last() else {
            return Err(ReadFailure::Failed(format!(
                "Repository guidance {} cannot be read: it is not a regular file.",
                guidance::FILE
            )));
        };
        let located = self.descend(
            parents,
            &[last],
            stop,
            |_, _| Ok(()),
            |parent| match parent.select_regular(OsStr::new(last), stop.deadline(), stop.cancel()) {
                Ok(None) => Ok(Located::Excluded),
                Ok(Some(selected)) => {
                    guidance::content(&selected, &self.reach.kernel, stop).map(Located::Found)
                }
                Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    Ok(Located::Missing)
                }
                Err(error) => Err(guidance::unselectable(error)),
            },
        )?;
        Ok(match located {
            Located::Found(observed) => observed,
            Located::Missing => {
                return Err(ReadFailure::Failed(format!(
                    "Repository guidance {} cannot be read: its link's target does not exist.",
                    guidance::FILE
                )));
            }
            Located::Excluded => guidance::Observed::Omitted,
        })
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
        let lexical = self.forget(args.path())?;
        let mut observed = Vec::new();
        let visit = |directory: &ContextDirectory<'_>, scope: &[&str], aliases: &Aliases| {
            let source = self.observe_guidance(directory, scope, aliases, stop)?;
            observed.push((scope.join("/"), source));
            Ok(())
        };
        let located = self.locate(args.path(), stop, visit, |selected, resolved| {
            let stored = resolved.stored();
            self.observations()?.retire(&stored);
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
            let shown = match resolved.note() {
                Some(note) => format!("{note}\n{shown}"),
                None => shown,
            };
            let observation = Observation::new(selected.retain()?, content.hash().clone());
            let alias = resolved.followed.then(|| lexical.clone());
            Ok((shown, stored, alias, observation))
        })?;
        match located {
            Located::Found((shown, stored, alias, observation)) => {
                // Guidance is supplied only with the file it precedes.
                let shown = self.turn()?.supply(observed)? + &shown;
                self.observations()?.record(stored, alias, observation);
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

    /// Retires the observation of `requested`, as written, as a read of it
    /// starts, so an attempt that fails, in preparation or when it runs,
    /// leaves no earlier observation usable, and returns that spelling; a
    /// resolved read also retires the file it resolves to, and an
    /// observation made through a link is retired by its spelling too.
    fn forget(&self, requested: &str) -> Result<String, ReadFailure> {
        let lexical = self.names(requested)?.join("/");
        self.observations()?.retire(&lexical);
        Ok(lexical)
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

fn outside(error: OutsideWorktree) -> ReadFailure {
    ReadFailure::Failed(error.to_string())
}

mod edit;
mod failures;
mod grep;
mod guidance;
mod list;
mod observations;
mod prepared;
mod resolve;
#[cfg(test)]
mod tests;
