use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use oclank_core::permissions::RepositoryBinding;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn source_path(
    fixture: &Fixture,
    binding: &RepositoryBinding,
    kind: SourceKind,
) -> PathBuf {
    let rules = fixture.scratch.join("data/rules");
    let key = binding.repository_key();
    match kind {
        SourceKind::Global => rules.join("global.toml"),
        SourceKind::Repository => rules.join(format!("{}.toml", key.as_str())),
        SourceKind::Baseline => rules.join(format!("{}.project.toml", key.as_str())),
        SourceKind::Project => PathBuf::from(binding.worktree()).join(".oclank/config.toml"),
    }
}

pub(super) fn seed(rules: &mut RulesLock<'_, '_>) -> TestResult<()> {
    let key = rules.scope.binding.repository_key();
    for (name, bytes) in [
        ("global.toml".to_owned(), b"global".as_slice()),
        (format!("{}.toml", key.as_str()), b"repository".as_slice()),
        (
            format!("{}.project.toml", key.as_str()),
            b"baseline".as_slice(),
        ),
    ] {
        let file = PrivateFile::create_new(rules.namespace()?, OsStr::new(&name))?;
        let mut writer = file.file();
        writer.write_all(bytes)?;
    }
    Ok(())
}

pub(super) fn project(binding: &RepositoryBinding, bytes: &[u8]) -> io::Result<()> {
    let directory = PathBuf::from(binding.worktree()).join(".oclank");
    fs::create_dir_all(&directory)?;
    fs::write(directory.join("config.toml"), bytes)
}

const KINDS: [SourceKind; 4] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
    SourceKind::Project,
];

#[test]
fn locked_source_observations_select_all_full_main_key_names_and_the_original_worktree() {
    for linked in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = if linked {
            fixture.linked().unwrap()
        } else {
            fixture.ordinary().unwrap()
        };
        let discovery = fixture
            .discover(if linked { "branch/deep" } else { "deep/inside" })
            .unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        fs::create_dir_all(PathBuf::from(binding.worktree()).join("deep/.oclank")).unwrap();
        fs::write(
            PathBuf::from(binding.worktree()).join("deep/.oclank/config.toml"),
            b"wrong cwd",
        )
        .unwrap();
        if linked {
            project(&fixture.ordinary().unwrap(), b"wrong main project").unwrap();
        }
        let mut sources = rules.collect_sources().unwrap();
        let view = sources.contents().unwrap();
        for (kind, expected) in KINDS.into_iter().zip([
            b"global".as_slice(),
            b"repository".as_slice(),
            b"baseline".as_slice(),
            b"project".as_slice(),
        ]) {
            assert_eq!(view.get(kind), Some(expected), "{kind:?}");
        }
        sources.recheck().unwrap();
    }
}

#[test]
fn locked_source_observations_preserve_all_missing_meanings_without_creating_source_files() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let binding = fixture.ordinary().unwrap();
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let mut sources = rules.collect_sources().unwrap();
    let view = sources.contents().unwrap();
    for kind in KINDS {
        assert_eq!(view.get(kind), None, "{kind:?}");
    }
    sources.recheck().unwrap();
    assert_eq!(
        fs::read_dir(fixture.scratch.join("data/rules"))
            .unwrap()
            .count(),
        1
    );
    assert!(!fixture.main.join(".oclank").exists());
}

#[test]
fn locked_source_observations_refuse_unestablished_binding_before_any_source_body_access() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let calls = Cell::new(0);
    let result = rules.collect_with(
        |_, _| {
            calls.set(calls.get() + 1);
            Err(SourceSnapshotError::Io(io::Error::other(
                "unexpected body access",
            )))
        },
        |_| {
            calls.set(calls.get() + 1);
            Err(ProjectSourceError::Io(io::Error::other(
                "unexpected project access",
            )))
        },
    );
    assert!(matches!(result, Err(SourcesError::Unestablished)));
    assert_eq!(calls.get(), 0);
}

#[test]
fn locked_source_observations_reject_any_invalid_original_source_instead_of_treating_it_as_missing()
{
    for kind in KINDS {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let path = source_path(&fixture, &binding, kind);
        if kind == SourceKind::Project {
            fs::remove_file(&path).unwrap();
            symlink("missing", path).unwrap();
        } else {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let result = rules.collect_sources();
        if kind == SourceKind::Project {
            assert!(matches!(result, Err(SourcesError::Project(_))));
        } else {
            assert!(
                matches!(result, Err(SourcesError::Trusted { kind: actual, .. }) if actual == kind)
            );
        }
    }
}

#[test]
fn locked_source_observations_recheck_collected_originals_between_reads_and_at_collection_end() {
    for changed in 1..=4 {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let calls = Cell::new(0);
        let change = || {
            calls.set(calls.get() + 1);
            if calls.get() == changed {
                fs::write(
                    source_path(&fixture, &binding, SourceKind::Global),
                    b"edited",
                )
                .unwrap();
            }
        };
        let result = rules.collect_with(
            |parent, name| {
                let selected = SourceSnapshot::open(parent, name)?;
                change();
                Ok(selected)
            },
            |root| {
                let selected = ProjectSource::open(root)?;
                change();
                Ok(selected)
            },
        );
        assert!(result.is_err(), "{changed}");
        assert_eq!(calls.get(), changed);
    }
}

#[test]
fn locked_source_observations_failed_checks_permanently_invalidate_every_source_view() {
    for kind in KINDS {
        for present in [false, true] {
            let Some(fixture) = Fixture::new().unwrap() else {
                return;
            };
            let binding = fixture.ordinary().unwrap();
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
            if present {
                seed(&mut rules).unwrap();
                project(&binding, b"project").unwrap();
            }
            let mut sources = rules.collect_sources().unwrap();
            let original = sources.contents().unwrap().get(kind).map(<[u8]>::to_vec);
            let path = source_path(&fixture, &binding, kind);
            if kind == SourceKind::Project {
                project(&binding, b"edited").unwrap();
            } else if present {
                fs::write(&path, b"edited").unwrap();
            } else {
                let parent = path.parent().unwrap();
                let mut options = fs::OpenOptions::new();
                options
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(parent.join(path.file_name().unwrap()))
                    .unwrap();
            }
            let result = sources.contents();
            if kind == SourceKind::Project {
                assert!(matches!(result, Err(SourcesError::Project(_))));
            } else {
                assert!(
                    matches!(result, Err(SourcesError::Trusted { kind: actual, .. }) if actual == kind)
                );
            }
            if let Some(bytes) = original {
                fs::write(path, bytes).unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
            assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
            assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
        }
    }
}

#[test]
fn locked_source_observations_retain_binding_rules_lock_and_collection_native_error_precedence() {
    for changed in ["binding-lock", "rules-lock", "layout", "association"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let mut sources = rules.collect_sources().unwrap();
        match changed {
            "binding-lock" => fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap(),
            "rules-lock" => fs::set_permissions(
                fixture
                    .scratch
                    .join("data/rules")
                    .join(format!("{}.lock", binding.repository_key().as_str())),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap(),
            "layout" => {
                fs::rename(fixture.main.join(".git"), fixture.main.join("old-git")).unwrap();
            }
            _ => fs::write(
                fixture
                    .scratch
                    .join("data/bindings/worktrees")
                    .join(format!("{}.json", binding.worktree_key().as_str())),
                b"changed",
            )
            .unwrap(),
        }
        assert!(sources.contents().is_err(), "{changed}");
        assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
    }
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let binding = fixture.ordinary().unwrap();
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let result = rules.collect_with(
        |_, _| {
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            Err(SourceSnapshotError::Io(io::Error::from_raw_os_error(13)))
        },
        ProjectSource::open,
    );
    assert!(
        matches!(result, Err(SourcesError::Trusted { kind: SourceKind::Global, source: SourceSnapshotError::Io(error) }) if error.raw_os_error() == Some(13))
    );
}

#[test]
fn locked_source_observations_guard_the_final_context_and_preserve_failed_read_causes() {
    for native_failure in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let result = sources.recheck_with(check_collected, |project| {
            project.recheck()?;
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            if native_failure {
                Err(ProjectSourceError::Io(io::Error::from_raw_os_error(13)))
            } else {
                Ok(())
            }
        });
        if native_failure {
            assert!(
                matches!(result, Err(SourcesError::Project(ProjectSourceError::Io(error))) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(matches!(result, Err(SourcesError::Lock(_))));
        }
        fs::set_permissions(
            fixture.scratch.join("data/bindings/lock"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
        assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
    }
}

#[test]
fn locked_source_observations_check_context_before_and_after_each_dependent_source_read() {
    for before in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        let mut global =
            SourceSnapshot::open(rules.namespace().unwrap(), OsStr::new("global.toml")).unwrap();
        let mut other =
            SourceSnapshot::open(rules.namespace().unwrap(), OsStr::new("missing.toml")).unwrap();
        let mutate = || {
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        };
        if before {
            mutate();
        }
        let calls = Cell::new(0);
        let result = check_collected_with(
            &mut rules,
            &mut [
                (SourceKind::Global, &mut global),
                (SourceKind::Repository, &mut other),
            ],
            |snapshot| {
                calls.set(calls.get() + 1);
                snapshot.recheck()?;
                mutate();
                Ok(())
            },
        );
        assert!(matches!(result, Err(SourcesError::Lock(_))));
        assert_eq!(calls.get(), usize::from(!before));
    }
}
