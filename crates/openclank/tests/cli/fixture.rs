//! CLI fixtures own their temporary paths outside the checkout and home.

use std::ffi::OsStr;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use openclank_core::record::SessionId;

pub(super) struct Scratch(PathBuf);

impl Scratch {
    fn named(label: &str) -> Self {
        let parent = std::env::var_os("OPENCLANK_TEST_TMPDIR")
            .map_or_else(std::env::temp_dir, PathBuf::from);
        Self(parent.join(format!("openclank-cli-{label}-{}", SessionId::generate())))
    }
}
impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
impl AsRef<OsStr> for Scratch {
    fn as_ref(&self) -> &OsStr {
        self.0.as_os_str()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    static WORKTREE: Scratch = {
        let root = Scratch::named("worktree");
        fs::create_dir(&root).unwrap();
        root
    };
}

pub(super) fn worktree() -> PathBuf {
    WORKTREE.with(|root| root.to_path_buf())
}
pub(super) fn data_dir(label: &str) -> Scratch {
    Scratch::named(label)
}
