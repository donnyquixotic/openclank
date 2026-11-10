//! The interleavings between staging a change and renaming it into place,
//! driven step by step.

use std::fs;

use oclank_core::tools::{InstallFailure, WriteCall};

use super::super::super::super::RepositoryReads;
use super::super::super::super::tests::{repository, stop};
use super::super::super::tests::{edit, policy, read, restrictions, write};
use super::super::walk;
use super::{install_failure, temporaries};

/// Stages `call`'s change in its parent, lets `race` act on the worktree
/// and the staged temporary's name, then swaps and finishes it, as install
/// does between its final check and its rename.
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
    let temporary = prepared.stage(&parent, &[], &stop)?;
    race(&temporary.name().to_string_lossy());
    prepared.swap(&parent, &temporary, &[])?;
    prepared.finish(std::slice::from_ref(&parent), &[])
}

#[test]
fn a_competing_save_before_the_rename_is_kept() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("editor.tmp"), b"editor\n").unwrap();
        fs::rename(work.join("editor.tmp"), work.join("a.txt")).unwrap();
    }));
    assert!(matches!(failure, InstallFailure::Stale(_)), "{failure:?}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"editor\n");
    assert_eq!(temporaries(&work), Vec::<String>::new());
}

#[test]
fn an_object_substituted_at_the_temporary_name_is_never_installed() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let substitute = |name: &str| {
        fs::write(work.join("foreign"), b"foreign\n").unwrap();
        fs::rename(work.join("foreign"), work.join(name)).unwrap();
    };
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), substitute));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure
            .to_string()
            .starts_with("An entry appeared at the engine's temporary name")
    );
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"before\n");
    let left = temporaries(&work);
    assert_eq!(left.len(), 1, "the foreign entry is left where it appeared");
    assert_eq!(fs::read(work.join(&left[0])).unwrap(), b"foreign\n");
    fs::remove_file(work.join(&left[0])).unwrap();
    let failure = install_failure(raced(&reads, &write("new.txt", "mine"), substitute));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(!work.join("new.txt").exists(), "nothing is installed");
}

#[test]
fn an_in_place_save_before_the_rename_is_kept() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"before\n")]) else {
        return;
    };
    let work = scratch.join("work");
    read(&reads, "a.txt");
    let failure = install_failure(raced(&reads, &edit("a.txt", "before", "after"), |_| {
        fs::write(work.join("a.txt"), b"in place\n").unwrap();
    }));
    assert!(matches!(failure, InstallFailure::Stale(_)), "{failure:?}");
    assert_eq!(fs::read(work.join("a.txt")).unwrap(), b"in place\n");
    assert_eq!(temporaries(&work), Vec::<String>::new());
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
fn a_parent_moved_out_of_the_worktree_receives_nothing() {
    let Some((scratch, reads)) = repository(&[("src/a.txt", b"before\n")]) else {
        return;
    };
    let (work, moved) = (scratch.join("work"), scratch.join("moved"));
    read(&reads, "src/a.txt");
    let away = || fs::rename(work.join("src"), &moved).unwrap();
    let back = || fs::rename(&moved, work.join("src")).unwrap();
    let failure = install_failure(raced(&reads, &edit("src/a.txt", "before", "after"), |_| {
        away();
    }));
    assert!(
        matches!(failure, InstallFailure::Execution(_)),
        "{failure:?}"
    );
    assert!(
        failure.to_string().contains("moved during the change"),
        "{failure}"
    );
    assert_eq!(fs::read(moved.join("a.txt")).unwrap(), b"before\n");
    assert_eq!(temporaries(&moved), Vec::<String>::new());
    back();
    let failure = install_failure(raced(&reads, &write("src/new.txt", "x"), |_| away()));
    assert!(
        failure.to_string().contains("moved during the change"),
        "{failure}"
    );
    assert!(!moved.join("new.txt").exists());
    assert_eq!(temporaries(&moved), Vec::<String>::new());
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
        failure.to_string().contains("moved during the change"),
        "{failure}"
    );
    assert!(!moved.join("new").exists());
    assert_eq!(created, Vec::<String>::new());
}
