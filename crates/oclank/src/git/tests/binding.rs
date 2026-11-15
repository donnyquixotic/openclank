//! Explicit arguments stay on the recorded private directory when the writable pointer changes.

use super::*;

#[test]
fn bound_audit_and_read_ignore_a_replaced_worktree_pointer() {
    let fixture = Fixture::new(true);
    fixture.set(&fixture.common.join("config"), "audit.binding", "selected");
    let other = fixture.root.join("other");
    run(
        &fixture.root,
        [OsStr::new("init"), OsStr::new("--quiet"), other.as_os_str()],
    );
    fixture.set(&other.join(".git/config"), "audit.binding", "attacker");
    fixture.set(&other.join(".git/config"), "core.fsmonitor", "touch marker");
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "core.worktree",
        other.to_str().unwrap(),
    );
    fs::write(
        fixture.work.join(".git"),
        format!("gitdir: {}\n", other.join(".git").display()),
    )
    .unwrap();
    let bytes = fixture.output();
    assert!(
        bytes
            .windows(b"audit.binding\nselected".len())
            .any(|part| part == b"audit.binding\nselected")
    );
    assert!(
        !bytes
            .windows(b"attacker".len())
            .any(|part| part == b"attacker")
    );
    fixture.bound.audit_output(&bytes).unwrap();
    let mut args = fixture.bound.audit_arguments().unwrap();
    args.truncate(args.iter().position(|arg| arg == "config").unwrap());
    args.extend(["rev-parse", "--absolute-git-dir", "--show-toplevel"].map(OsString::from));
    let read = run(&fixture.root, args);
    assert_eq!(
        String::from_utf8(read.stdout).unwrap(),
        format!(
            "{}\n{}\n",
            fixture.private.display(),
            fixture.work.display()
        )
    );
    assert!(!fixture.root.join("marker").exists());
}

#[test]
fn a_changed_missing_or_symlinked_common_locator_refuses_before_query() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new(true);
    let locator = fixture.private.join("commondir");
    fs::write(&locator, fixture.work.as_os_str().as_encoded_bytes()).unwrap();
    assert!(matches!(
        fixture.bound.audit_arguments(),
        Err(AuditError::Binding)
    ));
    fs::remove_file(&locator).unwrap();
    assert!(fixture.bound.audit_arguments().is_err());
    let alias = fixture.root.join("locator");
    fs::write(&alias, b"../..").unwrap();
    symlink(alias, &locator).unwrap();
    assert!(fixture.bound.audit_arguments().is_err());
}

#[test]
fn an_original_root_replacement_and_noncanonical_recorded_paths_refuse() {
    let fixture = Fixture::new(false);
    let git = oclank_core::record::GitDirectories::new(
        fixture.common.to_str().unwrap().to_owned(),
        fixture.common.to_str().unwrap().to_owned(),
    )
    .unwrap();
    let binding = Binding::Repository {
        repository: format!("{}/.", fixture.work.display()),
        worktree: fixture.work.to_str().unwrap().to_owned(),
        git,
    };
    assert!(matches!(BoundGit::open(&binding), Err(AuditError::Binding)));
    assert!(matches!(
        BoundGit::open(&Binding::Plain(fixture.work.to_str().unwrap().to_owned())),
        Err(AuditError::Unbound)
    ));
    fs::rename(&fixture.common, fixture.work.join("retired")).unwrap();
    fs::create_dir(&fixture.common).unwrap();
    assert!(fixture.bound.audit_arguments().is_err());
}
