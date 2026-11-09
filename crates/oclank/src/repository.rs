//! The repository a session starts in, and the confined file access its
//! read tools run on. Launch discovers the repository from the working
//! directory without running Git, binds the session to the worktree root,
//! and observes the root's native context once. Outside a repository, or
//! where the native checks are unsupported, the session still starts: it
//! is bound to the working directory and offers no file tool.

use std::path::Path;
use std::sync::Arc;

use oclank_core::tools::ReadBackend;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod request;
#[cfg(target_os = "linux")]
mod text;

/// Where a session starts and what its read tools reach.
pub(crate) struct Opened {
    /// The canonical main repository, or the working directory outside one.
    pub(crate) repository: String,
    /// The canonical worktree root, or the working directory outside one.
    pub(crate) worktree: String,
    pub(crate) reads: Option<Arc<dyn ReadBackend>>,
}

impl Opened {
    /// A session bound to `cwd` that offers no file tool.
    fn without_reads(cwd: &Path) -> Self {
        let cwd = cwd.to_string_lossy().into_owned();
        Self {
            repository: cwd.clone(),
            worktree: cwd,
            reads: None,
        }
    }
}

/// The repository `cwd` lies in, with its data directory `data`.
#[cfg(target_os = "linux")]
pub(crate) fn open(cwd: &Path, data: &Path) -> Opened {
    linux::open(cwd, data).unwrap_or_else(|| Opened::without_reads(cwd))
}

/// The working directory, without file tools: this platform's native
/// checks are not implemented yet.
#[cfg(not(target_os = "linux"))]
pub(crate) fn open(cwd: &Path, _data: &Path) -> Opened {
    Opened::without_reads(cwd)
}
