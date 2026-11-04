//! Readers retain the opened inode and copy only the requested bytes.

use std::io::{self, Read};
use std::path::Path;

use super::{Inode, SimFs};

/// An inode-bound cursor that observes later writes to the same file.
struct Reading {
    fs: SimFs,
    inode: Inode,
    offset: usize,
}

/// Opens one handle; later reads never resolve the path again.
pub(super) fn open(fs: &SimFs, path: &Path) -> io::Result<Box<dyn Read + Send>> {
    let mut state = fs.state();
    state.step()?;
    Ok(Box::new(Reading {
        fs: fs.clone(),
        inode: state.inode(path)?,
        offset: 0,
    }))
}

impl Read for Reading {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut state = self.fs.state();
        state.step()?;
        let bytes = &state.inodes[self.inode].live;
        let start = self.offset.min(bytes.len());
        let count = buf.len().min(bytes.len() - start);
        buf[..count].copy_from_slice(&bytes[start..start + count]);
        self.offset += count;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Effects;
    use crate::record::sim::Fault;

    #[test]
    fn reads_keep_the_opened_inode_and_observe_its_growth() {
        let fs = SimFs::new();
        let path = Path::new("/d/file");
        fs.put(path, b"before");
        let mut reader = fs.open_read(path).unwrap();
        let mut first = [0; 2];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"be");
        fs.rename(path, Path::new("/d/moved")).unwrap();
        fs.put(path, b"replacement");
        fs.open_append(Path::new("/d/moved"))
            .unwrap()
            .write_all(b"-after")
            .unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"fore-after");
        fs.open_append(Path::new("/d/moved"))
            .unwrap()
            .truncate(1)
            .unwrap();
        assert_eq!(reader.read(&mut first).unwrap(), 0);
    }

    #[test]
    fn open_and_each_read_can_fail_without_advancing_the_cursor() {
        let fs = SimFs::new();
        let path = Path::new("/d/file");
        fs.put(path, b"bytes");
        fs.plan(0, Fault::Fail);
        assert!(fs.open_read(path).is_err());
        let mut reader = fs.open_read(path).unwrap();
        fs.plan(0, Fault::Fail);
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        let mut chunk = [0; 2];
        assert!(reader.read(&mut chunk).is_err());
        reader.read_exact(&mut chunk).unwrap();
        assert_eq!(&chunk, b"by");
        reader.read_exact(&mut chunk).unwrap();
        assert_eq!(&chunk, b"te");
    }
}
