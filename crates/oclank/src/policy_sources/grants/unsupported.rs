use super::*;
use oclank_core::record::SandboxKind;
use serde_json::json;

#[test]
fn unsupported_scope_returns_an_error_without_creating_source_files() {
    let scratch = crate::fixture::Scratch::created("unsupported-grant-scope");
    let path = scratch.to_str().unwrap();
    let data = scratch.join("data");
    let records = [serde_json::from_value(json!({
        "seq":1, "at":"2026-11-10T00:00:00.000Z", "type":"header",
        "schema":1, "session":"019a6d0e-7c00-7000-8000-000000000001",
        "segment":1, "previous":null, "first_seq":1,
        "created_at":"2026-11-10T00:00:00.000Z", "oclank":"0.1.0",
        "repository":path, "worktree":path,
        "branch":null, "parent":null, "title":null
    }))
    .unwrap()];
    let sandbox = SandboxState {
        available: false,
        kind: SandboxKind::None,
        reason: None,
    };
    let redactor = Redactor::new();
    let stores = Stores {
        data: &data,
        redactor: &redactor,
        mode: PermissionMode::Ask,
        sandbox: &sandbox,
    };
    let Err(error) = stores.for_session(&records, &records) else {
        panic!("unsupported scope selected a grant store")
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        error.get_ref().unwrap().downcast_ref::<ScopeFailure>(),
        Some(ScopeFailure::Mismatch)
    ));
    assert!(!data.exists());
}
