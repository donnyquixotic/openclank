use super::*;

#[cfg(not(unix))]
#[test]
fn unavailable_mode_support_never_guesses_a_file_mode() {
    assert!(matches!(
        RecoveryInspector.inspect("C:\\work", "file"),
        Inspected::Unavailable(_)
    ));
}

#[cfg(unix)]
mod native {
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use oclank_core::record::{ContentHash, Mode};
    use oclank_core::tools::MAX_EDIT_BYTES;

    use super::*;
    use crate::fixture::Scratch;

    fn fixture() -> (Scratch, PathBuf) {
        let scratch = Scratch::created("recovery-inspection");
        let work = fs::canonicalize(&scratch).unwrap().join("work");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("file"), b"before").unwrap();
        (scratch, work)
    }

    fn inspect(work: &Path, path: &str) -> Inspected {
        RecoveryInspector.inspect(work.to_str().unwrap(), path)
    }

    #[test]
    fn complete_contents_and_owner_execute_bit_define_the_observation() {
        let (_scratch, work) = fixture();
        for (bits, mode) in [
            (0o644, Mode::Regular),
            (0o655, Mode::Regular),
            (0o755, Mode::Executable),
        ] {
            fs::set_permissions(work.join("file"), fs::Permissions::from_mode(bits)).unwrap();
            assert_eq!(
                inspect(&work, "file"),
                Inspected::File {
                    hash: ContentHash::of(b"before"),
                    mode,
                }
            );
        }
    }

    #[test]
    fn absence_is_reported_only_beneath_an_established_worktree() {
        let (_scratch, work) = fixture();
        for path in ["missing", "missing/child"] {
            assert_eq!(inspect(&work, path), Inspected::Absent);
        }
        for path in ["", ".", "../file", work.join("file").to_str().unwrap()] {
            assert!(matches!(inspect(&work, path), Inspected::Unavailable(_)));
        }
        for root in [
            work.join("missing"),
            work.join("file"),
            PathBuf::from("relative"),
        ] {
            assert!(matches!(inspect(&root, "file"), Inspected::Unavailable(_)));
        }
    }

    #[test]
    fn links_directories_and_fifos_are_not_read() {
        let (_scratch, work) = fixture();
        fs::create_dir(work.join("directory")).unwrap();
        symlink("file", work.join("link")).unwrap();
        symlink("missing", work.join("dangling")).unwrap();
        symlink(&work, work.join("inside")).unwrap();
        symlink(work.parent().unwrap(), work.join("outside")).unwrap();
        nix::unistd::mkfifo(&work.join("fifo"), nix::sys::stat::Mode::S_IRUSR).unwrap();
        for path in [
            "link",
            "dangling",
            "inside/file",
            "outside/work/file",
            "directory",
            "fifo",
        ] {
            assert!(
                unix::acquire(&work, Path::new(path), |_| panic!("not a regular target")).is_err()
            );
            assert!(matches!(inspect(&work, path), Inspected::Unavailable(_)));
        }
        let alias = work.with_file_name("alias");
        symlink(&work, &alias).unwrap();
        assert!(matches!(inspect(&alias, "file"), Inspected::Unavailable(_)));
    }

    #[test]
    fn incomplete_failed_or_changed_acquisition_never_returns_a_hash() {
        for fault in 0..5 {
            let (_scratch, work) = fixture();
            let found = unix::acquire(&work, Path::new("file"), |mut file| {
                match fault {
                    0 => return Err(std::io::ErrorKind::PermissionDenied.into()),
                    1 => return Ok(b"prefix"[..2].to_vec()),
                    2 => fs::write(work.join("file"), b"change")?,
                    3 => {
                        fs::rename(work.join("file"), work.join("old"))?;
                        fs::write(work.join("file"), b"before")?;
                    }
                    4 => {
                        fs::rename(&work, work.with_file_name("moved"))?;
                        fs::create_dir(&work)?;
                        fs::write(work.join("file"), b"before")?;
                    }
                    _ => unreachable!(),
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                Ok(bytes)
            });
            assert!(found.is_err(), "fault {fault}: {found:?}");
        }
    }

    #[test]
    fn oversized_files_are_unavailable_without_hashing_a_prefix() {
        let (_scratch, work) = fixture();
        fs::File::options()
            .write(true)
            .open(work.join("file"))
            .unwrap()
            .set_len(MAX_EDIT_BYTES + 1)
            .unwrap();
        assert!(unix::acquire(&work, Path::new("file"), |_| panic!("oversized target")).is_err());
        assert!(matches!(inspect(&work, "file"), Inspected::Unavailable(_)));
    }
}
