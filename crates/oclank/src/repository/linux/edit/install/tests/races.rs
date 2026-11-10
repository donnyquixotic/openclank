//! The interleavings with other processes around the rename, driven step
//! by step: the final check is the last operation before it, so what lands
//! in the window after the check is a stated residual (D71 W1 to W3a), and
//! what the record claims is always what verification found.

use std::fs;

use oclank_core::tools::{InstallFailure, WriteCall};

use super::super::super::super::RepositoryReads;
use super::super::super::super::tests::{repository, stop};
use super::super::super::tests::{edit, not_read_message, policy, read, restrictions, write};
use super::super::walk;
use super::{install_failure, prepared_failure, temporaries};

/// Stages `call`'s change in its parent through the final check, lets
/// `race` act on the worktree and the staged temporary's name, then renames
/// and finishes it, as install does.
fn raced(
    reads: &RepositoryReads,
    call: &WriteCall,
    race: impl FnOnce(&str),
) -> Result<String, InstallFailure> {
    let prepared = reads
        .prepare_edit(call, &restrictions(policy()), &stop())
        .result
        .unwrap();
    let stop = stop();
    let parents = &prepared.names[..prepared.names.len() - 1];
    let parent = walk(reads, parents, stop.deadline(), stop.cancel())
        .unwrap()
        .unwrap();
    let (temporary, filled) = prepared.stage(&parent, &[], &stop)?;
    race(&temporary.name().to_string_lossy());
    prepared.rename(&parent, &temporary, filled, &[])?;
    prepared.finish(std::slice::from_ref(&parent), &temporary, filled, &[])
}

const CHANGED_DURING: &str = "was changed by another process while the edit was being installed and may not hold the edit; read it again.";

#[test]
fn an_atomic_save_in_the_last_window_is_replaced_as_stated() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let result = raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("editor.tmp"), b"editor\n").unwrap();
        fs::rename(work.join("editor.tmp"), work.join("a.txt")).unwrap();
    });
    // W1: the save lands between the final check and the rename.
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"after\n");
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn an_in_place_write_in_the_last_window_is_reported() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("a.txt"), b"in place, longer\n").unwrap();
    }));
    assert!(
        matches!(
            failure,
            InstallFailure::Io {
                installed: true,
                ..
            }
        ),
        "{failure:?}"
    );
    assert!(
        failure
            .to_string()
            .contains("another process wrote to the previous version")
    );
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"after\n");
    assert_eq!(
        prepared_failure(&reads, &edit("a.txt", "after", "x")),
        not_read_message("a.txt"),
        "the observation is retired"
    );
}

#[test]
fn an_object_substituted_at_the_temporary_name_is_reported_and_left() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |name| {
        fs::write(work.join("foreign"), b"foreign\n").unwrap();
        fs::rename(work.join("foreign"), work.join(name)).unwrap();
    }));
    // W3a: the substituted object is what the rename installed.
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(failure.to_string().ends_with(CHANGED_DURING), "{failure}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"foreign\n");
}

#[test]
fn cleanup_never_removes_an_entry_the_engine_did_not_write() {
    let Some((scratch, reads)) = repository(&[]) else {
        return;
    };
    let work = scratch.join("work");
    let failure = install_failure(raced(&reads, &write("new.txt", "mine"), |name| {
        fs::write(work.join("foreign"), b"foreign\n").unwrap();
        fs::rename(work.join("foreign"), work.join(name)).unwrap();
        fs::write(work.join("new.txt"), b"racer").unwrap();
    }));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure
            .to_string()
            .contains("An entry the engine did not write is at"),
        "{failure}"
    );
    assert_eq!(fs::read(work.join("new.txt")).unwrap(), b"racer");
    let left = temporaries(&work);
    assert_eq!(left.len(), 1);
    assert_eq!(fs::read(work.join(&left[0])).unwrap(), b"foreign\n");
}

#[test]
fn a_parent_moved_out_in_the_last_window_claims_nothing() {
    let Some((scratch, reads)) = repository(&[("src/a.txt", b"before\n")]) else {
        return;
    };
    let (work, moved) = (scratch.join("work"), scratch.join("moved"));
    read(&reads, "src/a.txt");
    let failure = install_failure(raced(&reads, &edit("src/a.txt", "before", "after"), |_| {
        fs::rename(work.join("src"), &moved).unwrap();
    }));
    // W2: the rename lands where the directory went, and nothing is claimed.
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(failure.to_string().ends_with(CHANGED_DURING), "{failure}");
    assert_eq!(fs::read(moved.join("a.txt")).unwrap(), b"after\n");
}

#[test]
fn a_parent_moved_before_a_directory_is_created_keeps_nothing() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    let (work, moved) = (scratch.join("work"), scratch.join("moved"));
    let prepared = reads
        .prepare_edit(
            &write("src/new/file.txt", "x"),
            &restrictions(policy()),
            &stop(),
        )
        .result
        .unwrap();
    let stop = stop();
    let parent = walk(&reads, &prepared.names[..1], stop.deadline(), stop.cancel())
        .unwrap()
        .unwrap();
    fs::rename(work.join("src"), &moved).unwrap();
    let mut created = Vec::new();
    let Err(failure) = prepared.make_directory(&parent, 2, &mut created, &stop) else {
        panic!("a directory was made in a parent outside the worktree");
    };
    assert!(
        failure
            .to_string()
            .contains("changed during the install; nothing was written"),
        "{failure}"
    );
    assert!(!moved.join("new").exists());
    assert_eq!(created, Vec::<String>::new());
}

#[test]
fn a_substituted_object_with_the_intended_bytes_is_still_not_the_edit() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |name| {
        fs::write(work.join("same"), b"after\n").unwrap();
        fs::rename(work.join("same"), work.join(name)).unwrap();
    }));
    assert!(failure.to_string().ends_with(CHANGED_DURING), "{failure}");
}

#[test]
fn a_mode_change_to_the_staged_file_is_not_the_edit() {
    use std::os::unix::fs::PermissionsExt;

    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |name| {
        let staged = work.join(name);
        let mode = fs::metadata(&staged).unwrap().permissions().mode();
        fs::set_permissions(&staged, fs::Permissions::from_mode(mode | 0o100)).unwrap();
    }));
    assert!(failure.to_string().ends_with(CHANGED_DURING), "{failure}");
}

/// The rename error settlement, driven with a reported error and each
/// state it is settled by.
mod settled {
    use std::io;

    use super::*;

    fn staged(
        reads: &RepositoryReads,
        call: &WriteCall,
        then: impl FnOnce(
            &crate::filesystem::identity::context::descendants::ContextDirectory<'_>,
            &crate::filesystem::identity::context::descendants::write::Temporary,
        ),
    ) -> Result<(), InstallFailure> {
        let prepared = reads
            .prepare_edit(call, &restrictions(policy()), &stop())
            .result
            .unwrap();
        let stop = stop();
        let parents = &prepared.names[..prepared.names.len() - 1];
        let parent = walk(reads, parents, stop.deadline(), stop.cancel())
            .unwrap()
            .unwrap();
        let (temporary, filled) = prepared.stage(&parent, &[], &stop)?;
        then(&parent, &temporary);
        let reported = io::Error::other("reported after the fact");
        prepared.settle(&parent, &temporary, filled, &reported, &[])
    }

    #[test]
    fn a_rename_that_happened_is_installed() {
        let Some((_scratch, reads)) = repository(&[]) else {
            return;
        };
        let result = staged(&reads, &write("new.txt", "x"), |parent, temporary| {
            parent
                .install_new(temporary, std::ffi::OsStr::new("new.txt"))
                .unwrap();
        });
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn a_rename_that_did_not_happen_writes_nothing_and_cleans_up() {
        let Some((scratch, reads)) = repository(&[]) else {
            return;
        };
        let failure = staged(&reads, &write("new.txt", "x"), |_, _| {}).unwrap_err();
        assert!(
            matches!(
                failure,
                InstallFailure::Io {
                    installed: false,
                    ..
                }
            ),
            "{failure:?}"
        );
        assert!(
            failure.to_string().ends_with("nothing was written."),
            "{failure}"
        );
        assert_eq!(temporaries(&scratch.join("work")), Vec::<String>::new());
    }

    #[test]
    fn anything_else_is_uncertain_and_touched_by_nothing() {
        let Some((scratch, reads)) = repository(&[]) else {
            return;
        };
        let work = scratch.join("work");
        let failure = staged(&reads, &write("new.txt", "x"), |_, temporary| {
            // Another object where the edit would be, and the engine's
            // temporary still at its name.
            fs::write(work.join("new.txt"), b"other").unwrap();
            let _ = temporary;
        })
        .unwrap_err();
        assert!(failure.to_string().ends_with(CHANGED_DURING), "{failure}");
        assert_eq!(fs::read(work.join("new.txt")).unwrap(), b"other");
        assert_eq!(temporaries(&work).len(), 1, "nothing is removed");
    }
}
