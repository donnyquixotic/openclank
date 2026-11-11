use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::policy_sources::{Scope, start};
use oclank_core::record::{PermissionMode, SandboxKind, SandboxState};
use oclank_core::redact::Redactor;

fn invoke(
    reads: &dyn ReadBackend,
    exclusions: &SecretExclusions,
    tool: ReadTool,
    value: &serde_json::Value,
) -> Result<String, String> {
    let call = tool.validate(value.as_object().unwrap()).unwrap();
    match reads.prepare(&call, exclusions, &stop()) {
        Prepared::Excluded => Err(EXCLUDED.into()),
        Prepared::Ready(read) => read.run(&stop()).map_err(|error| error.to_string()),
    }
}

#[test]
fn loaded_initial_exclusions_reach_guidance_reads_lists_search_and_aliases() {
    let Some((scratch, _)) = repository(&[
        ("AGENTS.md", b"\xff"),
        ("private/secret.txt", b"hidden-canary\n"),
        ("ordinary.txt", b"public-canary\n"),
    ]) else {
        return;
    };
    let work = fs::canonicalize(scratch.join("work")).unwrap();
    let data = scratch.join("data");
    fs::create_dir_all(data.join("rules")).unwrap();
    fs::write(
        data.join("rules/global.toml"),
        "version=1\nsecret_exclusions=['AGENTS.md','private/**']\n",
    )
    .unwrap();
    symlink("private/secret.txt", work.join("innocent.txt")).unwrap();
    let scope = Scope {
        repository: work.to_str().unwrap(),
        worktree: work.to_str().unwrap(),
    };
    let loaded = start::load(
        &data,
        Some(&scope),
        PermissionMode::Ask,
        &SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
        &Redactor::new(),
        |_, _| panic!("no Project restriction loss"),
    )
    .unwrap();
    let selection =
        Selection::Repository(RepositoryDiscovery::within_fixture(&work, &scratch).unwrap());
    let exclusions = loaded.policy.secret_exclusions.unwrap();
    let opened = open(&selection, &data);
    let reads = opened.reads.unwrap();
    assert_eq!(
        reads.turn_guidance(&exclusions, &stop()).unwrap(),
        "1 guidance source(s) omitted.\n"
    );
    for path in ["private/secret.txt", "innocent.txt"] {
        assert_eq!(
            invoke(
                reads.as_ref(),
                &exclusions,
                ReadTool::Read,
                &serde_json::json!({"path":path})
            )
            .unwrap_err(),
            EXCLUDED
        );
    }
    let listed = invoke(
        reads.as_ref(),
        &exclusions,
        ReadTool::List,
        &serde_json::json!({"path":"private"}),
    )
    .unwrap_err();
    assert_eq!(listed, EXCLUDED);
    let searched = invoke(
        reads.as_ref(),
        &exclusions,
        ReadTool::Grep,
        &serde_json::json!({"pattern":"canary"}),
    )
    .unwrap();
    assert!(searched.contains("public-canary"), "{searched}");
    assert!(!searched.contains("hidden-canary"), "{searched}");
    assert!(!data.join("bindings").exists());
}

#[test]
fn plain_file_tools_exclude_the_data_identity_and_its_aliases() {
    let Some((scratch, _)) = repository(&[("ordinary.txt", b"public")]) else {
        return;
    };
    let work = scratch.join("work");
    fs::remove_dir_all(work.join(".git")).unwrap();
    let data = work.join("state");
    crate::filesystem::create_data_directory(&data).unwrap();
    fs::write(data.join("secret.txt"), "hidden-canary").unwrap();
    symlink("state", work.join("alias")).unwrap();
    let selection = Selection::Plain(DirectoryIdentity::open(&work).unwrap());
    let opened = open(&selection, &data);
    let reads = opened.reads.unwrap();
    let exclusions = SecretExclusions::default();
    assert!(opened.writes.is_some());
    for path in ["state/secret.txt", "alias/secret.txt"] {
        assert!(
            invoke(
                reads.as_ref(),
                &exclusions,
                ReadTool::Read,
                &serde_json::json!({"path":path})
            )
            .is_err()
        );
    }
    let listed = invoke(
        reads.as_ref(),
        &exclusions,
        ReadTool::List,
        &serde_json::json!({"path":"."}),
    )
    .unwrap();
    assert!(!listed.contains("state"), "{listed}");
    assert!(!listed.contains("alias"), "{listed}");
    let searched = invoke(
        reads.as_ref(),
        &exclusions,
        ReadTool::Grep,
        &serde_json::json!({"pattern":"canary"}),
    )
    .unwrap();
    assert!(!searched.contains("hidden-canary"), "{searched}");
    assert!(!data.join("bindings").exists());
}
