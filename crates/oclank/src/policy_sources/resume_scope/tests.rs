use super::*;
use oclank_core::record::{SCHEMA, SegmentClosed, Seq, SessionId};

fn binding(repository: &str, worktree: &str, git: &str, common: &str) -> Binding {
    Binding::Repository {
        repository: repository.to_owned(),
        worktree: worktree.to_owned(),
        git: GitDirectories::new(git.to_owned(), common.to_owned()).unwrap(),
    }
}

fn header(repository: &str, worktree: &str, git: Option<GitDirectories>) -> Record {
    Record {
        seq: Seq(1),
        at: "2026-11-10T00:00:00.000Z".to_owned(),
        redacted: false,
        body: RecordBody::Header(Header {
            schema: SCHEMA,
            session: SessionId::generate(),
            segment: 1,
            previous: None,
            first_seq: Seq(1),
            created_at: "2026-11-10T00:00:00.000Z".to_owned(),
            oclank: "0.1.0".to_owned(),
            repository: repository.to_owned(),
            worktree: worktree.to_owned(),
            git,
            branch: None,
            parent: None,
            title: None,
        }),
    }
}

fn scope(records: &[Record], selected: Binding) -> Result<ResumedScope, ScopeFailure> {
    ResumedScope::validate(records, selected, &Redactor::new())
}

#[test]
fn matching_scopes_request_only_a_missing_current_git_upgrade() {
    let legacy = [header("/main", "/branch", None)];
    let current = GitDirectories::new("/private".to_owned(), "/common".to_owned()).unwrap();
    let resumed = scope(&legacy, binding("/main", "/branch", "/private", "/common")).unwrap();
    assert_eq!(resumed.git_upgrade, Some(current.clone()));
    let mut upgraded = legacy.to_vec();
    upgraded.push(header("/main", "/branch", Some(current)));
    assert!(
        scope(
            &upgraded,
            binding("/main", "/branch", "/private", "/common")
        )
        .unwrap()
        .git_upgrade
        .is_none()
    );
    assert!(
        scope(
            &[header("/plain", "/plain", None)],
            Binding::Plain("/plain".to_owned())
        )
        .unwrap()
        .git_upgrade
        .is_none()
    );
    assert!(
        scope(
            &[header("/plain", "/plain", None)],
            binding("/plain", "/plain", "/plain/.git", "/plain/.git")
        )
        .unwrap()
        .git_upgrade
        .is_some()
    );
}

#[test]
fn every_header_and_successor_must_match_roots_and_any_recorded_git_tuple() {
    for (repository, worktree, git, common) in [
        ("/other", "/branch", "/private", "/common"),
        ("/main", "/nested", "/private", "/common"),
        ("/main", "/branch", "/other", "/common"),
        ("/main", "/branch", "/private", "/other"),
    ] {
        let changed = header(
            repository,
            worktree,
            Some(GitDirectories::new(git.to_owned(), common.to_owned()).unwrap()),
        );
        for declaration in [false, true] {
            let mut records = vec![header("/main", "/branch", None)];
            records.push(if declaration {
                Record {
                    seq: Seq(2),
                    at: changed.at.clone(),
                    redacted: false,
                    body: RecordBody::SegmentClosed(SegmentClosed {
                        next: "000002.jsonl".to_owned(),
                        next_header: Box::new(changed.clone()),
                    }),
                }
            } else {
                changed.clone()
            });
            assert!(matches!(
                scope(&records, binding("/main", "/branch", "/private", "/common")),
                Err(ScopeFailure::Mismatch)
            ));
        }
    }
    let all_legacy = [
        header("/main", "/branch", None),
        header("/other", "/branch", None),
    ];
    assert!(matches!(
        scope(
            &all_legacy,
            binding("/main", "/branch", "/private", "/common")
        ),
        Err(ScopeFailure::Mismatch)
    ));
    for selected in [
        Binding::Plain("/branch".to_owned()),
        Binding::Unbound("/branch".to_owned()),
    ] {
        assert!(matches!(
            scope(&[header("/main", "/branch", None)], selected),
            Err(ScopeFailure::Mismatch)
        ));
    }
    let recorded = [header(
        "/plain",
        "/plain",
        Some(GitDirectories::new("/plain/.git".to_owned(), "/plain/.git".to_owned()).unwrap()),
    )];
    assert!(matches!(
        scope(&recorded, Binding::Plain("/plain".to_owned())),
        Err(ScopeFailure::Mismatch)
    ));
}

#[test]
fn sibling_worktrees_share_only_the_repository_and_common_git_directory() {
    let records = [header("/main", "/branch", None)];
    let child = scope(&records, binding("/main", "/branch", "/private", "/common")).unwrap();
    for (repository, common, expected) in [
        ("/main", "/common", true),
        ("/other", "/common", false),
        ("/main", "/other", false),
    ] {
        let root = scope(
            &[header(repository, "/root", None)],
            binding(repository, "/root", "/root/.git", common),
        )
        .unwrap();
        assert_eq!(child.shares_repository(&root), expected);
    }
    let plain = scope(
        &[header("/main", "/main", None)],
        Binding::Plain("/main".to_owned()),
    )
    .unwrap();
    assert!(plain.shares_repository(&plain));
    let other_plain = scope(
        &[header("/other", "/other", None)],
        Binding::Plain("/other".to_owned()),
    )
    .unwrap();
    assert!(!plain.shares_repository(&other_plain));
    assert!(!child.shares_repository(&plain));
}

#[test]
fn credential_identities_fail_before_discovery_or_scope_publication() {
    let mut redactor = Redactor::new();
    redactor.add_known_value(crate::fixture::KEY).unwrap();
    let key = crate::fixture::KEY;
    assert!(matches!(
        ResumedScope::discover(&[header(key, key, None)], Path::new("unused"), &redactor),
        Err(ScopeFailure::Credential)
    ));
    let records = [header("/main", "/branch", None)];
    assert!(matches!(
        ResumedScope::validate(
            &records,
            binding("/main", "/branch", key, "/common"),
            &redactor
        ),
        Err(ScopeFailure::Credential)
    ));
    let mut later = records.to_vec();
    later.push(header("/main", key, None));
    assert!(matches!(
        ResumedScope::validate(
            &later,
            binding("/main", "/branch", "/private", "/common"),
            &redactor
        ),
        Err(ScopeFailure::Credential)
    ));
}

#[cfg(unix)]
#[test]
fn native_discovery_uses_recorded_worktree_and_refuses_changed_or_nested_scope() {
    use std::{env, fs, path::PathBuf};
    let parent = env::var_os("OCLANK_TEST_TMPDIR").map_or_else(env::temp_dir, PathBuf::from);
    let scratch = crate::fixture::Scratch::created_in(&parent, "resume-scope");
    let data = scratch.join("data");
    fs::create_dir(&data).unwrap();
    let work = scratch.join("work");
    fs::create_dir(&work).unwrap();
    let canonical = fs::canonicalize(&work).unwrap();
    let path = canonical.to_str().unwrap();
    let records = [header(path, path, None)];
    assert!(
        ResumedScope::discover(&records, &data, &Redactor::new())
            .unwrap()
            .git_upgrade
            .is_none()
    );
    fs::create_dir_all(work.join(".git/objects")).unwrap();
    fs::write(work.join(".git/HEAD"), "not read").unwrap();
    fs::write(work.join(".git/config"), "not evaluated").unwrap();
    assert!(
        ResumedScope::discover(&records, &data, &Redactor::new())
            .unwrap()
            .git_upgrade
            .is_some()
    );
    fs::create_dir(work.join("deep")).unwrap();
    let nested = work.join("deep").to_str().unwrap().to_owned();
    assert!(matches!(
        ResumedScope::discover(&[header(path, &nested, None)], &data, &Redactor::new()),
        Err(ScopeFailure::Mismatch)
    ));
    fs::rename(work.join(".git"), work.join("saved-git")).unwrap();
    fs::write(work.join(".git"), "invalid marker").unwrap();
    assert!(matches!(
        ResumedScope::discover(&records, &data, &Redactor::new()),
        Err(ScopeFailure::Mismatch)
    ));
    fs::rename(&work, scratch.join("moved")).unwrap();
    assert!(matches!(
        ResumedScope::discover(&records, &data, &Redactor::new()),
        Err(ScopeFailure::Discovery(_))
    ));
    assert!(!data.join("rules").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn original_locator_credentials_cannot_hide_behind_clean_canonical_git_paths() {
    use std::os::unix::fs::symlink;
    use std::{env, fs, path::PathBuf};
    let parent = env::var_os("OCLANK_TEST_TMPDIR").map_or_else(env::temp_dir, PathBuf::from);
    let scratch = crate::fixture::Scratch::created_in(&parent, "resume-locator");
    let canonical = fs::canonicalize(&scratch).unwrap();
    let main = canonical.join("main");
    let work = canonical.join("branch");
    let private = main.join(".git/worktrees/branch");
    let data = canonical.join("data");
    fs::create_dir_all(main.join(".git/objects")).unwrap();
    fs::write(main.join(".git/HEAD"), "not read").unwrap();
    fs::write(main.join(".git/config"), "not evaluated").unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir(&work).unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(private.join("HEAD"), "not read").unwrap();
    fs::write(private.join("commondir"), "../..").unwrap();
    fs::write(
        private.join("gitdir"),
        work.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let alias = canonical.join(crate::fixture::KEY);
    symlink(&private, &alias).unwrap();
    fs::write(work.join(".git"), format!("gitdir: {}", alias.display())).unwrap();
    let git = GitDirectories::new(
        private.to_str().unwrap().to_owned(),
        main.join(".git").to_str().unwrap().to_owned(),
    )
    .unwrap();
    let records = [header(
        main.to_str().unwrap(),
        work.to_str().unwrap(),
        Some(git),
    )];
    let mut redactor = Redactor::new();
    redactor.add_known_value(crate::fixture::KEY).unwrap();
    assert!(matches!(
        ResumedScope::discover(&records, &data, &redactor),
        Err(ScopeFailure::Credential)
    ));
    assert!(!data.join("rules").exists());
}
