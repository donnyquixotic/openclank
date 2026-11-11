use super::*;
use crate::fixture::Scratch;
use oclank_core::record::ContentHash;
use std::os::unix::fs::symlink;

fn repo(path: &Path) {
    fs::create_dir_all(path.join(".git/objects")).unwrap();
    fs::write(path.join(".git/HEAD"), "not read").unwrap();
    fs::write(path.join(".git/config"), "not evaluated").unwrap();
}
fn select(root: &Scratch, cwd: &Path, data: &Path) -> Selection {
    let canonical = fs::canonicalize(cwd).unwrap();
    Selection::selected(
        &canonical,
        data,
        RepositoryDiscovery::within_fixture(cwd, root),
    )
    .unwrap()
}
fn linked(main: &Path, work: &Path, name: &str) {
    let private = main.join(".git/worktrees").join(name);
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(work).unwrap();
    fs::write(work.join(".git"), format!("gitdir: {}", private.display())).unwrap();
    fs::write(private.join("HEAD"), "not read").unwrap();
    fs::write(private.join("commondir"), "../..").unwrap();
    fs::write(
        private.join("gitdir"),
        work.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
}

#[test]
fn roots_deep_invocations_and_aliases_select_one_canonical_key_and_git_tuple() {
    let root = Scratch::created("session-scope");
    let work = root.join("work");
    repo(&work);
    fs::create_dir_all(work.join("deep/nested")).unwrap();
    symlink(&work, root.join("alias")).unwrap();
    let canonical = fs::canonicalize(&work).unwrap();
    for cwd in [work, root.join("alias/deep/nested"), root.join("work/deep")] {
        let selected = select(&root, &cwd, &root.join("data"));
        let binding = selected.binding().unwrap();
        let scope = binding.sources().unwrap();
        assert_eq!(scope.repository, canonical.to_str().unwrap());
        assert_eq!(scope.worktree, canonical.to_str().unwrap());
        assert_eq!(
            ContentHash::of(scope.repository.as_bytes()),
            ContentHash::of(canonical.as_os_str().as_encoded_bytes())
        );
        let header = binding.session(SessionId::generate());
        let git = header.git.unwrap();
        assert_eq!(git.git_dir(), canonical.join(".git").to_str().unwrap());
        assert_eq!(git.git_dir(), git.common_dir());
    }
}

#[test]
fn linked_branches_share_repository_sources_and_keep_their_own_project_roots() {
    let root = Scratch::created("session-linked-scope");
    let main = root.join("main");
    repo(&main);
    for name in ["first", "second"] {
        let work = root.join(name);
        linked(&main, &work, name);
        let selection = select(&root, &work, &root.join("data"));
        if cfg!(target_os = "macos") {
            assert!(matches!(selection, Selection::Unbound { .. }));
            assert!(selection.binding().unwrap().sources().is_none());
            continue;
        }
        let binding = selection.binding().unwrap();
        let scope = binding.sources().unwrap();
        assert_eq!(
            scope.repository,
            fs::canonicalize(&main).unwrap().to_str().unwrap()
        );
        assert_eq!(
            scope.worktree,
            fs::canonicalize(work).unwrap().to_str().unwrap()
        );
        let header = binding.session(SessionId::generate());
        assert_eq!(
            header.git.unwrap().git_dir(),
            fs::canonicalize(main.join(".git/worktrees").join(name))
                .unwrap()
                .to_str()
                .unwrap()
        );
    }
}

#[test]
fn a_plain_directory_has_its_own_sources_and_a_nested_data_directory() {
    let root = Scratch::created("session-plain-scope");
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    let binding = select(&root, &root, &data).binding().unwrap();
    let scope = binding.sources().unwrap();
    assert_eq!(
        scope.repository,
        fs::canonicalize(&root).unwrap().to_str().unwrap()
    );
    assert_eq!(scope.repository, scope.worktree);
    assert!(binding.session(SessionId::generate()).git.is_none());
}

#[test]
fn unusable_bare_conflicting_and_inside_data_scopes_never_borrow_repository_sources() {
    let root = Scratch::created("session-unbound-scope");
    let main = root.join("main");
    repo(&main);
    let inside = main.join("data");
    fs::create_dir(&inside).unwrap();
    assert!(
        select(&root, &main, &inside)
            .binding()
            .unwrap()
            .sources()
            .is_none()
    );
    let nested = main.join("nested");
    repo(&nested);
    assert!(
        select(&root, &nested, &root.join("data"))
            .binding()
            .unwrap()
            .sources()
            .is_none()
    );
    let foreign = root.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(
        foreign.join(".git"),
        format!("gitdir: {}", main.join(".git").display()),
    )
    .unwrap();
    assert!(
        select(&root, &foreign, &root.join("data"))
            .binding()
            .unwrap()
            .sources()
            .is_none()
    );
    let bare = root.join("bare");
    fs::create_dir_all(bare.join("objects")).unwrap();
    fs::create_dir_all(bare.join("refs")).unwrap();
    fs::create_dir(bare.join("deep")).unwrap();
    fs::write(bare.join("HEAD"), "not read").unwrap();
    assert!(matches!(
        select(&root, &bare.join("deep"), &root.join("data")),
        Selection::Unbound {
            reason: Unavailable::Bare(_),
            ..
        }
    ));
}

#[test]
#[cfg(target_os = "linux")]
fn supplied_locator_credentials_are_not_erased_by_a_canonical_alias() {
    let root = Scratch::created("session-locator-screen");
    let main = root.join("main");
    let work = root.join("branch");
    repo(&main);
    linked(&main, &work, "branch");
    let key = "fixture-locator-credential";
    symlink(main.join(".git/worktrees/branch"), root.join(key)).unwrap();
    fs::write(
        work.join(".git"),
        format!("gitdir: {}", root.join(key).display()),
    )
    .unwrap();
    let selected = select(&root, &work, &root.join("data"));
    let binding = selected.binding().unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value(key).unwrap();
    assert!(
        !binding
            .identities()
            .into_iter()
            .any(|path| redactor.finds_credential(path))
    );
    assert!(selected.credential_in_locators(&redactor).unwrap());
}

#[test]
fn missing_data_uses_canonical_parents_and_unresolved_errors_refuse() {
    let root = Scratch::created("session-missing-data");
    let main = root.join("main");
    repo(&main);
    let alias = root.join("alias");
    symlink(&main, &alias).unwrap();
    for data in [main.join("missing/data"), alias.join("missing/data")] {
        assert!(
            select(&root, &main, &data)
                .binding()
                .unwrap()
                .sources()
                .is_none()
        );
        assert!(!data.exists());
    }
    symlink(root.join("absent"), root.join("dangling")).unwrap();
    fs::write(root.join("file"), "not a directory").unwrap();
    for data in [
        root.join("dangling/data"),
        root.join("file/data"),
        root.join("missing/../data"),
    ] {
        let canonical = fs::canonicalize(&main).unwrap();
        assert!(matches!(
            Selection::selected(
                &canonical,
                &data,
                RepositoryDiscovery::within_fixture(&main, &root)
            ),
            Err(ScopeError::DataDirectory(_))
        ));
    }
    if cfg!(target_os = "linux") {
        let work = root.join("linked");
        linked(&main, &work, "missing");
        assert!(
            select(&root, &work, &work.join("missing/data"))
                .binding()
                .unwrap()
                .sources()
                .is_none()
        );
    }
}

#[test]
fn dangling_data_aliases_refuse_with_trailing_separators_and_dot_suffixes() {
    let root = Scratch::created("session-data-aliases");
    let main = root.join("main");
    repo(&main);
    let mut scopes = vec![main.clone()];
    if cfg!(target_os = "linux") {
        let work = root.join("linked");
        linked(&main, &work, "data-alias");
        scopes.push(work);
    }
    for (index, work) in scopes.iter().enumerate() {
        let alias = root.join(format!("dangling-{index}"));
        symlink(work.join("missing/data"), &alias).unwrap();
        for suffix in ["", "/", "//", "/.", "/./", "/deep", "/deep/"] {
            let data = PathBuf::from(format!("{}{suffix}", alias.display()));
            let canonical = fs::canonicalize(work).unwrap();
            assert!(
                matches!(
                    Selection::selected(
                        &canonical,
                        &data,
                        RepositoryDiscovery::within_fixture(work, &root)
                    ),
                    Err(ScopeError::DataDirectory(_))
                ),
                "{}",
                data.display()
            );
        }
    }
    let alias = root.join("loop");
    symlink("loop", &alias).unwrap();
    fs::write(root.join("ordinary-file"), "not a directory").unwrap();
    for data in [
        alias,
        root.join("ordinary-file/"),
        root.join("ordinary-file/."),
    ] {
        assert!(matches!(
            Selection::selected(
                &fs::canonicalize(&main).unwrap(),
                &data,
                RepositoryDiscovery::within_fixture(&main, &root)
            ),
            Err(ScopeError::DataDirectory(_))
        ));
    }
}
