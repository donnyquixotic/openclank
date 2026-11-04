use serde_json::{Value, json};

use super::*;

const RAW: &str = r#"{"version":1,"repository":"/repository","worktree":"/repository/linked","git":{"git_dir":"/repository/.git/worktrees/w","common_dir":"/repository/.git"}}"#;

fn binding(repository: &str, worktree: &str) -> RepositoryBinding {
    RepositoryBinding::new(
        repository.to_owned(),
        worktree.to_owned(),
        GitDirectories::new(
            "/repository/.git/worktrees/w".into(),
            "/repository/.git".into(),
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn repository_binding_keys_hash_exact_root_bytes_without_truncation() {
    let linked = binding("/repository", "/repository/linked");
    assert_eq!(linked.repository(), "/repository");
    assert_eq!(linked.worktree(), "/repository/linked");
    assert_eq!(linked.git().git_dir(), "/repository/.git/worktrees/w");
    assert_eq!(
        linked.repository_key().as_str(),
        "85b154a8f678e29076e92bbe4a18865b4b4905496ff8e4a12d7478b09c461579"
    );
    assert_eq!(
        linked.worktree_key().as_str(),
        "2781d870149f6a69a7cac81f4be80b702f048dfa3b123da23912f048e9a72651"
    );
    let other = binding("/repository", "/other-worktree");
    assert_eq!(linked.repository_key(), other.repository_key());
    assert_ne!(linked.worktree_key(), other.worktree_key());
    assert_ne!(linked, other);
    let unicode = binding("/Repository/é", "/Repository/é");
    assert_eq!(
        unicode.repository_key().as_str(),
        "e39f424a4464da27cf704eae6eeb3c548cfbbc6cbfd85a3bea64e4a66214668e"
    );
    assert_eq!(unicode.repository_key(), unicode.worktree_key());
}

fn assert_invalid(raw: &[u8]) {
    let error = RepositoryBinding::decode(raw).unwrap_err();
    assert_eq!(error, BindingDecodeError::Invalid);
    assert_eq!(error.to_string(), "invalid repository binding document");
    assert_eq!(format!("{error:?}"), "Invalid");
}

#[test]
fn repository_binding_wire_requires_exact_objects_version_and_members() {
    let expected = binding("/repository", "/repository/linked");
    assert_eq!(serde_json::to_string(&expected).unwrap(), RAW);
    assert_eq!(RepositoryBinding::decode(RAW.as_bytes()).unwrap(), expected);
    let mut non_utf8 = RAW.as_bytes().to_vec();
    non_utf8[RAW.find("/repository").unwrap() + 1] = 0xff;
    assert_invalid(&non_utf8);
    let value: Value = serde_json::from_str(RAW).unwrap();
    for root in [
        Value::Null,
        json!(true),
        json!(3),
        json!("text"),
        json!([]),
        json!([1, "/repository", "/repository/linked", value["git"]]),
    ] {
        assert_invalid(&serde_json::to_vec(&root).unwrap());
    }
    for (pointer, bad) in [
        ("/version", json!(0)),
        ("/version", json!(2)),
        ("/version", json!(1.0)),
        ("/version", json!("fixture-key-0123456789")),
        ("/repository", Value::Null),
        ("/worktree", json!(3)),
        ("/git", Value::Null),
        ("/git", json!(["g", "c"])),
        ("/git/git_dir", json!(false)),
        ("/git/common_dir", Value::Null),
    ] {
        let mut invalid = value.clone();
        *invalid.pointer_mut(pointer).unwrap() = bad;
        assert_invalid(&serde_json::to_vec(&invalid).unwrap());
    }
    for field in ["version", "repository", "worktree", "git"] {
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert_invalid(&serde_json::to_vec(&missing).unwrap());
        let duplicate = RAW.replacen(
            &format!("\"{field}\":"),
            &format!("\"{field}\":{},\"{field}\":", value[field]),
            1,
        );
        assert_invalid(duplicate.as_bytes());
    }
    for field in ["git_dir", "common_dir"] {
        let mut missing = value.clone();
        missing["git"].as_object_mut().unwrap().remove(field);
        assert_invalid(&serde_json::to_vec(&missing).unwrap());
        let duplicate = RAW.replacen(
            &format!("\"{field}\":"),
            &format!("\"{field}\":{},\"{field}\":", value["git"][field]),
            1,
        );
        assert_invalid(duplicate.as_bytes());
    }
    for pointer in ["", "/git"] {
        let mut unknown = value.clone();
        unknown.pointer_mut(pointer).unwrap()["fixture-key-0123456789"] = json!("unknown");
        assert_invalid(&serde_json::to_vec(&unknown).unwrap());
    }
}

#[test]
fn repository_binding_document_and_path_bounds_count_utf8_bytes() {
    let expected = RepositoryBinding::decode(RAW.as_bytes()).unwrap();
    let mut padded = RAW.as_bytes().to_vec();
    padded.resize(MAX_REPOSITORY_BINDING_BYTES, b' ');
    assert_eq!(RepositoryBinding::decode(&padded).unwrap(), expected);
    padded.push(b' ');
    assert_eq!(
        RepositoryBinding::decode(&padded),
        Err(BindingDecodeError::TooLarge)
    );
    assert_invalid(b"");
    let edge = format!("/{}a", "é".repeat(2047));
    assert_eq!(edge.len(), 4096);
    let valid = binding(&edge, &edge);
    let encoded = serde_json::to_vec(&valid).unwrap();
    assert_eq!(RepositoryBinding::decode(&encoded).unwrap(), valid);
    for invalid in [
        String::new(),
        "é".repeat(2049),
        "a\0b".into(),
        "a\rb".into(),
        "a\nb".into(),
    ] {
        for (repository, worktree) in [(invalid.as_str(), "/w"), ("/r", invalid.as_str())] {
            assert_eq!(
                RepositoryBinding::new(repository.into(), worktree.into(), expected.git().clone()),
                Err(IdentityPathError)
            );
            let mut raw: Value = serde_json::from_str(RAW).unwrap();
            raw["repository"] = json!(repository);
            raw["worktree"] = json!(worktree);
            assert_invalid(&serde_json::to_vec(&raw).unwrap());
        }
    }
}

#[test]
fn repository_binding_preserves_the_entire_tuple_without_current_revalidation() {
    let base = binding("/repository", "/repository/linked");
    for (repository, worktree, git_dir, common_dir) in [
        (
            "/other",
            base.worktree(),
            base.git().git_dir(),
            base.git().common_dir(),
        ),
        (
            base.repository(),
            "/other",
            base.git().git_dir(),
            base.git().common_dir(),
        ),
        (
            base.repository(),
            base.worktree(),
            "/other",
            base.git().common_dir(),
        ),
        (
            base.repository(),
            base.worktree(),
            base.git().git_dir(),
            "/other",
        ),
    ] {
        let other = RepositoryBinding::new(
            repository.into(),
            worktree.into(),
            GitDirectories::new(git_dir.into(), common_dir.into()).unwrap(),
        )
        .unwrap();
        assert_ne!(base, other);
    }
    let represented = binding("relative/../fixture-key-0123456789", "/missing/worktree");
    let encoded = serde_json::to_vec(&represented).unwrap();
    let decoded = RepositoryBinding::decode(&encoded).unwrap();
    assert_eq!(decoded, represented);
    assert_eq!(decoded.repository(), "relative/../fixture-key-0123456789");
    assert_eq!(decoded.repository_key(), represented.repository_key());
}
