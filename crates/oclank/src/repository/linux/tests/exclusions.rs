use super::*;

fn exclusions(patterns: &[&str]) -> SecretExclusions {
    SecretExclusions::new(patterns.iter().map(|pattern| pattern.parse().unwrap()))
}

fn call(tool: ReadTool, value: &serde_json::Value) -> ReadCall {
    tool.validate(value.as_object().unwrap()).unwrap()
}

fn run(
    reads: &RepositoryReads,
    call: &ReadCall,
    exclusions: &SecretExclusions,
) -> Result<String, String> {
    match reads.prepare(call, exclusions, &stop()) {
        Prepared::Excluded => Err(EXCLUDED.into()),
        Prepared::Ready(read) => read.run(&stop()).map_err(|error| error.to_string()),
    }
}

#[test]
fn call_inputs_control_read_list_search_guidance_and_alias_filtering() {
    let Some((scratch, reads)) = repository(&[
        ("AGENTS.md", b"root-guidance-canary"),
        ("vault/file.txt", b"hidden-canary"),
        ("public.txt", b"public-canary"),
    ]) else {
        return;
    };
    symlink("vault/file.txt", scratch.join("work/alias.txt")).unwrap();
    let held = exclusions(&["vault/**", "AGENTS.md"]);
    let empty = SecretExclusions::default();
    let public = call(ReadTool::Read, &serde_json::json!({"path":"public.txt"}));
    let first = run(&reads, &public, &held).unwrap();
    assert!(!first.contains("root-guidance-canary"), "{first}");
    for path in ["vault/file.txt", "alias.txt"] {
        let call = call(ReadTool::Read, &serde_json::json!({"path":path}));
        assert_eq!(run(&reads, &call, &held).unwrap_err(), EXCLUDED);
        assert!(
            run(&reads, &call, &empty)
                .unwrap()
                .contains("hidden-canary")
        );
    }
    let list = call(ReadTool::List, &serde_json::json!({}));
    let grep = call(ReadTool::Grep, &serde_json::json!({"pattern":"canary"}));
    for call in [&list, &grep] {
        let filtered = run(&reads, call, &held).unwrap();
        assert!(!filtered.contains("vault"), "{filtered}");
        assert!(!filtered.contains("hidden-canary"), "{filtered}");
        assert!(run(&reads, call, &empty).unwrap().contains("vault"));
    }
    assert_eq!(
        reads.turn_guidance(&held, &stop()).unwrap(),
        "1 guidance source(s) omitted.\n"
    );
    assert!(
        reads
            .turn_guidance(&empty, &stop())
            .unwrap()
            .contains("root-guidance-canary")
    );
}

#[test]
fn prepared_traversal_keeps_its_snapshot_after_another_call_uses_different_inputs() {
    let Some((_scratch, reads)) = repository(&[
        ("vault/file.txt", b"hidden-canary"),
        ("public.txt", b"public"),
    ]) else {
        return;
    };
    let list = call(ReadTool::List, &serde_json::json!({}));
    let held = exclusions(&["vault/**"]);
    let Prepared::Ready(prepared) = reads.prepare(&list, &held, &stop()) else {
        panic!("root list is permitted");
    };
    assert!(
        run(&reads, &list, &SecretExclusions::default())
            .unwrap()
            .contains("vault")
    );
    let earlier = prepared.run(&stop()).unwrap();
    assert!(!earlier.contains("vault"), "{earlier}");
}
