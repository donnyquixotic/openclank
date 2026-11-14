//! Ordinary shell steps consume actual current-source allows without adding prompt authority.

use super::*;
mod fixture;
mod regressions;
use crate::permissions::{LiteralProjection, SourceEnvelope, SourceKind};
use crate::record::ErrorClass;
use fixture::{Case, When};

fn source(text: &str) -> (Policy, CommandRules) {
    source_active(text, true)
}

fn source_active(text: &str, active: bool) -> (Policy, CommandRules) {
    let projected = SourceEnvelope::parse(SourceKind::Global, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&Redactor::new())
        .unwrap()
        .project_literals(&Redactor::new(), |literal, _| {
            Ok::<_, ()>(if active {
                LiteralProjection::Present(literal.as_str().to_owned())
            } else {
                LiteralProjection::Absent
            })
        })
        .unwrap();
    let mut policy = crate::permissions::builtin_policy(PermissionMode::Ask, policy().sandbox);
    policy.rules = projected.rules.clone();
    policy.deny_rules.extend(projected.deny.clone());
    policy.protected_paths = projected.protected_paths.clone();
    policy.secret_exclusions = projected.secret_exclusions.clone();
    let commands = CommandRules::from_sources(Some(&projected), None, None).unwrap();
    (policy, commands)
}

#[test]
fn an_ordinary_headless_step_runs_a_current_source_allow_without_prompt() {
    let fs = SimFs::new();
    let spawned = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[("allowed", "shell", r#"{"argv":["native"],"timeout_s":5}"#)]),
        reply("done"),
    ]));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    let (policy, commands) =
        source("version=1\n[[rule]]\nname='native'\nexecutable='/native'\neffect='write'");
    config.policy = policy;
    config.commands = commands;
    config.shell = Some(Arc::new(Backend {
        fs: fs.clone(),
        spawned: Arc::clone(&spawned),
        result: 0,
        during_prepare: None,
    }));
    let (sender, receiver) = mpsc::channel(16);
    sender
        .try_send(Command::Submit(crate::frontend::Submission {
            text: "go".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Stdin,
        }))
        .unwrap();
    drop(sender);
    let records = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&records);
    let session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| {
            if let EventKind::Record(appended) = event.kind {
                seen.lock().unwrap().push(appended.record.body);
            }
        }),
    )
    .unwrap();
    block_on(session.run(receiver, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    let records = records.lock().unwrap();
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ApprovalRequested(_) | RecordBody::ApprovalAnswered(_)
    )));
    let decision = records
        .iter()
        .find_map(|record| {
            if let RecordBody::PermissionDecided(decision) = record {
                Some(decision)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(decision.decision, Decision::Allow);
    assert_eq!(
        decision.rule,
        Some(Some(RuleRef {
            policy: decision.policy,
            index: 0
        }))
    );
    assert!(records.iter().any(
        |record| matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Ok)
    ));
}

const RULE: &str = "version=1\n[[rule]]\nname='native'\nexecutable='/native'\neffect='write'\npositionals={max=8,paths='worktree'}";

fn decisions(run: &fixture::Run) -> Vec<&PermissionDecided> {
    run.records
        .iter()
        .filter_map(|record| {
            if let RecordBody::PermissionDecided(decision) = record {
                Some(decision)
            } else {
                None
            }
        })
        .collect()
}
fn no_intent(run: &fixture::Run) {
    assert_eq!(run.spawned, 0);
    assert!(!run.records.iter().any(|record| matches!(
        record,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
}

#[test]
fn a_selected_snapshot_rule_controls_reference_environment_timeout_and_transient_display() {
    let case = Case::new(
        "version=1\n[[rule]]\nname='first'\nexecutable='/native'\neffect='write'\nenv={pass=['FIRST']}\ntimeout_s=2\n[[rule]]\nname='second'\nexecutable='/native'\neffect='write'\nenv={pass=['SECOND']}\ntimeout_s=1",
    );
    let run = case.run();
    assert_eq!(run.spawned, 1);
    assert_eq!(run.prepared, 1);
    assert_eq!(
        run.configured,
        [(vec!["FIRST".into()], Duration::from_secs(2))]
    );
    assert_eq!(run.changes.len(), 1);
    assert!(run.changes[0].contains("Not sandboxed"));
    let decisions = decisions(&run);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].decision, Decision::Allow);
    assert_eq!(
        decisions[0].rule,
        Some(Some(RuleRef {
            policy: decisions[0].policy,
            index: 0
        }))
    );
    assert!(!run.records.iter().any(|record| matches!(
        record,
        RecordBody::ApprovalRequested(_) | RecordBody::ApprovalAnswered(_)
    )));
    assert!(run.records.iter().any(|record|matches!(record,RecordBody::ToolIntent(intent) if intent.timeout_ms==2000 && matches!(&intent.args,Spill::Inline(args) if args["timeout_s"]==5))));
}

#[test]
fn path_protection_limits_write_and_execute_rules_without_forbidding_read_rules() {
    for effect in ["read", "write", "execute"] {
        let text = RULE.replace("effect='write'", &format!("effect='{effect}'"));
        let text = text.replacen("version=1", "version=1\nprotected_paths=['kept/**']", 1);
        let (policy, commands) = source(&text);
        let mut case = Case::from_loaded(policy, commands);
        case.argv = vec!["native".into(), "kept/file".into()];
        let run = case.run();
        assert_eq!(run.spawned, usize::from(effect == "read"));
        assert_eq!(
            decisions(&run)[0].decision,
            if effect == "read" {
                Decision::Allow
            } else {
                Decision::Ask
            }
        );
    }
}

#[test]
fn outside_git_and_unavailable_paths_cannot_authorize_a_write() {
    for path in [
        "/outside/file",
        ".oclank/config.toml",
        ".oclank/worktrees/child",
        "meta/file",
        "loop",
    ] {
        let mut case = Case::new(RULE);
        case.argv.push(path.into());
        if path == "meta/file" {
            case.paths
                .push(("meta/file", "meta/file", "meta/file", false));
        }
        if path == "loop" {
            case.unavailable.push("loop");
        }
        let run = case.run();
        no_intent(&run);
        assert_eq!(decisions(&run)[0].decision, Decision::Ask);
    }
    let mut case = Case::new(RULE);
    case.argv.push("alias/file".into());
    case.paths
        .push(("alias/file", "alias/file", "/outside/file", true));
    no_intent(&case.run());
}

#[test]
fn in_worktree_programs_need_execute_patterns_instead_of_absolute_literals() {
    for (selector, expected) in [
        ("/work/proj/bin/tool", Decision::Ask),
        ("./bin/**", Decision::Allow),
    ] {
        let mut case = Case::new(&format!(
            "version=1\n[[rule]]\nname='fixture'\nexecutable='{selector}'\neffect='execute'"
        ));
        case.program = "/work/proj/bin/tool";
        case.lookup = case.program;
        case.argv = vec!["./bin/tool".into()];
        let run = case.run();
        assert_eq!(decisions(&run)[0].decision, expected);
        assert_eq!(run.spawned, usize::from(expected == Decision::Allow));
    }
}

#[test]
fn mandatory_forms_still_ask_and_floor_denials_precede_every_allow() {
    for (program, args, options) in [
        ("/bin/sh", vec!["/bin/sh", "-c", "true"], "['-c=*']"),
        ("/usr/bin/env", vec!["/usr/bin/env", "native"], "[]"),
        ("/usr/bin/git", vec!["git", "reset", "--hard"], "['--hard']"),
    ] {
        let mut case = Case::new(&format!(
            "version=1\n[[rule]]\nname='fixture'\nexecutable='{program}'\neffect='write'\noptions={{allow={options},deny=[]}}\npositionals={{max=8,paths='worktree'}}"
        ));
        case.program = program;
        case.lookup = program;
        case.argv = args.into_iter().map(str::to_owned).collect();
        let run = case.run();
        no_intent(&run);
        assert_eq!(decisions(&run)[0].decision, Decision::Ask);
        assert!(
            run.records
                .iter()
                .any(|record| matches!(record, RecordBody::ApprovalRequested(_)))
        );
        assert!(run.records.iter().any(|record|matches!(record,RecordBody::ToolOutcome(outcome) if matches!(&outcome.result,Spill::Inline(text) if text.contains("asks every time")))));
    }
    let mut case = Case::new(
        "version=1\n[[rule]]\nname='fixture'\nexecutable='/usr/bin/git'\neffect='write'\noptions={allow=['--force'],deny=[]}\npositionals={max=8,paths='worktree'}",
    );
    case.program = "/usr/bin/git";
    case.lookup = case.program;
    case.argv = vec!["git".into(), "push".into(), "--force".into()];
    let run = case.run();
    no_intent(&run);
    assert_eq!(decisions(&run)[0].decision, Decision::Deny);
    assert!(
        !run.records
            .iter()
            .any(|record| matches!(record, RecordBody::ApprovalRequested(_)))
    );
}

#[test]
fn direct_git_reads_can_match_but_an_alias_still_asks() {
    for (original, lookup, expected) in [
        ("git", "/usr/bin/git", Decision::Allow),
        ("g", "/usr/bin/g", Decision::Ask),
    ] {
        let mut case = Case::new(
            "version=1\n[[rule]]\nname='fixture'\nexecutable='/usr/bin/git'\neffect='read'\npositionals={max=1,paths='none'}",
        );
        case.program = "/usr/bin/git";
        case.lookup = lookup;
        case.argv = vec![original.into(), "status".into()];
        let run = case.run();
        assert_eq!(decisions(&run)[0].decision, expected);
        assert_eq!(run.spawned, usize::from(expected == Decision::Allow));
    }
}

#[test]
fn equal_sequence_source_refresh_never_widens_the_turn_but_next_turn_receives_it() {
    let (policy, commands) = source_active(RULE, false);
    let (next, next_commands) = source(RULE);
    assert_eq!(policy, next);
    let mut case = Case::from_loaded(policy, commands);
    case.reload = Some((When::Call, next, next_commands));
    case.turns = 2;
    let run = case.run();
    assert_eq!(run.spawned, 1);
    assert_eq!(run.prepared, 2);
    let decisions = decisions(&run);
    assert_eq!(
        decisions
            .iter()
            .map(|decision| decision.decision)
            .collect::<Vec<_>>(),
        [Decision::Ask, Decision::Allow]
    );
    assert_eq!(decisions[0].policy, decisions[1].policy);
    assert_eq!(decisions[1].live_policy.seq, decisions[1].policy);
    assert_eq!(
        run.records
            .iter()
            .filter(|record| matches!(record, RecordBody::Policy(_)))
            .count(),
        1
    );
}

#[test]
fn same_sequence_live_inactivity_does_not_replace_the_snapshot_allow_companion() {
    let mut case = Case::new(RULE);
    let (next, commands) = source_active(RULE, false);
    assert_eq!(case.policy, next);
    case.reload = Some((When::Call, next, commands));
    let run = case.run();
    assert_eq!(run.spawned, 1);
    assert_eq!(decisions(&run)[0].decision, Decision::Allow);
    assert_eq!(
        run.records
            .iter()
            .filter(|record| matches!(record, RecordBody::Policy(_)))
            .count(),
        1
    );
}

#[test]
fn live_denies_and_new_protection_withdraw_a_rule_at_the_serialized_launch_boundary() {
    for deny in [false, true] {
        let mut case = Case::new(RULE);
        case.argv.push("kept/file".into());
        let next = if deny {
            format!("{RULE}\n[[deny]]\nname='live'\nexecutable='/native'")
        } else {
            RULE.replacen("version=1", "version=1\nprotected_paths=['kept/**']", 1)
        };
        let (policy, commands) = source(&next);
        case.reload = Some((When::Allow, policy, commands));
        let run = case.run();
        no_intent(&run);
        assert_eq!(run.prepared, 1);
        assert_eq!(decisions(&run).len(), 1);
        assert_eq!(decisions(&run)[0].decision, Decision::Allow);
        assert!(
            !run.records
                .iter()
                .any(|record| matches!(record, RecordBody::ApprovalRequested(_)))
        );
        assert!(run.records.iter().any(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied && outcome.reason==Some(if deny {DenyReason::Rule} else {DenyReason::ProtectedPath}) && outcome.process.is_none())));
    }
}

#[test]
fn snapshot_protection_survives_live_removal_and_only_an_explicit_yes_overrides_the_rule_path_condition()
 {
    for answer in [PromptAnswer::No, PromptAnswer::Yes] {
        let text = RULE.replacen("version=1", "version=1\nprotected_paths=['kept/**']", 1);
        let mut case = Case::new(&text);
        case.argv.push("kept/file".into());
        case.ending = Ending::Interactive;
        case.answer = answer;
        let (policy, commands) = source(RULE);
        case.reload = Some((When::Call, policy, commands));
        let run = case.run();
        assert_eq!(decisions(&run)[0].decision, Decision::Ask);
        assert_eq!(run.spawned, usize::from(answer == PromptAnswer::Yes));
        assert_eq!(run.configured.len(), 0);
    }
}

#[test]
fn a_reload_queued_at_rule_intent_cannot_publish_before_actual_spawn() {
    let mut case = Case::new(RULE);
    case.argv.push("kept/file".into());
    let (policy, commands) =
        source(&RULE.replacen("version=1", "version=1\nprotected_paths=['kept/**']", 1));
    case.reload = Some((When::Intent, policy, commands));
    let run = case.run();
    assert_eq!(run.spawned, 1);
    let intent = run
        .records
        .iter()
        .position(|record| matches!(record, RecordBody::ToolIntent(_)))
        .unwrap();
    let policy = run
        .records
        .iter()
        .rposition(|record| matches!(record, RecordBody::Policy(_)))
        .unwrap();
    assert!(policy > intent);
    assert!(run.records.iter().any(
        |record| matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Ok)
    ));
}

#[test]
fn historical_allow_json_and_missing_explicit_paths_do_not_create_extra_authority() {
    let mut case = Case::new(RULE);
    case.commands = CommandRules::default();
    let run = case.run();
    no_intent(&run);
    assert_eq!(decisions(&run)[0].decision, Decision::Ask);
    for existing in [false, true] {
        let mut case = Case::new(
            "version=1\nsecret_exclusions=['newsecret']\n[[rule]]\nname='fixture'\nexecutable='/native'\neffect='write'\noptions={allow=['--out=*','--out=path'],deny=[]}",
        );
        case.argv.push("--out=newsecret".into());
        if existing {
            case.paths
                .push(("newsecret", "newsecret", "newsecret", true));
        }
        let run = case.run();
        no_intent(&run);
        assert_eq!(
            decisions(&run)[0].decision,
            if existing {
                Decision::Deny
            } else {
                Decision::Ask
            }
        );
    }
}

#[test]
fn a_selected_environment_failure_settles_before_intent_without_falling_back_to_a_prompt() {
    let mut case = Case::new(RULE);
    case.configuration_fails = true;
    let run = case.run();
    no_intent(&run);
    assert_eq!(run.prepared, 1);
    assert_eq!(run.configured.len(), 1);
    assert_eq!(decisions(&run)[0].decision, Decision::Allow);
    assert!(
        !run.records
            .iter()
            .any(|record| matches!(record, RecordBody::ApprovalRequested(_)))
    );
    assert!(run.records.iter().any(|record| matches!(record, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Error && outcome.error.as_ref().is_some_and(|error| error.class == ErrorClass::PreExecution))));
}

#[test]
fn current_user_denies_remain_ahead_of_a_matching_snapshot_allow() {
    let case = Case::new(&format!(
        "{RULE}\n[[deny]]\nname='refused'\nexecutable='/native'"
    ));
    let run = case.run();
    no_intent(&run);
    assert_eq!(decisions(&run)[0].decision, Decision::Deny);
    assert_eq!(run.configured.len(), 0);
}
