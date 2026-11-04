//! Regular, no-follow payload handles; content limits belong to the reader.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::filesystem::Directory;

/// Opens one handle; later reads never resolve the path again.
pub(super) fn open(path: &Path) -> io::Result<File> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "payload has no file name"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Directory::open(parent)?.open_regular(Path::new(name))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::{Read, Write};

    use super::*;
    use crate::fixture::Scratch;
    use crate::store::FileSystem;
    use oclank_core::record::Effects;

    #[test]
    fn readers_use_the_opened_file_and_observe_growth() {
        let dir = Scratch::created("payload-reader");
        let path = dir.join("file");
        fs::write(&path, b"before").unwrap();
        let mut reader = FileSystem.open_read(&path).unwrap();
        let mut first = [0; 2];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"be");
        let moved = dir.join("moved");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"replacement").unwrap();
        OpenOptions::new()
            .append(true)
            .open(&moved)
            .unwrap()
            .write_all(b"-after")
            .unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"fore-after");
        File::options()
            .write(true)
            .open(&moved)
            .unwrap()
            .set_len(1)
            .unwrap();
        assert_eq!(reader.read(&mut first).unwrap(), 0);
        assert!(FileSystem.open_read(&dir).is_err());
        assert!(FileSystem.open_read(&dir.join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_and_a_fifo_without_a_writer_are_refused() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let dir = Scratch::created("payload-reader-special");
        let path = dir.join("target");
        fs::write(&path, b"text").unwrap();
        symlink(&path, dir.join("linked")).unwrap();
        symlink(dir.join("missing"), dir.join("dangling")).unwrap();
        for name in ["linked", "dangling"] {
            assert!(FileSystem.open_read(&dir.join(name)).is_err());
        }
        let fifo = dir.join("fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(FileSystem.open_read(&fifo).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn links_are_refused_where_the_platform_allows_creating_them() {
        const PRIVILEGE_NOT_HELD: i32 = 1314;

        let dir = Scratch::created("payload-reader-link");
        let target = dir.join("target");
        fs::write(&target, b"text").unwrap();
        let linked = dir.join("linked");
        match std::os::windows::fs::symlink_file(&target, &linked) {
            Ok(()) => assert!(FileSystem.open_read(&linked).is_err()),
            Err(error) => assert_eq!(error.raw_os_error(), Some(PRIVILEGE_NOT_HELD)),
        }
    }
}
