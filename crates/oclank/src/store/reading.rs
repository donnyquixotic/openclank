//! Regular, no-follow payload handles; content limits belong to the reader.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Opens one handle; later reads never resolve the path again.
pub(super) fn open(path: &Path) -> io::Result<File> {
    let file = open_handle(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload is not a regular file",
        ));
    }
    Ok(file)
}

/// Refuses final links and opens FIFOs without waiting for a writer.
#[cfg(unix)]
fn open_handle(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Opens reparse points and directories themselves for handle validation.
#[cfg(windows)]
fn open_handle(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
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
