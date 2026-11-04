use super::*;
use crate::record::sim::SimFs;
use crate::record::{NewSession, WriteError, Writer};
use crate::redact::Redactor;
use serde_json::json;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn raw_header(git: Option<&str>) -> String {
    let mut raw = json!({"seq":1,"at":"t","type":"header","schema":1,
        "session":"019a6d0e-7c00-7000-8000-000000000001","segment":1,
        "first_seq":1,"created_at":"t","oclank":"v",
        "repository":"/missing/repo","worktree":"/missing/repo"})
    .to_string();
    if let Some(git) = git {
        raw.pop();
        write!(raw, ",\"git\":{git}}}").unwrap();
    }
    raw
}

#[test]
fn git_identity_preserves_absence_and_refuses_non_object_or_duplicate_evidence() {
    let old: Record = serde_json::from_str(&raw_header(None)).unwrap();
    assert!(serde_json::to_value(old).unwrap().get("git").is_none());
    let valid = r#"{"git_dir":"relative/.git","common_dir":"/missing/.git","future":null}"#;
    let record: Record = serde_json::from_str(&raw_header(Some(valid))).unwrap();
    let encoded = serde_json::to_string(&record).unwrap();
    assert_eq!(serde_json::from_str::<Record>(&encoded).unwrap(), record);
    for invalid in [
        "null",
        "[]",
        "true",
        r#"["a","b"]"#,
        "{}",
        r#"{"git_dir":"a"}"#,
        r#"{"common_dir":"b"}"#,
        r#"{"git_dir":null,"common_dir":"b"}"#,
        r#"{"git_dir":3,"common_dir":"b"}"#,
        r#"{"git_dir":"a","common_dir":{}}"#,
        r#"{"git_dir":"a","git_dir":"a","common_dir":"b"}"#,
        r#"{"git_dir":"a","common_dir":"b","common_dir":"c"}"#,
    ] {
        assert!(
            serde_json::from_str::<Record>(&raw_header(Some(invalid))).is_err(),
            "{invalid}"
        );
    }
    let duplicate =
        raw_header(Some(valid)).replacen("\"git\":", &format!("\"git\":{valid},\"git\":"), 1);
    assert!(serde_json::from_str::<Record>(&duplicate).is_err());
}

#[test]
fn git_identity_bounds_encoded_bytes_and_does_not_normalize_history() {
    let edge = "é".repeat(MAX_IDENTITY_PATH_BYTES / 2);
    let directories = GitDirectories::new(edge.clone(), edge.clone()).unwrap();
    assert_eq!(directories.git_dir(), edge);
    assert_eq!(directories.common_dir(), edge);
    for invalid in [
        String::new(),
        "é".repeat(2049),
        "x".repeat(4097),
        "a\0b".into(),
        "a\rb".into(),
        "a\nb".into(),
    ] {
        for (git, common) in [(invalid.clone(), "ok".into()), ("ok".into(), invalid)] {
            assert_eq!(
                GitDirectories::new(git.clone(), common.clone()),
                Err(IdentityPathError)
            );
            let raw = json!({"git_dir":git,"common_dir":common}).to_string();
            let error = serde_json::from_str::<GitDirectories>(&raw).unwrap_err();
            assert!(!error.to_string().contains("a\\nb"));
        }
    }
    let raw = r#"{"git_dir":"x/../fixture-key-0123456789","common_dir":"relative/.git"}"#;
    let historical: GitDirectories = serde_json::from_str(raw).unwrap();
    assert_eq!(historical.git_dir(), "x/../fixture-key-0123456789");
    assert_eq!(serde_json::to_string(&historical).unwrap(), raw);
}

fn session() -> NewSession {
    NewSession {
        id: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap(),
        repository: "/missing/repo".into(),
        worktree: "/missing/repo".into(),
        git: Some(
            GitDirectories::new("/missing/repo/.git".into(), "/missing/repo/.git".into()).unwrap(),
        ),
        branch: None,
        parent: None,
    }
}

#[test]
fn fresh_git_identity_is_screened_and_refused_before_any_session_io() {
    for field in 0..4 {
        let mut new = session();
        let key = "/fixture-key-0123456789";
        match field {
            0 => new.repository = key.into(),
            1 => new.worktree = key.into(),
            2 => new.git = Some(GitDirectories::new(key.into(), "ok".into()).unwrap()),
            3 => new.git = Some(GitDirectories::new("ok".into(), key.into()).unwrap()),
            _ => unreachable!(),
        }
        let mut redactor = Redactor::new();
        redactor.add_known_value(key).unwrap();
        assert_creation_refused(new, redactor, |e| {
            matches!(e, WriteError::CredentialInExecutable)
        });
    }
    for invalid in [
        String::new(),
        "x".repeat(4097),
        "a\0b".into(),
        "a\rb".into(),
        "a\nb".into(),
    ] {
        for field in 0..2 {
            let mut new = session();
            if field == 0 {
                new.repository = invalid.clone();
            } else {
                new.worktree = invalid.clone();
            }
            assert_creation_refused(new, Redactor::new(), |e| {
                matches!(e, WriteError::InvalidIdentityPath(_))
            });
        }
    }
}

fn assert_creation_refused(
    new: NewSession,
    redactor: Redactor,
    expected: impl Fn(&WriteError) -> bool,
) {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    let before = fs.snapshot();
    let steps = fs.steps();
    let result = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        Layout::new(PathBuf::from("/data/sessions/git")),
        new,
    );
    let error = result.err().unwrap();
    assert!(expected(&error), "{error}");
    assert_eq!(fs.steps(), steps);
    assert_eq!(fs.snapshot(), before);
}

#[test]
fn git_identity_creation_rotation_and_historical_reuse_preserve_paths_verbatim() {
    let fs = SimFs::new();
    fs.put_dir(Path::new("/data/sessions"));
    let layout = Layout::new(PathBuf::from("/data/sessions/git"));
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(Redactor::new()),
        layout.clone(),
        session(),
    )
    .unwrap();
    writer.rotate().unwrap();
    drop(writer);
    let mut redactor = Redactor::new();
    redactor.add_known_value("/missing/repo/.git").unwrap();
    let mut opened =
        crate::record::open(Arc::new(fs.crash(0)), Arc::new(redactor), layout).unwrap();
    let expected = serde_json::to_value(session().git.unwrap()).unwrap();
    for record in &opened.records {
        let value = serde_json::to_value(record).unwrap();
        match &record.body {
            RecordBody::Header(_) => assert_eq!(value["git"], expected),
            RecordBody::SegmentClosed(_) => assert_eq!(value["next_header"]["git"], expected),
            _ => {}
        }
    }
    opened.writer.rotate().unwrap();
}
