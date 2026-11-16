//! The folders you trust, kept as a JSON list in the data directory. A
//! folder is a project's Git root, or the workspace outside a repository.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file the trusted folders are listed in.
const FILE: &str = "trusted-folders.json";

/// Whether `folder` is listed as trusted.
///
/// # Errors
///
/// Returns the failure to read the list, other than its absence.
pub(crate) fn trusted(data: &Path, folder: &Path) -> io::Result<bool> {
    Ok(read(data)?.iter().any(|listed| listed == folder))
}

/// Lists `folder` as trusted.
///
/// # Errors
///
/// Returns the failure to read or write the list.
pub(crate) fn trust(data: &Path, folder: &Path) -> io::Result<()> {
    let mut folders = read(data)?;
    folders.push(folder.to_owned());
    let temporary = data.join(format!(".{FILE}.tmp"));
    fs::write(&temporary, serde_json::to_vec(&folders)?)?;
    fs::rename(temporary, data.join(FILE))
}

fn read(data: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read(data.join(FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Scratch;

    #[test]
    fn a_folder_is_trusted_once_listed_and_others_stay_untrusted() {
        let data = Scratch::created("permissions");
        let (repo, other) = (Path::new("/work/repo"), Path::new("/work/other"));
        assert!(!trusted(&data, repo).unwrap());
        trust(&data, repo).unwrap();
        assert!(trusted(&data, repo).unwrap());
        assert!(!trusted(&data, other).unwrap());
        trust(&data, other).unwrap();
        assert!(trusted(&data, repo).unwrap() && trusted(&data, other).unwrap());
    }

    #[test]
    fn an_unreadable_list_is_an_error() {
        let data = Scratch::created("permissions");
        fs::write(data.join(FILE), "not json").unwrap();
        assert!(trusted(&data, Path::new("/work/repo")).is_err());
    }
}
