use std::cell::Cell;
use std::fs::{self, FileTimes};
use std::io::{Cursor, Write};
use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;
use crate::fixture::Scratch;

#[cfg(target_os = "linux")]
mod frame;

fn root(fixture: &Scratch) -> Result<Arc<DirectoryIdentity>, ProjectSourceError> {
    fs::create_dir(fixture.join("worktree"))?;
    symlink("worktree", fixture.join("alias"))?;
    Ok(DirectoryIdentity::open(&fixture.join("alias"))?)
}

fn payload(fixture: &Scratch, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(fixture.join("worktree/.oclank"))?;
    fs::write(fixture.join("worktree/.oclank/config.toml"), bytes)
}

fn mutate(fixture: &Scratch, kind: &str) -> io::Result<()> {
    let path = fixture.join("worktree/.oclank/config.toml");
    match kind {
        "bytes" => fs::write(path, b"a = 2\n"),
        "name" => {
            fs::rename(&path, path.with_file_name("old"))?;
            fs::write(path, b"a = 1\n")
        }
        "gone" => fs::remove_file(path),
        "link" => {
            fs::rename(&path, path.with_file_name("old"))?;
            symlink("old", path)
        }
        "parent" => {
            fs::rename(
                fixture.join("worktree/.oclank"),
                fixture.join("worktree/old"),
            )?;
            payload(fixture, b"a = 1\n")
        }
        "root" => {
            fs::rename(fixture.join("worktree"), fixture.join("old-worktree"))?;
            payload(fixture, b"a = 1\n")
        }
        "alias" => {
            fs::remove_file(fixture.join("alias"))?;
            fs::create_dir(fixture.join("alias"))
        }
        _ => Err(io::Error::other("unknown fixture mutation")),
    }
}

#[test]
fn project_source_snapshot_accepts_ordinary_modes_and_multiple_links_without_trusted_protection() {
    let fixture = Scratch::created("project-source-profile");
    let worktree = root(&fixture).unwrap();
    payload(&fixture, b"a = 1\n").unwrap();
    fs::set_permissions(
        fixture.join("worktree/.oclank"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let path = fixture.join("worktree/.oclank/config.toml");
    fs::hard_link(&path, fixture.join("outside-alias")).unwrap();
    for mode in [0o644, 0o444, 0o666] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let mut selected = ProjectSource::open(&worktree).unwrap();
        assert_eq!(selected.bytes(), Some(b"a = 1\n".as_slice()));
        selected.recheck().unwrap();
        let Observation::Present { file, .. } = &mut selected.0 else {
            panic!("expected file");
        };
        assert!(file.write_all(b"changed").is_err());
    }
    assert_eq!(fs::read(path).unwrap(), b"a = 1\n");
}

#[test]
fn project_source_snapshot_bounds_complete_raw_bytes_independently_of_policy_or_utf8() {
    let fixture = Scratch::created("project-source-bound");
    let worktree = root(&fixture).unwrap();
    assert_eq!(MAX_SOURCE_BYTES, 1_048_576);
    for length in [0, 1_048_576, 1_048_577] {
        let bytes = vec![0xff; length];
        payload(&fixture, &bytes).unwrap();
        let result = ProjectSource::open(&worktree);
        if length > MAX_SOURCE_BYTES {
            assert!(matches!(result, Err(ProjectSourceError::TooLarge)));
        } else {
            let mut selected = result.unwrap();
            assert_eq!(selected.bytes(), Some(bytes.as_slice()));
            selected.recheck().unwrap();
        }
    }
    let mut reader = Cursor::new(vec![b'x'; MAX_SOURCE_BYTES + 20]);
    reader.set_position(MAX_SOURCE_BYTES as u64);
    assert!(matches!(
        read_bytes(&mut reader),
        Err(ProjectSourceError::TooLarge)
    ));
    assert_eq!(reader.position(), MAX_SOURCE_BYTES as u64 + 1);
}

#[test]
fn project_source_snapshot_keeps_each_original_missing_component_until_a_new_transaction() {
    for directory in [false, true] {
        for kind in ["file", "directory", "link", "dangling"] {
            let fixture = Scratch::created("project-source-absence");
            let worktree = root(&fixture).unwrap();
            if directory {
                fs::create_dir(fixture.join("worktree/.oclank")).unwrap();
            }
            let mut selected = ProjectSource::open(&worktree).unwrap();
            assert_eq!(selected.bytes(), None);
            selected.recheck().unwrap();
            let path = fixture.join(if directory {
                "worktree/.oclank/config.toml"
            } else {
                "worktree/.oclank"
            });
            match kind {
                "file" => fs::write(path, b"").unwrap(),
                "directory" => fs::create_dir(path).unwrap(),
                "link" => symlink(".", path).unwrap(),
                _ => symlink("missing", path).unwrap(),
            }
            assert!(
                matches!(selected.recheck(), Err(ProjectSourceError::Changed)),
                "{directory} {kind}"
            );
            assert_eq!(selected.bytes(), None);
        }
    }
    let fixture = Scratch::created("project-source-fresh-transaction");
    let worktree = root(&fixture).unwrap();
    let mut absent = ProjectSource::open(&worktree).unwrap();
    payload(&fixture, b"a = 1\n").unwrap();
    assert!(absent.recheck().is_err());
    let mut fresh = ProjectSource::open(&worktree).unwrap();
    assert_eq!(fresh.bytes(), Some(b"a = 1\n".as_slice()));
    fresh.recheck().unwrap();
}

#[test]
fn project_source_snapshot_rejects_wrong_kinds_and_final_or_intermediate_symlinks() {
    for directory in [false, true] {
        for kind in ["wrong-kind", "link", "dangling", "outside-link", "fifo"] {
            let fixture = Scratch::created("project-source-confined");
            let worktree = root(&fixture).unwrap();
            fs::create_dir(fixture.join("outside")).unwrap();
            fs::write(fixture.join("outside/config.toml"), b"outside").unwrap();
            if !directory {
                fs::create_dir(fixture.join("worktree/.oclank")).unwrap();
            }
            let path = fixture.join(if directory {
                "worktree/.oclank"
            } else {
                "worktree/.oclank/config.toml"
            });
            match kind {
                "wrong-kind" => {
                    if directory {
                        fs::write(&path, b"").unwrap();
                    } else {
                        fs::create_dir(&path).unwrap();
                    }
                }
                "link" => symlink(".", &path).unwrap(),
                "dangling" => symlink("missing", &path).unwrap(),
                "outside-link" => symlink(
                    fixture.join(if directory {
                        "outside"
                    } else {
                        "outside/config.toml"
                    }),
                    &path,
                )
                .unwrap(),
                _ => {
                    assert!(
                        std::process::Command::new("mkfifo")
                            .arg(&path)
                            .status()
                            .unwrap()
                            .success()
                    );
                }
            }
            assert!(
                matches!(
                    ProjectSource::open(&worktree),
                    Err(ProjectSourceError::WrongKindOrSymlink)
                ),
                "{directory} {kind}"
            );
        }
    }
}

#[test]
fn project_source_snapshot_keeps_original_file_bytes_names_and_worktree_anchors() {
    for kind in ["bytes", "name", "gone", "link", "parent", "root", "alias"] {
        let fixture = Scratch::created("project-source-original");
        let worktree = root(&fixture).unwrap();
        payload(&fixture, b"a = 1\n").unwrap();
        let mut selected = ProjectSource::open(&worktree).unwrap();
        let path = fixture.join("worktree/.oclank/config.toml");
        let metadata = fs::metadata(&path).unwrap();
        mutate(&fixture, kind).unwrap();
        if kind == "bytes" {
            File::open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(metadata.modified().unwrap()))
                .unwrap();
        }
        assert!(selected.recheck().is_err(), "{kind}");
        assert_eq!(selected.bytes(), Some(b"a = 1\n".as_slice()));
    }
}

#[test]
fn project_source_snapshot_checks_file_and_parent_proofs_around_reads_with_native_error_priority() {
    for kind in ["name", "gone", "link", "parent", "root", "alias"] {
        for before in [false, true] {
            let fixture = Scratch::created("project-source-read-guards");
            let worktree = root(&fixture).unwrap();
            payload(&fixture, b"a = 1\n").unwrap();
            let selected = ProjectSource::open(&worktree).unwrap();
            let Observation::Present { parent, file, .. } = &selected.0 else {
                panic!("expected file");
            };
            if before {
                mutate(&fixture, kind).unwrap();
            }
            let called = Cell::new(false);
            let result = read_checked(parent, file, |_| {
                called.set(true);
                if !before {
                    mutate(&fixture, kind).unwrap();
                }
                Ok(b"a = 1\n".to_vec())
            });
            assert!(result.is_err(), "{kind} {before}");
            assert_eq!(called.get(), !before);
        }
    }
    let fixture = Scratch::created("project-source-native-read-error");
    let worktree = root(&fixture).unwrap();
    payload(&fixture, b"a = 1\n").unwrap();
    let selected = ProjectSource::open(&worktree).unwrap();
    let Observation::Present { parent, file, .. } = &selected.0 else {
        panic!("expected file");
    };
    let result = read_checked(parent, file, |_| {
        mutate(&fixture, "root").unwrap();
        Err(io::Error::from_raw_os_error(13).into())
    });
    assert!(
        matches!(result, Err(ProjectSourceError::Io(error)) if error.raw_os_error() == Some(13))
    );
}

#[test]
fn project_source_snapshot_checks_each_absent_parent_around_lookup_with_native_error_priority() {
    for directory in [false, true] {
        for before in [false, true] {
            let fixture = Scratch::created("project-source-absence-guards");
            let worktree = root(&fixture).unwrap();
            if directory {
                fs::create_dir(fixture.join("worktree/.oclank")).unwrap();
            }
            let selected = ProjectSource::open(&worktree).unwrap();
            let Observation::Absent { parent, .. } = &selected.0 else {
                panic!("expected absence");
            };
            if before {
                mutate(&fixture, "alias").unwrap();
            }
            let called = Cell::new(false);
            let result = check_absent(parent, || {
                called.set(true);
                if !before {
                    mutate(&fixture, "alias").unwrap();
                }
                Err(io::Error::from(io::ErrorKind::NotFound))
            });
            assert!(result.is_err());
            assert_eq!(called.get(), !before);
        }
    }
    let fixture = Scratch::created("project-source-absence-native-error");
    let worktree = root(&fixture).unwrap();
    let selected = ProjectSource::open(&worktree).unwrap();
    let Observation::Absent { parent, .. } = &selected.0 else {
        panic!("expected absence");
    };
    let result = check_absent(parent, || {
        mutate(&fixture, "alias").unwrap();
        Err(io::Error::from_raw_os_error(13))
    });
    assert!(
        matches!(result, Err(ProjectSourceError::Io(error)) if error.raw_os_error() == Some(13))
    );
}
