//! A private direct-child macOS read operation exercises held-parent acquisition without offering file tools. Root context, complete Unicode-equivalent name matching, guidance, nested paths and in-worktree aliases remain separate prerequisites; Linux builds this module only for native conformance tests.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use oclank_core::permissions::{SecretExclusions, matches_builtin_secret_component};
use oclank_core::tools::{
    Prepared, PreparedRead, ReadArgs, ReadBackend, ReadCall, ReadFailure, ReadTool, Stop,
};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};

use super::identity::IdentityError;
use super::identity::native::NativeDirectory;

/// Whole-file acquisition ceiling, before the shared text presentation limits.
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
std::thread_local! {
    /// Counts candidate-byte syscall attempts independently of later error classification.
    static CONTENT_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// Normal session construction cannot use this incomplete platform boundary.
const UNAVAILABLE: &str = "macOS file tools require root context, guidance and alias integration.";
/// Canonical spelling can reveal an exclusion after the metadata-only preparation.
const EXCLUDED: &str = "The requested path is excluded from file tools.";

/// A held-root operation, unavailable to normal session construction.
struct MacosRead {
    root: Arc<NativeDirectory>,
}

impl MacosRead {
    /// Captures the original directory without supplying repository/source authority.
    fn open(path: &Path) -> Result<Self, ReadFailure> {
        Ok(Self {
            root: NativeDirectory::open(path).map_err(identity_failure)?,
        })
    }

    /// Selects one ordinary name with metadata alone; nested traversal is not implemented.
    fn select(&self, args: &ReadArgs, stop: &Stop) -> Result<Selected, ReadFailure> {
        stop.check()?;
        self.root.recheck().map_err(identity_failure)?;
        let path = Path::new(args.path());
        let relative = if path.is_absolute() {
            path.strip_prefix(self.root.canonical_path())
                .map_err(|_| unsupported_path())?
        } else {
            path
        };
        let mut components = relative
            .components()
            .filter(|component| *component != Component::CurDir);
        let Some(Component::Normal(name)) = components.next() else {
            return Err(unsupported_path());
        };
        if components.next().is_some() {
            return Err(unsupported_path());
        }
        let metadata =
            rustix::fs::statat(&self.root.directory().0, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(io::Error::from)?;
        stop.check()?;
        let stamp = Stamp::select(metadata)?;
        self.root.recheck().map_err(identity_failure)?;
        stop.check()?;
        Ok(Selected {
            root: Arc::clone(&self.root),
            name: name.to_owned(),
            stamp,
        })
    }
}

impl ReadBackend for MacosRead {
    fn implements(&self, tool: ReadTool) -> bool {
        matches!(tool, ReadTool::Read)
    }

    fn turn_guidance(&self, _: &SecretExclusions, stop: &Stop) -> Result<String, ReadFailure> {
        stop.check()?;
        Err(ReadFailure::Failed(UNAVAILABLE.into()))
    }

    fn prepare(&self, call: &ReadCall, exclusions: &SecretExclusions, stop: &Stop) -> Prepared {
        let ReadCall::Read(args) = call else {
            return Prepared::Ready(Box::new(Refused(unsupported_path())));
        };
        if excluded(
            Path::new(args.path())
                .file_name()
                .unwrap_or_else(|| OsStr::new("")),
            exclusions,
        ) {
            return Prepared::Excluded;
        }
        match self.select(args, stop) {
            Ok(selected) => Prepared::Ready(Box::new(FileRead {
                args: args.clone(),
                selected,
                exclusions: exclusions.clone(),
            })),
            Err(error) => Prepared::Ready(Box::new(Refused(error))),
        }
    }
}

/// Original selection metadata is independent of the later content-capable open.
struct Selected {
    root: Arc<NativeDirectory>,
    name: OsString,
    stamp: Stamp,
}

/// All native fields that can invalidate the selected content or object.
struct Stamp(Stat);

impl Stamp {
    /// Refuses nonregular and oversized selections without opening content.
    fn select(metadata: Stat) -> Result<Self, ReadFailure> {
        if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
            return Err(ReadFailure::Failed(
                "The selected entry is not a regular file; aliases require separate integration."
                    .into(),
            ));
        }
        let len = usize::try_from(metadata.st_size).map_err(|_| changed())?;
        if len > MAX_FILE_BYTES {
            return Err(too_large());
        }
        Ok(Self(metadata))
    }

    /// Identity, link count and content stamps must all agree before any byte and after the last.
    const fn matches(&self, now: &Stat) -> bool {
        let before = &self.0;
        before.st_dev == now.st_dev
            && before.st_ino == now.st_ino
            && before.st_mode == now.st_mode
            && before.st_nlink == now.st_nlink
            && before.st_uid == now.st_uid
            && before.st_gid == now.st_gid
            && before.st_size == now.st_size
            && before.st_mtime == now.st_mtime
            && before.st_mtime_nsec == now.st_mtime_nsec
            && before.st_ctime == now.st_ctime
            && before.st_ctime_nsec == now.st_ctime_nsec
    }
}

/// A successful metadata selection retains the call and its own exclusion snapshot.
struct FileRead {
    args: ReadArgs,
    selected: Selected,
    exclusions: SecretExclusions,
}

impl PreparedRead for FileRead {
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure> {
        stop.check()?;
        let selected = self.selected;
        let args = self.args;
        selected.root.recheck().map_err(identity_failure)?;
        stop.check()?;
        // A raced FIFO must not block before its opened identity is rejected.
        let fd = rustix::fs::openat(
            &selected.root.directory().0,
            &selected.name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        let mut file = File::from(fd);
        stop.check()?;
        if !selected
            .stamp
            .matches(&rustix::fs::fstat(&file).map_err(io::Error::from)?)
        {
            return Err(changed());
        }
        let canonical = file_path(&file)?;
        let relative = canonical
            .strip_prefix(selected.root.canonical_path())
            .map_err(|_| changed())?;
        let mut components = relative.components();
        let Some(Component::Normal(name)) = components.next() else {
            return Err(changed());
        };
        if components.next().is_some() {
            return Err(changed());
        }
        if excluded(name, &self.exclusions) {
            return Err(ReadFailure::Failed(EXCLUDED.into()));
        }
        selected.root.recheck().map_err(identity_failure)?;
        let bytes = acquire(&mut file, stop);
        stop.check()?;
        if !selected
            .stamp
            .matches(&rustix::fs::fstat(&file).map_err(io::Error::from)?)
        {
            return Err(changed());
        }
        selected.root.recheck().map_err(identity_failure)?;
        stop.check()?;
        crate::repository::text::render(&bytes?, args.offset(), args.limit())
            .map_err(|error| ReadFailure::Failed(error.to_string()))
    }
}

/// A preparation failure cannot become a new lookup when the intent is later durable.
struct Refused(ReadFailure);
impl PreparedRead for Refused {
    fn run(self: Box<Self>, _: &Stop) -> Result<String, ReadFailure> {
        Err(self.0)
    }
}

/// Bounded chunks retain the whole file or fail; no candidate prefix is released.
fn acquire(file: &mut File, stop: &Stop) -> Result<Vec<u8>, ReadFailure> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        stop.check()?;
        #[cfg(test)]
        CONTENT_READS.set(CONTENT_READS.get() + 1);
        let count = file.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        if bytes.len().saturating_add(count) > MAX_FILE_BYTES {
            return Err(too_large());
        }
        bytes
            .try_reserve(count)
            .map_err(|_| ReadFailure::Failed("Read storage is unavailable.".into()))?;
        bytes.extend_from_slice(&chunk[..count]);
    }
    Ok(bytes)
}

/// Applies existing name predicates to each observed spelling before content release.
fn excluded(name: &OsStr, exclusions: &SecretExclusions) -> bool {
    matches_builtin_secret_component(name.as_bytes())
        || exclusions
            .as_slice()
            .iter()
            .any(|pattern| pattern.matches_components([name.as_bytes()]))
}

/// The canonical name comes from the held opened file, never a pathname reopen.
#[cfg(target_os = "macos")]
fn file_path(file: &File) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    Ok(PathBuf::from(OsString::from_vec(
        rustix::fs::getpath(file)?.into_bytes(),
    )))
}

/// Linux supplies the same held-descriptor observation only for conformance fixtures.
#[cfg(target_os = "linux")]
fn file_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd as _;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// Fixed class-only failures retain no supplied path or unscreened native payload.
fn identity_failure(error: IdentityError) -> ReadFailure {
    match error {
        IdentityError::Io(error) => ReadFailure::Io(error),
        IdentityError::Changed => changed(),
        IdentityError::UnsupportedNativeIdentity
        | IdentityError::Unrepresentable
        | IdentityError::InvalidName
        | IdentityError::Verification(_) => ReadFailure::Failed(UNAVAILABLE.into()),
    }
}

/// The direct-child boundary does not claim nested-path or alias support.
fn unsupported_path() -> ReadFailure {
    ReadFailure::Failed(
        "Only a direct worktree file is supported by this private operation.".into(),
    )
}
/// Changed evidence never releases candidate content.
fn changed() -> ReadFailure {
    ReadFailure::Failed("The selected file or its original directory changed.".into())
}
/// The whole-file acquisition bound precedes presentation limits.
fn too_large() -> ReadFailure {
    ReadFailure::Failed("The file exceeds the 8 MiB acquisition bound.".into())
}

#[cfg(test)]
mod tests;
