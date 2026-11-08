use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> Result<Option<Fixture>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "source rules sync requires the native private profile"
        );
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn parents(path: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(fs::canonicalize(path)?
        .ancestors()
        .map(Path::to_path_buf)
        .collect())
}

#[test]
fn source_rules_durability_keeps_every_original_file_and_child_before_parent_request() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let files = [
        fixture.scratch.join(format!(
            "data/bindings/worktrees/{}.json",
            binding.worktree_key().as_str()
        )),
        fixture.scratch.join("data/bindings/lock"),
        fixture.scratch.join(format!(
            "data/rules/{}.lock",
            binding.repository_key().as_str()
        )),
    ];
    let identities = files
        .iter()
        .map(|p| {
            let m = fs::metadata(p).unwrap();
            (m.dev(), m.ino())
        })
        .collect::<Vec<_>>();
    let mut sources = rules.collect_sources().unwrap();
    let events = RefCell::new(Vec::new());
    let count = OpenCountScope::start().unwrap();
    sources
        .observations
        .as_mut()
        .unwrap()
        .verification(sources.lock)
        .unwrap()
        .sync_rules_with(
            VerificationControl::unbounded(),
            |file| {
                let metadata = file.metadata()?;
                let index = identities
                    .iter()
                    .position(|&identity| identity == (metadata.dev(), metadata.ino()))
                    .ok_or_else(|| io::Error::other("unexpected file"))?;
                events.borrow_mut().push(files[index].clone());
                file.sync_all()
            },
            |directory| {
                events
                    .borrow_mut()
                    .push(directory.canonical_path().to_owned());
                sync_directory_controlled(directory.directory(), VerificationControl::unbounded())
            },
        )
        .unwrap();
    let count = count.finish_counts().unwrap();
    let worktrees = fixture.scratch.join("data/bindings/worktrees");
    let bindings = fixture.scratch.join("data/bindings");
    let rules = fixture.scratch.join("data/rules");
    let expected = std::iter::once(files[0].clone())
        .chain(parents(&worktrees).unwrap())
        .chain(std::iter::once(files[1].clone()))
        .chain(parents(&bindings).unwrap())
        .chain(parents(&worktrees).unwrap())
        .chain(std::iter::once(files[1].clone()))
        .chain(parents(&bindings).unwrap())
        .chain(parents(&worktrees).unwrap())
        .chain(std::iter::once(files[2].clone()))
        .chain(parents(&rules).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(*events.borrow(), expected);
    let mut output = io::stderr().lock();
    io::Write::write_fmt(
        &mut output,
        format_args!(
            "RULES_DURABILITY {} {} {}\n",
            count.directories,
            count.entries,
            expected.len()
        ),
    )
    .unwrap();
    sources.recheck().unwrap();
}

#[test]
fn source_rules_durability_stops_after_each_successful_effect_if_any_source_changes() {
    let total = {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        effect_components(&fixture).unwrap().len()
    };

    for stop in 1..=total {
        for kind in [
            super::super::super::SourceKind::Global,
            super::super::super::SourceKind::Repository,
            super::super::super::SourceKind::Baseline,
            super::super::super::SourceKind::Project,
        ] {
            let Some(fixture) = fixture().unwrap() else {
                return;
            };
            let discovery = fixture.discover(".").unwrap();
            let lock = fixture.lock(&discovery).unwrap();
            let binding = fixture.ordinary().unwrap();
            store(&lock, &binding).unwrap();
            let mut scope = BindingScope::select(&lock, discovery).unwrap();
            let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
            seed(&mut rules).unwrap();
            project(&binding, b"project").unwrap();
            let path = source_path(&fixture, &binding, kind);
            let mut sources = rules.collect_sources().unwrap();
            let effects = Cell::new(0);
            let changed = || -> io::Result<()> {
                effects.set(effects.get() + 1);
                if effects.get() == stop {
                    fs::write(&path, b"changed")?;
                }
                Ok(())
            };
            let result = sources
                .observations
                .as_mut()
                .unwrap()
                .verification(sources.lock)
                .unwrap()
                .sync_rules_with(
                    VerificationControl::unbounded(),
                    |file| {
                        file.sync_all()?;
                        changed()
                    },
                    |directory| {
                        sync_directory_controlled(
                            directory.directory(),
                            VerificationControl::unbounded(),
                        )?;
                        changed().map_err(IdentityError::from)
                    },
                );
            assert_eq!(effects.get(), stop);
            match result.unwrap_err() {
                RulesDurabilityError::Sources(SourcesError::Trusted {
                    kind: actual,
                    source: super::super::super::SourceSnapshotError::Changed,
                }) => assert_eq!(actual, kind),
                RulesDurabilityError::Sources(SourcesError::Project(
                    crate::filesystem::identity::project_source::ProjectSourceError::Changed,
                )) => assert_eq!(kind, super::super::super::SourceKind::Project),
                other => panic!("effect{stop}/{kind:?}: {other:?}"),
            }
        }
    }
}

#[test]
fn source_rules_durability_native_failure_beats_changed_sources_and_late_stop_at_every_effect() {
    let schedule = {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        effect_components(&fixture).unwrap()
    };

    for (index, expected) in schedule.into_iter().enumerate() {
        let stop = index + 1;
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let path = source_path(&fixture, &binding, super::super::super::SourceKind::Global);
        let mut sources = rules.collect_sources().unwrap();
        let effects = Cell::new(0);
        let cancel = CancellationToken::new();
        let effect = || -> io::Result<()> {
            effects.set(effects.get() + 1);
            if effects.get() == stop {
                fs::write(&path, b"changed")?;
                cancel.cancel();
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        };
        let result = sources
            .observations
            .as_mut()
            .unwrap()
            .verification(sources.lock)
            .unwrap()
            .sync_rules_with(
                VerificationControl::bounded(deadline(), &cancel),
                |_| effect(),
                |_| effect().map_err(IdentityError::from),
            );
        assert_eq!(effects.get(), stop);
        let RulesDurabilityError::Native(error) = result.unwrap_err() else {
            panic!("native failure must stay first at {stop}");
        };
        assert_eq!(
            error.to_string(),
            io::Error::from(io::ErrorKind::PermissionDenied).to_string()
        );
        assert_eq!(native_component(&error), Some(expected));
    }
}

#[test]
fn source_rules_durability_pending_parent_walk_cannot_release_a_changed_source_owner() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let path = source_path(&fixture, &binding, super::super::super::SourceKind::Global);
    let mut sources = rules.collect_sources().unwrap();
    let files = Cell::new(0);
    let directories = Cell::new(0);
    let queries = Cell::new(0);
    let result = sources
        .observations
        .as_mut()
        .unwrap()
        .verification(sources.lock)
        .unwrap()
        .sync_rules_with(
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 1175 {
                    fs::write(&path, b"changed").unwrap();
                }
            }),
            |_| {
                files.set(files.get() + 1);
                Ok(())
            },
            |_| {
                directories.set(directories.get() + 1);
                Ok(())
            },
        );
    assert!(matches!(
        result,
        Err(RulesDurabilityError::Sources(SourcesError::Trusted {
            kind: super::super::super::SourceKind::Global,
            ..
        }))
    ));
    assert!(queries.get() > 1175);
    assert_eq!(files.get(), 1);
    assert_eq!(directories.get(), 0);
}

#[test]
fn source_rules_durability_repeats_controls_and_permanently_invalidates_failed_attempts() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let total = Cell::new(0);
    rules
        .collect_sources()
        .unwrap()
        .sync_rules(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                total.set(total.get() + 1);
            },
        ))
        .unwrap();
    assert!(total.get() > 1175);
    for stop in [1, 291, 583, total.get()] {
        let mut sources = rules.collect_sources().unwrap();
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let error = sources
            .sync_rules(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    queries.set(queries.get() + 1);
                    if queries.get() == stop {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert_eq!(queries.get(), stop);
        let message = match error {
            RulesDurabilityError::Sources(error) => error.to_string(),
            RulesDurabilityError::Native(error) => error.to_string(),
        };
        assert!(message.ends_with(&VerificationError::Cancelled.to_string()));
        assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
    }
    for expired in [false, true] {
        let mut sources = rules.collect_sources().unwrap();
        let cancel = CancellationToken::new();
        if !expired {
            cancel.cancel();
        }
        let count = OpenCountScope::start().unwrap();
        let deadline = if expired {
            Instant::now().checked_sub(Duration::from_secs(1)).unwrap()
        } else {
            deadline()
        };
        let error = sources
            .sync_rules(VerificationControl::bounded(deadline, &cancel))
            .unwrap_err();
        let RulesDurabilityError::Sources(error) = error else {
            panic!("initial controls must stop the source guard");
        };
        assert_eq!(
            error.to_string(),
            if expired {
                VerificationError::TimedOut
            } else {
                VerificationError::Cancelled
            }
            .to_string()
        );
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
    }
}

#[test]
fn source_rules_durability_rejects_a_fresh_physical_parent_before_native_io() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let foreign = PrivateDirectory::open(
        lock.data(),
        std::ffi::OsStr::new("rules"),
        crate::filesystem::identity::protection::InvocationUser::capture(),
    )
    .unwrap();
    let plan = SourceAncestorPlan {
        owner: &foreign,
        target: ParentTarget::Rules,
        plan: OutsideAncestorPlan::collect_pending(
            foreign.outside(),
            VerificationControl::unbounded(),
        )
        .unwrap(),
    };
    let mut sources = rules.collect_sources().unwrap();
    for stopped in [false, true] {
        let cancel = CancellationToken::new();
        if stopped {
            cancel.cancel();
        }
        let mut inputs = sources
            .observations
            .as_mut()
            .unwrap()
            .verification(sources.lock)
            .unwrap();
        let count = OpenCountScope::start().unwrap();
        let error = inputs
            .check_plan(&plan, VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err();
        if stopped {
            assert_eq!(error.to_string(), VerificationError::Cancelled.to_string());
        } else {
            assert!(matches!(
                error,
                SourcesError::Lock(RulesLockError::Directory(_))
            ));
        }
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
    sources.recheck().unwrap();
}

fn native_component(error: &RulesLockError) -> Option<&'static str> {
    match error {
        RulesLockError::Scope(ScopeError::Association(AssociationError::Snapshot(
            ProtectedSnapshotError::File(_),
        ))) => Some("association-file"),
        RulesLockError::Scope(ScopeError::Association(AssociationError::Snapshot(
            ProtectedSnapshotError::Directory(_),
        ))) => Some("association-parent"),
        RulesLockError::Scope(ScopeError::Association(AssociationError::Lock(
            BindingLockError::File(_),
        ))) => Some("association-lock-file"),
        RulesLockError::Scope(ScopeError::Association(AssociationError::Lock(
            BindingLockError::Directory(_),
        ))) => Some("association-lock-parent"),
        RulesLockError::Scope(ScopeError::Lock(BindingLockError::File(_))) => {
            Some("scope-lock-file")
        }
        RulesLockError::Scope(ScopeError::Lock(BindingLockError::Directory(_))) => {
            Some("scope-lock-parent")
        }
        RulesLockError::File(_) => Some("rules-file"),
        RulesLockError::Directory(_) => Some("rules-parent"),
        _ => None,
    }
}

mod cost;
mod schedule;
use schedule::effect_components;
