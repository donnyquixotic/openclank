use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;

use super::*;
use crate::filesystem::identity::outside::scope::assertion::AssertionError;
use oclank_core::redact::Redactor;

const KNOWN: &str = "canary-native-identity";

#[test]
fn first_binding_assertion_matches_the_main_root_and_survives_lock_reacquisition() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    symlink(&fixture.main, fixture.scratch.join("main-alias")).unwrap();
    let discovery = fixture.discover("deep/inside").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let assertion = scope
        .assert_repository(&fixture.scratch.join("main-alias"), &Redactor::new())
        .unwrap();
    assert!(!scope.is_established().unwrap());
    assert!(
        fs::read_dir(lock.worktrees().outside().canonical_path())
            .unwrap()
            .next()
            .is_none()
    );
    drop(scope);
    drop(lock);
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    assertion
        .require_current(&mut scope, &Redactor::new())
        .unwrap();
    assert!(!scope.is_established().unwrap());
}

#[test]
fn first_binding_assertion_refuses_the_worktree_as_a_different_main_root() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    fixture.linked().unwrap();
    let discovery = fixture.discover("branch/deep").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    for wrong in [
        fixture.main.join("branch"),
        fixture.main.join("deep"),
        fixture.scratch.to_path_buf(),
    ] {
        assert!(matches!(
            scope.assert_repository(&wrong, &Redactor::new()),
            Err(AssertionError::WrongRoot)
        ));
    }
    scope
        .assert_repository(&fixture.main, &Redactor::new())
        .unwrap();
    assert!(
        fs::read_dir(lock.worktrees().outside().canonical_path())
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn first_binding_assertion_discards_changed_tuple_and_source_names() {
    for changed in ["worktree", "git", "data"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope
            .assert_repository(&fixture.main, &Redactor::new())
            .unwrap();
        drop(scope);
        drop(lock);
        if changed == "git" {
            let private = fixture.main.join(".git/worktrees/other");
            fs::create_dir_all(&private).unwrap();
            fs::write(private.join("HEAD"), b"head").unwrap();
            fs::write(private.join("commondir"), b"../..").unwrap();
            fs::write(
                private.join("gitdir"),
                fixture
                    .main
                    .join("branch/.git")
                    .as_os_str()
                    .as_encoded_bytes(),
            )
            .unwrap();
            fs::write(
                fixture.main.join("branch/.git"),
                format!("gitdir: {}", private.to_str().unwrap()),
            )
            .unwrap();
        }
        let discovery = fixture
            .discover(if changed == "worktree" {
                "."
            } else {
                "branch/deep"
            })
            .unwrap();
        let lock = BindingLock::acquire(
            &fixture.scratch.join(if changed == "data" {
                "other-data"
            } else {
                "data"
            }),
            discovery.repository(),
            discovery.worktree(),
            InvocationUser::capture(),
        )
        .unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        assert!(
            matches!(
                assertion.require_current(&mut scope, &Redactor::new()),
                Err(AssertionError::Changed)
            ),
            "{changed}"
        );
    }
}

#[test]
fn first_binding_assertion_rechecks_the_original_asserted_alias_and_current_scope() {
    for changed in ["asserted-alias", "invocation-alias", "lock", "association"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let alias = fixture.scratch.join("alias");
        symlink(&fixture.main, &alias).unwrap();
        let invocation = if changed == "invocation-alias" {
            &alias
        } else {
            &fixture.main
        };
        let discovery = RepositoryDiscovery::within_fixture(invocation, &fixture.scratch).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope
            .assert_repository(
                if changed == "asserted-alias" {
                    &alias
                } else {
                    &fixture.main
                },
                &Redactor::new(),
            )
            .unwrap();
        match changed {
            "asserted-alias" | "invocation-alias" => {
                fs::remove_file(&alias).unwrap();
                fs::create_dir(&alias).unwrap();
            }
            "association" => store(&lock, &fixture.ordinary().unwrap()).unwrap(),
            _ => fs::remove_file(fixture.scratch.join("data/bindings/lock")).unwrap(),
        }
        assert!(
            assertion
                .require_current(&mut scope, &Redactor::new())
                .is_err(),
            "{changed}"
        );
    }
}

#[test]
fn first_binding_assertion_screens_native_supplied_spellings_before_canonical_aliases_hide_them() {
    for spelling in ["asserted", "invocation", "clean-native"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let mut name = if spelling == "clean-native" {
            b"alias".to_vec()
        } else {
            KNOWN.as_bytes().to_vec()
        };
        name.push(0xff);
        let alias = fixture.scratch.join(OsString::from_vec(name));
        symlink(&fixture.main, &alias).unwrap();
        let invocation = if spelling == "invocation" {
            &alias
        } else {
            &fixture.main
        };
        let discovery = RepositoryDiscovery::within_fixture(invocation, &fixture.scratch).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut redactor = Redactor::new();
        redactor.add_known_value(KNOWN).unwrap();
        let result = scope.assert_repository(
            if spelling == "asserted" || spelling == "clean-native" {
                &alias
            } else {
                &fixture.main
            },
            &redactor,
        );
        if spelling == "clean-native" {
            result.unwrap();
        } else {
            assert!(
                matches!(result, Err(AssertionError::CredentialPath)),
                "{spelling}"
            );
        }
        assert!(
            fs::read_dir(lock.worktrees().outside().canonical_path())
                .unwrap()
                .next()
                .is_none()
        );
    }
}

#[test]
fn first_binding_assertion_screens_canonical_identities_and_repeats_credential_checks() {
    for spelling in [
        "canonical-invocation",
        "canonical-git",
        "new-known-asserted",
        "new-known-invocation",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let mut redactor = Redactor::new();
        let mut input = fixture.main.clone();
        let alias = fixture.scratch.join(KNOWN);
        let asserted = if spelling == "new-known-asserted" {
            &alias
        } else {
            &fixture.main
        };
        match spelling {
            "canonical-invocation" => {
                fs::create_dir(fixture.main.join(KNOWN)).unwrap();
                input = fixture.scratch.join("clean-alias");
                symlink(fixture.main.join(KNOWN), &input).unwrap();
                redactor.add_known_value(KNOWN).unwrap();
            }
            "canonical-git" => {
                fixture.linked().unwrap();
                input = fixture.main.join("branch");
                redactor.add_known_value("worktrees/branch").unwrap();
            }
            _ => {
                symlink(&fixture.main, &alias).unwrap();
                if spelling == "new-known-invocation" {
                    input = alias.clone();
                }
            }
        }
        let discovery = RepositoryDiscovery::within_fixture(&input, &fixture.scratch).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let result = scope.assert_repository(asserted, &redactor);
        if spelling.starts_with("new-known") {
            let assertion = result.unwrap();
            redactor.add_known_value(KNOWN).unwrap();
            assert!(matches!(
                assertion.require_current(&mut scope, &redactor),
                Err(AssertionError::CredentialPath)
            ));
        } else {
            assert!(
                matches!(result, Err(AssertionError::CredentialPath)),
                "{spelling}"
            );
        }
    }
}

#[test]
fn first_binding_assertion_screens_each_original_linked_locator_and_new_known_values() {
    for locator in ["pointer", "commondir", "backlink"] {
        for known_before in [false, true] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            fixture.linked().unwrap();
            let private = fixture.main.join(".git/worktrees/branch");
            let alias = fixture.scratch.join(KNOWN);
            let (target, file, prefix) = match locator {
                "pointer" => (
                    private.clone(),
                    fixture.main.join("branch/.git"),
                    "gitdir: ",
                ),
                "commondir" => (fixture.main.join(".git"), private.join("commondir"), ""),
                _ => (fixture.main.join("branch"), private.join("gitdir"), ""),
            };
            symlink(&target, &alias).unwrap();
            let spelling = if locator == "backlink" {
                alias.join(".git")
            } else {
                alias
            };
            fs::write(file, format!("{prefix}{}", spelling.to_str().unwrap())).unwrap();
            let discovery = fixture.discover("branch/deep").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut redactor = Redactor::new();
            if known_before {
                redactor.add_known_value(KNOWN).unwrap();
            }
            let result = scope.assert_repository(&fixture.main, &redactor);
            if known_before {
                assert!(
                    matches!(result, Err(AssertionError::CredentialPath)),
                    "{locator}"
                );
            } else {
                let assertion = result.unwrap();
                redactor.add_known_value(KNOWN).unwrap();
                assert!(
                    matches!(
                        assertion.require_current(&mut scope, &redactor),
                        Err(AssertionError::CredentialPath)
                    ),
                    "{locator}"
                );
            }
            assert!(
                fs::read_dir(lock.worktrees().outside().canonical_path())
                    .unwrap()
                    .next()
                    .is_none()
            );
        }
    }
}

#[test]
fn first_binding_assertion_screens_locators_on_retained_enclosing_worktrees() {
    for known_before in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        fixture.linked().unwrap();
        let alias = fixture.scratch.join(KNOWN);
        symlink(fixture.main.join(".git"), &alias).unwrap();
        fs::write(
            fixture.main.join(".git/worktrees/branch/commondir"),
            alias.as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        let inner = fixture.main.join("branch/inner");
        let private = fixture.main.join(".git/worktrees/inner");
        fs::create_dir_all(inner.join("deep")).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::write(
            inner.join(".git"),
            format!("gitdir: {}", private.to_str().unwrap()),
        )
        .unwrap();
        fs::write(private.join("HEAD"), b"head").unwrap();
        fs::write(private.join("commondir"), b"../..").unwrap();
        fs::write(
            private.join("gitdir"),
            inner.join(".git").as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        let discovery = fixture.discover("branch/inner/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut redactor = Redactor::new();
        if known_before {
            redactor.add_known_value(KNOWN).unwrap();
        }
        let result = scope.assert_repository(&fixture.main, &redactor);
        if known_before {
            assert!(matches!(result, Err(AssertionError::CredentialPath)));
        } else {
            let assertion = result.unwrap();
            redactor.add_known_value(KNOWN).unwrap();
            assert!(matches!(
                assertion.require_current(&mut scope, &redactor),
                Err(AssertionError::CredentialPath)
            ));
        }
    }
}
