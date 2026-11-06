use std::fs;
use std::io::{self, Cursor};
use std::os::unix::fs::PermissionsExt as _;

use super::*;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::regular::tests::{root, selected};
use crate::filesystem::identity::context::tests::{Fixture, deadline};

#[test]
fn complete_content_preserves_every_raw_byte_hash_and_exact_consumer_bound() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let kernel = Procfs::open().unwrap();
    let large = vec![b'x'; 16_385];
    for bytes in [b"".as_slice(), b"first\nsecond\0\xff\n", large.as_slice()] {
        let name = std::ffi::OsStr::new("file");
        fs::write(directory.native().canonical_path().join(name), bytes).unwrap();
        let file = selected(directory.select_regular(name, deadline(), &cancel).unwrap()).unwrap();
        for _ in 0..2 {
            let acquired = file
                .acquire_complete(&kernel, bytes.len(), deadline(), &cancel)
                .unwrap();
            assert_eq!(acquired.bytes(), bytes);
            assert_eq!(acquired.hash(), &ContentHash::of(bytes));
        }
        if !bytes.is_empty() {
            assert!(matches!(
                file.acquire_complete(&kernel, bytes.len() - 1, deadline(), &cancel),
                Err(ContentError::TooLarge)
            ));
        }
    }
}

#[test]
fn complete_content_discards_the_hash_candidate_when_original_state_changes_before_release() {
    for change in 0..5 {
        let fixture = Fixture::new("repo", "repo").unwrap();
        let Some(root) = root(&fixture).unwrap() else {
            return;
        };
        let cancel = CancellationToken::new();
        let directory = root.directory(deadline(), &cancel).unwrap();
        let path = directory.native().canonical_path().join("file");
        fs::write(&path, b"original").unwrap();
        let file = selected(
            directory
                .select_regular(std::ffi::OsStr::new("file"), deadline(), &cancel)
                .unwrap(),
        )
        .unwrap();
        let result = file.acquire_complete_hashed_by(
            &Procfs::open().unwrap(),
            8,
            deadline(),
            &cancel,
            |bytes| {
                let hash = ContentHash::of(bytes);
                match change {
                    0 => fs::write(&path, b"changed!").unwrap(),
                    1 => {
                        fs::rename(&path, path.with_file_name("old")).unwrap();
                        fs::write(&path, b"original").unwrap();
                    }
                    2 => fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap(),
                    3 => {
                        fs::rename(
                            fixture.scratch.join("data"),
                            fixture.scratch.join("old-data"),
                        )
                        .unwrap();
                        fs::create_dir(fixture.scratch.join("data")).unwrap();
                    }
                    4 => cancel.cancel(),
                    _ => unreachable!(),
                }
                hash
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn complete_content_requires_exact_length_and_eof_without_accepting_a_prefix() {
    let cancel = CancellationToken::new();
    for (input, length, expected) in [
        (b"".as_slice(), 0, true),
        (b"x", 0, false),
        (b"abc", 3, true),
        (b"ab", 3, false),
        (b"abcd", 3, false),
    ] {
        let mut bytes = vec![0; length];
        assert_eq!(
            read_complete(&mut Cursor::new(input), &mut bytes, deadline(), &cancel).unwrap(),
            expected
        );
        if expected {
            assert_eq!(bytes, input);
        }
    }
    let mut reader = Chunks {
        bytes: Cursor::new(b"complete".as_slice()),
        calls: 0,
        cancel: None,
        error_after: None,
    };
    let mut bytes = [0; 8];
    assert!(read_complete(&mut reader, &mut bytes, deadline(), &cancel).unwrap());
    assert_eq!(&bytes, b"complete");
    assert_eq!(reader.calls, 9);
}

struct Chunks<'a> {
    bytes: Cursor<&'a [u8]>,
    calls: usize,
    cancel: Option<&'a CancellationToken>,
    error_after: Option<usize>,
}

impl Read for Chunks<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.error_after == Some(self.calls) {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        self.calls += 1;
        if let Some(cancel) = self.cancel {
            cancel.cancel();
        }
        self.bytes.read(&mut bytes[..1])
    }
}

#[test]
fn complete_content_checks_cancellation_between_reads_and_at_the_eof_boundary() {
    for length in [0, 4] {
        let cancel = CancellationToken::new();
        let mut reader = Chunks {
            bytes: Cursor::new(b"more".as_slice()),
            calls: 0,
            cancel: Some(&cancel),
            error_after: None,
        };
        assert!(matches!(
            read_complete(&mut reader, &mut vec![0; length], deadline(), &cancel),
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
        assert_eq!(reader.calls, 1);
    }
    let cancel = CancellationToken::new();
    let mut reader = Chunks {
        bytes: Cursor::new(b"more".as_slice()),
        calls: 0,
        cancel: None,
        error_after: None,
    };
    assert!(matches!(
        read_complete(&mut reader, &mut [0; 4], Instant::now(), &cancel),
        Err(SelectionError::Context(ContextError::TimedOut))
    ));
    assert_eq!(reader.calls, 0);
    cancel.cancel();
    assert!(matches!(
        read_complete(&mut reader, &mut [0; 4], deadline(), &cancel),
        Err(SelectionError::Context(ContextError::Cancelled))
    ));
    assert_eq!(reader.calls, 0);
}

#[test]
fn complete_content_preserves_native_errors_even_after_some_bytes_or_at_eof() {
    for fail_after in [0, 2, 4] {
        let mut reader = Chunks {
            bytes: Cursor::new(b"body".as_slice()),
            calls: 0,
            cancel: None,
            error_after: Some(fail_after),
        };
        let error = read_complete(
            &mut reader,
            &mut [0; 4],
            deadline(),
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert!(
            matches!(error, SelectionError::Io(error) if error.raw_os_error() == Some(libc::EIO))
        );
        assert_eq!(reader.calls, fail_after);
    }
}
