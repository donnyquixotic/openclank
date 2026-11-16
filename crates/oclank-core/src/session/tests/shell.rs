//! Direct admission and ordinary step dispatch pin current-source command authority.

use super::*;
mod git_remote;
mod launch;
use crate::permissions::source_load::{Attempt, Loaded, Ready};
use crate::permissions::{
    CommandRules, CommandSpelling, CommandView, FloorPathFacts, LiteralProjection,
    MandatoryApproval, RootTargets, SourceEnvelope, SourceKind, Spelling, SpellingRole,
};
use crate::record::{
    Decision, DenyReason, Origin, PermissionDecided, RuleRef, ToolCall, ToolStatus,
};
use crate::session::shell::{Admission, LaunchApproval};

fn current(active: bool) -> (Policy, CommandRules) {
    let redactor = Redactor::new();
    let source = SourceEnvelope::parse(
        SourceKind::Global,
        Some(b"version=1\nsecret_exclusions=['private/**']\n[[deny]]\nname='current-deny'\nexecutable='/native'"),
    )
    .unwrap()
    .unwrap()
    .decode()
    .unwrap()
    .screen_credentials(&redactor)
    .unwrap()
    .project_literals(&redactor, |literal, _| {
        Ok::<_, ()>(if active {
            LiteralProjection::Present(literal.as_str().into())
        } else {
            LiteralProjection::Absent
        })
    })
    .unwrap();
    let mut policy = crate::permissions::builtin_policy(PermissionMode::Ask, policy().sandbox);
    policy.deny_rules.extend(source.deny.clone());
    policy.secret_exclusions = source.secret_exclusions.clone();
    (
        policy,
        CommandRules::from_sources(Some(&source), None, None).unwrap(),
    )
}

fn started(fs: &SimFs, active: bool) -> Session {
    let (policy, commands) = current(active);
    let mut config = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    config.policy = policy;
    config.commands = commands;
    let mut session = Session::start(writer(fs), config, Box::new(|_| {})).unwrap();
    let input = session
        .submit("private fixture".into(), InputSource::Tui)
        .unwrap();
    session.start_turn(1, vec![input]).unwrap();
    session
}

fn call(session: &mut Session) -> Seq {
    let op = session.writer.next_seq();
    session
        .append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: String::new(),
            tool: "shell".into(),
            args_display: String::new(),
            origin: Origin::User,
        }))
        .unwrap();
    op
}

fn spelling(path: &str) -> Spelling {
    Spelling::new(
        path.split('/')
            .map(|part| part.as_bytes().to_vec())
            .collect(),
        SpellingRole::Traversed,
    )
    .unwrap()
}

fn view<'a>(
    words: &'a [String],
    values: &'a [&'a [u8]],
    roots: &'a [Spelling; 2],
) -> CommandView<'a> {
    CommandView {
        words,
        values,
        data_roots: [&roots[0], &roots[1]],
        spellings: &[],
        names: ["native"; 3],
        canonical: "/native",
        worktree_components: None,
        arguments: &[],
        floor_paths: FloorPathFacts {
            root_targets: RootTargets::RootOrUnavailable,
            output_outside_git: None,
        },
    }
}

fn decision(session: &Session, op: Seq) -> &PermissionDecided {
    let decisions: Vec<_> = session
        .records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::PermissionDecided(decision) if decision.op == op => Some(decision),
            _ => None,
        })
        .collect();
    assert_eq!(decisions.len(), 1);
    decisions[0]
}

#[test]
fn same_sequence_refresh_keeps_the_turn_companion_and_uses_live_denies() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let frozen = session.snapshot.clone();
    let (policy, commands) = current(true);
    session.reload = Some(super::super::reload::Reload::new(reload::Script::new(
        vec![Ok(Attempt::Ready(Ready {
            loaded: Loaded {
                policy,
                commands,
                max_mode: PermissionMode::FullAuto,
                diagnostics: vec![],
            },
            deferred: None,
        }))],
    )));
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert_eq!(session.live.seq, frozen.seq);
    assert!(Arc::ptr_eq(&session.snapshot.policy, &frozen.policy));
    assert!(Arc::ptr_eq(&session.snapshot.commands, &frozen.commands));
    assert!(session.snapshot.commands.denies()[0].selector.is_none());
    assert!(session.live.commands.denies()[0].selector.is_some());
    let op = call(&mut session);
    let roots = [spelling("data"), spelling("canonical-data")];
    assert!(matches!(
        session.decide_shell(op, view(&[], &[], &roots)).unwrap(),
        Admission::Settled
    ));
    let decision = decision(&session, op);
    assert_eq!(decision.decision, Decision::Deny);
    assert_eq!(decision.policy, frozen.seq);
    assert_eq!(decision.live_policy.seq, frozen.seq);
    assert_eq!(
        decision.rule,
        Some(Some(RuleRef {
            policy: frozen.seq,
            index: 12
        }))
    );
    assert!(decision.reason.contains("current-deny"));
    assert!(
        matches!(session.records.last().unwrap().body, RecordBody::ToolOutcome(ref outcome) if outcome.status == ToolStatus::Denied && outcome.reason == Some(DenyReason::Rule) && outcome.process.is_none() && outcome.capture.is_none() && outcome.exit.is_none())
    );
    block_on(session.finish_turn(
        1,
        Totals::default(),
        turn::Stop::Finished(TurnEnd::Completed),
        &CancellationToken::new(),
    ))
    .unwrap();
    let input = session
        .submit("next turn".into(), InputSource::Tui)
        .unwrap();
    session.start_turn(2, vec![input]).unwrap();
    assert!(Arc::ptr_eq(
        &session.snapshot.commands,
        &session.live.commands
    ));
}

#[test]
fn command_screens_and_floor_precede_current_denies_and_mandatory_asks() {
    let roots = [spelling("data"), spelling("canonical-data")];
    let restriction = spelling("private/file");
    let absolute = spelling("work/proj/private/file");
    let paths = [CommandSpelling {
        in_worktree: true,
        restriction_spelling: &restriction,
        absolute_spelling: &absolute,
    }];
    for (credential, secret, floor, expected) in [
        (
            true,
            true,
            true,
            crate::record::PolicyDenial::CredentialInArguments,
        ),
        (
            false,
            true,
            true,
            crate::record::PolicyDenial::SecretExclusion,
        ),
        (false, false, true, crate::record::PolicyDenial::Rule),
        (false, false, false, crate::record::PolicyDenial::Rule),
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, true);
        if secret {
            let mut policy = (*session.live.policy).clone();
            policy.secret_exclusions = None;
            session.publish_policy(policy).unwrap();
        }
        let words = ["push", "--force"].map(str::to_owned);
        let values = credential
            .then_some(KNOWN.as_bytes())
            .into_iter()
            .collect::<Vec<_>>();
        let mut command = view(&words, &values, &roots);
        command.names = if floor {
            ["git", "git", "sh"]
        } else {
            ["sh"; 3]
        };
        if secret {
            command.spellings = &paths;
        }
        let op = call(&mut session);
        assert!(matches!(
            session.decide_shell(op, command).unwrap(),
            Admission::Settled
        ));
        let recorded = decision(&session, op);
        assert_eq!(recorded.deny_reason, Some(Some(expected)));
        assert_eq!(
            recorded.rule,
            Some(
                (expected == crate::record::PolicyDenial::Rule).then_some(RuleRef {
                    policy: session.live.seq,
                    index: if floor { 0 } else { 12 }
                })
            )
        );
        assert!(
            matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.reason == Some(expected.into()))
        );
        assert!(!session.records.iter().any(|record| matches!(
            record.body,
            RecordBody::ToolIntent(_)
                | RecordBody::ApprovalRequested(_)
                | RecordBody::ProcessStarted(_)
        )));
    }
}

#[test]
fn private_asks_record_null_rule_and_do_not_create_a_prompt_or_intent() {
    for (names, expected) in [
        (["native"; 3], None),
        (["sh"; 3], Some(MandatoryApproval::Shell)),
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let roots = [spelling("data"), spelling("canonical-data")];
        let mut command = view(&[], &[], &roots);
        command.names = names;
        let op = call(&mut session);
        assert!(
            matches!(session.decide_shell(op, command).unwrap(), Admission::Ask(actual) if actual == expected)
        );
        let record = decision(&session, op);
        assert_eq!(record.decision, Decision::Ask);
        assert_eq!(record.rule, Some(None));
        assert_eq!(record.deny_reason, Some(None));
        assert!(matches!(
            session.records.last().unwrap().body,
            RecordBody::PermissionDecided(_)
        ));
    }
}

#[test]
fn defining_the_private_schema_does_not_offer_or_admit_shell_calls() {
    let mut h = harness_with(
        vec![
            calls(&[("private", "shell", r#"{"argv":["native"]}"#)]),
            reply("done"),
        ],
        &Options {
            registered: &["shell"],
            ..PLAIN
        },
    );
    h.say("go");
    assert!(
        h.provider
            .requests()
            .iter()
            .all(|request| request.tools.is_empty())
    );
    assert!(h.bodies().iter().any(|body| matches!(body, RecordBody::ToolOutcome(outcome) if outcome.reason == Some(DenyReason::NotOffered))));
    assert!(!h.bodies().iter().any(|body| matches!(
        body,
        RecordBody::PermissionDecided(_) | RecordBody::ToolIntent(_)
    )));
}

#[test]
fn reached_command_matcher_failure_settles_before_any_permission_decision() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let redactor = Redactor::new();
    let source = SourceEnvelope::parse(
        SourceKind::Global,
        Some(b"version=1\n[[deny]]\nname='pattern'\nexecutable='./**'"),
    )
    .unwrap()
    .unwrap()
    .decode()
    .unwrap()
    .screen_credentials(&redactor)
    .unwrap()
    .project_literals(&redactor, |_, _| Ok::<_, ()>(LiteralProjection::Absent))
    .unwrap();
    let mut policy = (*session.live.policy).clone();
    policy.deny_rules.truncate(12);
    policy.deny_rules.extend(source.deny.clone());
    session.publish_policy(policy).unwrap();
    session.live.commands =
        Arc::new(CommandRules::from_sources(Some(&source), None, None).unwrap());
    let op = call(&mut session);
    let roots = [spelling("data"), spelling("canonical-data")];
    let invalid = [b"..".as_slice()];
    let mut command = view(&[], &[], &roots);
    command.worktree_components = Some(&invalid);
    assert!(matches!(
        session.decide_shell(op, command).unwrap(),
        Admission::Settled
    ));
    assert!(!session.records.iter().any(|record| matches!(&record.body, RecordBody::PermissionDecided(decision) if decision.op == op)));
    assert!(
        matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Error && outcome.error.as_ref().unwrap().class == crate::record::ErrorClass::PreExecution && outcome.process.is_none() && outcome.capture.is_none())
    );
}
