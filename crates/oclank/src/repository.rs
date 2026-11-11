//! The repository a session starts in, and the confined file access its
//! file tools run on. Launch discovers the repository from the working
//! directory without running Git, binds the session to the worktree root,
//! and observes the root's native context once. Outside a repository, or
//! where the native checks are unsupported, the session still starts: it
//! is bound to the working directory and offers no file tool.

use std::path::Path;
use std::sync::Arc;

use oclank_core::tools::{ReadBackend, WriteBackend};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod request;
#[expect(
    dead_code,
    reason = "Fresh startup will consume the selected source scope"
)]
mod scope;
#[cfg(target_os = "linux")]
mod text;

/// Where a session starts and what its file tools reach.
pub(crate) struct Opened {
    /// The canonical main repository, or the working directory outside one.
    pub(crate) repository: String,
    /// The canonical worktree root, or the working directory outside one.
    pub(crate) worktree: String,
    pub(crate) reads: Option<Arc<dyn ReadBackend>>,
    pub(crate) writes: Option<Arc<dyn WriteBackend>>,
}

impl Opened {
    /// A session bound to `cwd` that offers no file tool.
    fn without_file_tools(cwd: &Path) -> Self {
        let cwd = cwd.to_string_lossy().into_owned();
        Self {
            repository: cwd.clone(),
            worktree: cwd,
            reads: None,
            writes: None,
        }
    }
}

/// The repository `cwd` lies in, with its data directory `data`.
#[cfg(target_os = "linux")]
pub(crate) fn open(cwd: &Path, data: &Path) -> Opened {
    linux::open(cwd, data).unwrap_or_else(|| Opened::without_file_tools(cwd))
}

/// The working directory, without file tools: this platform's native
/// checks are not implemented yet.
#[cfg(not(target_os = "linux"))]
pub(crate) fn open(cwd: &Path, _data: &Path) -> Opened {
    Opened::without_file_tools(cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_file_access_supplies_neither_backend() {
        let opened = Opened::without_file_tools(Path::new("work"));
        assert!(opened.reads.is_none());
        assert!(opened.writes.is_none());
    }
}
