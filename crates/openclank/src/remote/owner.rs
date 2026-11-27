//! Which session on this computer has remote on: the one whose mark is in
//! `remote/owner` in the data folder. Turning remote on writes this
//! session's; one whose connection drops while another's mark is there has
//! been taken over.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file, in the data folder.
const FILE: &str = "remote/owner";

/// This session's claim on remote.
#[derive(Debug)]
pub(crate) struct Owner {
    path: PathBuf,
    mark: String,
}

impl Owner {
    /// Claims remote for this session in the data folder `dir`.
    ///
    /// # Errors
    ///
    /// Returns why the claim couldn't be made or written.
    pub(crate) fn claim(dir: &Path) -> io::Result<Self> {
        let mut bits = [0; 16];
        getrandom::fill(&mut bits).map_err(io::Error::other)?;
        let mark = bits.iter().fold(String::new(), |mut mark, byte| {
            // Writing to a `String` cannot fail.
            let _ = write!(mark, "{byte:02x}");
            mark
        });
        let path = dir.join(FILE);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &mark)?;
        Ok(Self { path, mark })
    }

    /// Whether another session has claimed remote since; a claim that can't
    /// be read is taken as another's.
    pub(crate) fn moved(&self) -> bool {
        fs::read_to_string(&self.path).map_or(true, |mark| mark != self.mark)
    }
}
