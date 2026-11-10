use std::cell::Cell;

use super::*;
use crate::fixture::Scratch;
use crate::policy_sources::Scope;
use std::fs;

fn bytes(texts: [&str; 4]) -> Collected {
    Collected {
        sources: texts.map(|text| Some(format!("version=1\n{text}").into_bytes())),
    }
}

fn validate(texts: [&str; 4]) -> Result<Validated, LoadError> {
    Validated::collect(bytes(texts), &Redactor::new(), |_, _| {
        Ok(LiteralProjection::Absent)
    })
}

fn sandbox() -> SandboxState {
    SandboxState {
        available: false,
        kind: oclank_core::record::SandboxKind::None,
        reason: None,
    }
}

#[test]
fn candidate_order_floor_cap_and_held_exclusions_are_exact() {
    let global = "protected_paths=['global','global']\nsecret_exclusions=['private/**']\n[[rule]]\nname='global'\nexecutable='./g'\neffect='execute'\n[[deny]]\nname='global'\nexecutable='./g'";
    let repo = "protected_paths=['repository']\nsecret_exclusions=['other/**']\n[[rule]]\nname='repo'\nexecutable='./r'\neffect='execute'\n[[deny]]\nname='repo'\nexecutable='./r'";
    let baseline = "protected_paths=['baseline']\nmax_mode='read-only'\n[[deny]]\nname='baseline'\nexecutable='./b'";
    let project = "protected_paths=['project']\nmax_mode='ask'\nrule=[]\nsecret_exclusions=[]\n[[deny]]\nname='project'\nexecutable='./p'";
    let validated = validate([global, repo, baseline, project]).unwrap();
    let held = SecretExclusions::from_source(["retained/**"], &Redactor::new()).unwrap();
    let candidate = validated
        .candidate(PermissionMode::FullAuto, sandbox(), &held)
        .unwrap();
    assert_eq!(candidate.mode, PermissionMode::Ask);
    assert_eq!(
        candidate
            .rules
            .iter()
            .map(|rule| rule.0["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["repo", "global"]
    );
    assert_eq!(candidate.deny_rules.len(), 15);
    assert_eq!(candidate.deny_rules[12].0["name"], "global");
    assert_eq!(candidate.deny_rules[13].0["name"], "repo");
    assert_eq!(candidate.deny_rules[14].0["name"], "project");
    assert_eq!(
        candidate.protected_paths,
        ["global", "global", "repository", "project"]
    );
    assert_eq!(
        candidate.secret_exclusions.unwrap(),
        SecretExclusions::from_source(["other/**", "private/**", "retained/**"], &Redactor::new())
            .unwrap()
    );
    assert_eq!(
        validated.get(SourceKind::Baseline).unwrap().deny[0].0["name"],
        "baseline"
    );
    assert_eq!(
        validated
            .get(SourceKind::Project)
            .unwrap()
            .ignored_project_keys,
        ["rule", "secret_exclusions"]
    );
    assert_eq!(
        validated
            .candidate(PermissionMode::ReadOnly, sandbox(), &held)
            .unwrap()
            .mode,
        PermissionMode::ReadOnly
    );
}

#[test]
fn every_source_literal_is_classified_once_and_inactive_rules_stay() {
    let text = "[[deny]]\nname='inactive'\nexecutable='/missing/tool'\n[[deny]]\nname='active'\nexecutable='/alias/tool'";
    let calls = Cell::new(0);
    let validated = Validated::collect(bytes([text; 4]), &Redactor::new(), |selector, _| {
        calls.set(calls.get() + 1);
        Ok(if selector.as_str() == "/missing/tool" {
            LiteralProjection::Absent
        } else {
            LiteralProjection::Present("/canonical/tool".to_owned())
        })
    })
    .unwrap();
    assert_eq!(calls.get(), 8);
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        let source = validated.get(kind).unwrap();
        assert_eq!(source.deny.len(), 2);
        assert_eq!(source.inactive.len(), 1);
        assert_eq!(source.deny[0].0["executable"], "/missing/tool");
        assert_eq!(source.deny[1].0["executable"], "/canonical/tool");
    }
    assert_eq!(
        validated
            .candidate(PermissionMode::Ask, sandbox(), &SecretExclusions::default())
            .unwrap()
            .deny_rules
            .len(),
        18
    );
}

#[test]
fn source_and_effective_bounds_charge_defaults_duplicates_and_held_entries() {
    let rule = "[[rule]]\nname='duplicate'\nexecutable='./bin/*'\neffect='execute'\n";
    let large = rule.repeat(900);
    let validated = validate([&large, "", "", ""]).unwrap();
    assert_eq!(validated.get(SourceKind::Global).unwrap().rules.len(), 900);
    assert!(
        validated
            .candidate(PermissionMode::Ask, sandbox(), &SecretExclusions::default())
            .is_err()
    );
    let empty = validate(["", "", "", ""]).unwrap();
    assert!(
        empty
            .candidate(PermissionMode::Ask, sandbox(), &SecretExclusions::default())
            .is_ok()
    );
    let patterns = (0..60)
        .map(|index| format!("{index}{}", "x".repeat(4000)))
        .collect::<Vec<_>>();
    let held = SecretExclusions::from_source(patterns.iter().map(String::as_str), &Redactor::new())
        .unwrap();
    assert!(
        empty
            .candidate(PermissionMode::Ask, sandbox(), &held)
            .is_err()
    );
}

#[test]
fn a_complete_native_pass_keeps_absence_and_refuses_invalid_project() {
    let scratch = Scratch::created("source-candidate");
    let root = fs::canonicalize(&scratch).unwrap();
    let data = root.join("data");
    let work = root.join("work");
    fs::create_dir(&data).unwrap();
    fs::create_dir(&work).unwrap();
    let scope = Scope {
        repository: work.to_str().unwrap(),
        worktree: work.to_str().unwrap(),
    };
    let source = Collected::read(&data, Some(&scope))
        .unwrap()
        .validate(Some(&scope), &Redactor::new())
        .unwrap();
    assert!(source.get(SourceKind::Baseline).is_none());
    assert_eq!(
        source
            .candidate(PermissionMode::Ask, sandbox(), &SecretExclusions::default())
            .unwrap()
            .rules,
        []
    );
    fs::create_dir(work.join(".oclank")).unwrap();
    fs::write(work.join(".oclank/config.toml"), "max_mode='typo'").unwrap();
    assert!(
        Collected::read(&data, Some(&scope))
            .unwrap()
            .validate(Some(&scope), &Redactor::new())
            .is_err()
    );
    fs::write(
        work.join(".oclank/config.toml"),
        "max_mode='read-only'\n[[deny]]\nname='project'\nexecutable='./bin/*'",
    )
    .unwrap();
    let source = Collected::read(&data, Some(&scope))
        .unwrap()
        .validate(Some(&scope), &Redactor::new())
        .unwrap();
    assert_eq!(
        source
            .candidate(
                PermissionMode::FullAuto,
                sandbox(),
                &SecretExclusions::default()
            )
            .unwrap()
            .mode,
        PermissionMode::ReadOnly
    );
}
