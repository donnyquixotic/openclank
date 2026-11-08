use super::*;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::frame::PendingVerification;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::rules_lock::sources::{SourceKind, SourcesError};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::Cell;
use std::fs;

#[test]
fn source_pending_io_checks_all_original_sources_at_every_write_readback_and_sync_cut() {
    for present in [false, true] {
        for writing in [false, true] {
            for cut in 1..=if writing { 7 } else { 12 } {
                for kind in [
                    SourceKind::Global,
                    SourceKind::Repository,
                    SourceKind::Baseline,
                    SourceKind::Project,
                ] {
                    let Some(fixture) = Fixture::new().unwrap() else {
                        assert!(
                            std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE")
                                .is_none()
                        );
                        return;
                    };
                    let binding = fixture.ordinary().unwrap();
                    let discovery = fixture.discover(".").unwrap();
                    let lock = fixture.lock(&discovery).unwrap();
                    store(&lock, &binding).unwrap();
                    let mut scope = BindingScope::select(&lock, discovery).unwrap();
                    let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
                    if present {
                        seed(&mut rules).unwrap();
                    }
                    project(&binding, b"project").unwrap();
                    let mut sources = rules.collect_sources().unwrap();
                    let pending = sources
                        .create_pending(std::ffi::OsStr::new(".pending-io"))
                        .unwrap();
                    let calls = Cell::new(0);
                    let mut guard = |pending: PendingVerification<'_>| {
                        calls.set(calls.get() + 1);
                        if calls.get() == cut {
                            fs::write(source_path(&fixture, &binding, kind), b"changed").unwrap();
                        }
                        sources
                            .recheck_preparation(Some(pending))
                            .map_err(ReplacementError::from)
                    };
                    let error = if writing {
                        PendingSourceSnapshot::write_for_sources(
                            pending,
                            b"proposed".to_vec(),
                            &mut guard,
                        )
                        .err()
                        .unwrap()
                    } else {
                        let written =
                            PendingSourceSnapshot::write_new(pending, b"proposed".to_vec())
                                .unwrap();
                        written.sync_for_sources(&mut guard).err().unwrap()
                    };
                    match error {
                        ReplacementError::Sources(SourcesError::Trusted {
                            kind: changed, ..
                        }) => assert_eq!(changed, kind),
                        ReplacementError::Sources(SourcesError::Project(_)) => {
                            assert_eq!(kind, SourceKind::Project);
                        }
                        error => panic!("unexpected operation cause: {error:?}"),
                    }
                    assert_eq!(calls.get(), cut);
                    assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
                    let bytes = fs::read(fixture.scratch.join("data/rules/.pending-io")).unwrap();
                    assert_eq!(
                        bytes.as_slice(),
                        if writing && cut <= 2 {
                            b"".as_slice()
                        } else {
                            b"proposed".as_slice()
                        }
                    );
                }
            }
        }
    }
}
