//! Private direct calls pin consent records without offering or executing a Git operation.

use super::*;
use crate::capture::CaptureContext;
use crate::frontend::{Command, ShellAnswer, ShellMenu};
use crate::permissions::{CommandArgumentFact, CommandArgumentKind, CommandPath};
use crate::record::{Answer, ContentHash, JsonObject, ProcessIdentity};
use crate::session::git_remote::display::{
    EffectiveRemoteUrls, RemoteDescription, RemoteOperation,
};
use crate::tools::Stop;
use crate::tools::command::{CommandFacts, CommandFailure, PreparedCommand, ReleasedCommand};
use std::time::Duration;
use tokio::sync::mpsc;

struct Prepared {
    argv: Vec<String>,
    operands: Vec<(Spelling, Spelling)>,
    roots: [Spelling; 2],
    environment: ContentHash,
}

impl Prepared {
    fn new(words: &[&str]) -> Box<Self> {
        Box::new(Self {
            argv: std::iter::once("native")
                .chain(words.iter().copied())
                .map(str::to_owned)
                .collect(),
            operands: words
                .iter()
                .map(|word| (spelling(word), spelling(&format!("work/proj/{word}"))))
                .collect(),
            roots: [spelling("data"), spelling("canonical-data")],
            environment: ContentHash::of(b"{}"),
        })
    }
}

impl PreparedCommand for Prepared {
    fn facts(&self) -> CommandFacts<'_> {
        CommandFacts {
            values: self
                .argv
                .iter()
                .map(String::as_bytes)
                .chain([b"/native".as_slice()])
                .collect(),
            spellings: vec![],
            data_roots: [&self.roots[0], &self.roots[1]],
            names: ["native"; 3],
            canonical: "/native",
            worktree_components: None,
            words: &self.argv[1..],
            arguments: self.argv[1..]
                .iter()
                .zip(&self.operands)
                .map(|(word, (relative, absolute))| {
                    let spelling = CommandSpelling {
                        in_worktree: true,
                        restriction_spelling: relative,
                        absolute_spelling: absolute,
                    };
                    CommandArgumentFact {
                        value: word,
                        kind: CommandArgumentKind::BareMissing(CommandPath {
                            spellings: [spelling; 2],
                            worktree: Some([relative; 2]),
                            outside_git: true,
                        }),
                    }
                })
                .collect(),
            floor_paths: FloorPathFacts {
                root_targets: RootTargets::RootOrUnavailable,
                output_outside_git: None,
            },
        }
    }
    fn lookup(&self) -> &'static str {
        "/native"
    }
    fn argv(&self) -> &[String] {
        &self.argv
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(5)
    }
    fn env_policy(&self) -> &ContentHash {
        &self.environment
    }
    fn run(
        self: Box<Self>,
        _: &CaptureContext,
        _: &Stop,
        _: &mut dyn FnMut(),
        _: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        panic!("consent must not execute a process")
    }
}

fn git_call(session: &mut Session) -> Seq {
    let op = session.writer.next_seq();
    session
        .append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: String::new(),
            tool: "git".into(),
            args_display: String::new(),
            origin: Origin::User,
        }))
        .unwrap();
    op
}

fn description(urls: &[String]) -> RemoteDescription<'_> {
    RemoteDescription {
        operation: RemoteOperation::Fetch { remote: "origin" },
        urls: EffectiveRemoteUrls::new(urls).unwrap(),
    }
}

fn interactive(session: &mut Session, reload_before_answer: bool) {
    let (sender, receiver) = mpsc::channel(16);
    session.ending = Ending::Interactive;
    session.inbox = Some(receiver);
    session.events = Box::new(move |event| {
        if let EventKind::ShellPrompt { id, menu } = event.kind {
            assert!(matches!(menu, ShellMenu::Initial { always: false }));
            if reload_before_answer {
                sender.try_send(Command::ReloadPermissions).unwrap();
            }
            sender
                .try_send(Command::AnswerShell {
                    id,
                    answer: ShellAnswer::Always,
                })
                .unwrap();
            sender
                .try_send(Command::AnswerShell {
                    id,
                    answer: ShellAnswer::Yes,
                })
                .unwrap();
        }
    });
}

fn args() -> JsonObject {
    serde_json::from_value(serde_json::json!({"operation":"fetch","remote":"origin"})).unwrap()
}

#[test]
fn each_remote_invocation_records_fresh_yes_and_never_offers_always() {
    for mode in [
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
        PermissionMode::FullAuto,
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let mut policy = (*session.live.policy).clone();
        policy.mode = mode;
        session.publish_policy(policy).unwrap();
        session.snapshot = session.live.clone();
        interactive(&mut session, false);
        let urls = vec!["https://git.example.invalid/repository".into()];
        let mut admitted = 0;
        for _ in 0..2 {
            let op = git_call(&mut session);
            block_on(session.with_git_remote_consent(
                op,
                args(),
                description(&urls),
                Prepared::new(&["fetch", "origin"]),
                &CancellationToken::new(),
                |_, _, _| {
                    admitted += 1;
                    Ok(())
                },
            ))
            .unwrap();
            assert_eq!(decision(&session, op).decision, Decision::Ask);
        }
        assert_eq!(admitted, 2);
        assert_eq!(session.records.iter().filter(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Yes && answer.rule.is_none())).count(), 2);
        assert!(!session.records.iter().any(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Always)));
        assert_eq!(
            session
                .records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
                .count(),
            2
        );
        assert_no_execution(&session);
    }
}

#[test]
fn a_matching_allow_rule_cannot_replace_remote_consent() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let source = SourceEnvelope::parse(SourceKind::Global, Some(b"version=1\n[[rule]]\nname='remote'\nexecutable='/native'\nsubcommands=['fetch']\npositionals={max=1,paths='worktree'}\neffect='write'"))
        .unwrap().unwrap().decode().unwrap().screen_credentials(&session.redactor).unwrap()
        .project_literals(&session.redactor, |literal, _| Ok::<_, ()>(LiteralProjection::Present(literal.as_str().into()))).unwrap();
    let mut policy = (*session.live.policy).clone();
    policy.rules = source.rules.clone();
    session.publish_policy(policy).unwrap();
    session.live.commands =
        Arc::new(CommandRules::from_sources(Some(&source), None, None).unwrap());
    session.snapshot = session.live.clone();
    let prepared = Prepared::new(&["fetch", "origin"]);
    assert!(
        crate::permissions::first_command_allow(
            &session.redactor,
            &session.snapshot.policy,
            &session.live.policy,
            prepared.facts().view(),
            session.snapshot.commands.allows()
        )
        .unwrap()
        .is_some()
    );
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        prepared,
        &CancellationToken::new(),
        |_, _, _| panic!("headless allow bypassed consent"),
    ))
    .unwrap();
    assert_eq!(decision(&session, op).decision, Decision::Ask);
    assert!(session.records.iter().any(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::No)));
    assert_no_execution(&session);
}

#[test]
fn current_deny_publication_before_consent_never_prompts() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    queue_deny(&mut session);
    session.reload_permissions().unwrap();
    let snapshot = session.snapshot.seq;
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &CancellationToken::new(),
        |_, _, _| panic!("published deny admitted"),
    ))
    .unwrap();
    assert_eq!(decision(&session, op).decision, Decision::Deny);
    assert_eq!(session.live.seq, snapshot);
    assert!(
        !session
            .records
            .iter()
            .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
    );
    assert_no_execution(&session);
}

#[test]
fn global_repository_and_project_denies_all_precede_the_prompt() {
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Project,
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let source = SourceEnvelope::parse(kind, Some(b"version=1\n[[deny]]\nname='remote-deny'\nexecutable='/native'\nsubcommands=['fetch']"))
            .unwrap().unwrap().decode().unwrap().screen_credentials(&session.redactor).unwrap()
            .project_literals(&session.redactor, |literal, _| Ok::<_, ()>(LiteralProjection::Present(literal.as_str().into()))).unwrap();
        let mut policy = (*session.live.policy).clone();
        policy.deny_rules.truncate(12);
        policy.deny_rules.extend(source.deny.clone());
        session.publish_policy(policy).unwrap();
        session.live.commands = Arc::new(
            CommandRules::from_sources(
                (kind == SourceKind::Global).then_some(&source),
                (kind == SourceKind::Repository).then_some(&source),
                (kind == SourceKind::Project).then_some(&source),
            )
            .unwrap(),
        );
        let op = git_call(&mut session);
        let urls = vec!["https://git.example.invalid/repository".into()];
        block_on(session.with_git_remote_consent(
            op,
            args(),
            description(&urls),
            Prepared::new(&["fetch", "origin"]),
            &CancellationToken::new(),
            |_, _, _| panic!("current source deny admitted"),
        ))
        .unwrap();
        assert_eq!(decision(&session, op).decision, Decision::Deny);
        assert!(
            !session
                .records
                .iter()
                .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
        );
        assert_no_execution(&session);
    }
}

#[test]
fn the_recorded_prompt_is_the_same_masked_projection_that_is_shown() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    interactive(&mut session, false);
    let op = git_call(&mut session);
    let urls = vec!["https://ordinary-user@git.example.invalid/repository".into()];
    let expected = description(&urls).display(&session.redactor).unwrap();
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &CancellationToken::new(),
        |_, _, _| Ok(()),
    ))
    .unwrap();
    let recorded = session
        .records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ApprovalRequested(request) => Some(&request.display),
            _ => None,
        })
        .unwrap();
    assert_eq!(recorded, &expected);
    assert!(recorded.contains("https://***@git.example.invalid/repository"));
    assert!(!recorded.contains("ordinary-user"));
    assert_no_execution(&session);
}

#[test]
fn no_and_quit_never_invoke_the_continuation() {
    for quit in [false, true] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let (sender, receiver) = mpsc::channel(8);
        session.inbox = Some(receiver);
        session.events = Box::new(move |event| {
            if let EventKind::ShellPrompt { id, .. } = event.kind {
                sender
                    .try_send(if quit {
                        Command::Quit
                    } else {
                        Command::AnswerShell {
                            id,
                            answer: ShellAnswer::No,
                        }
                    })
                    .unwrap();
            }
        });
        let op = git_call(&mut session);
        let urls = vec!["https://git.example.invalid/repository".into()];
        block_on(session.with_git_remote_consent(
            op,
            args(),
            description(&urls),
            Prepared::new(&["fetch", "origin"]),
            &CancellationToken::new(),
            |_, _, _| panic!("no or quit admitted"),
        ))
        .unwrap();
        assert_no_execution(&session);
        assert_eq!(
            session
                .records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ApprovalAnswered(_)))
                .count(),
            usize::from(!quit)
        );
    }
}

#[test]
fn deny_published_while_approval_is_open_wins_after_yes_without_a_second_decision() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    queue_deny(&mut session);
    interactive(&mut session, true);
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    let expected = description(&urls).display(&session.redactor).unwrap();
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &CancellationToken::new(),
        |_, _, _| panic!("new deny admitted"),
    ))
    .unwrap();
    assert_eq!(decision(&session, op).decision, Decision::Ask);
    let request = session
        .records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ApprovalRequested(request) => Some(request),
            _ => None,
        })
        .unwrap();
    assert_eq!(request.display, expected);
    assert!(session.records.iter().any(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Yes && answer.intent_hash == request.intent_hash)));
    assert!(
        matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied && outcome.reason == Some(DenyReason::Rule))
    );
    assert_no_execution(&session);
}

fn queue_deny(session: &mut Session) {
    let (policy, commands) = current(true);
    session.reload = Some(super::super::super::reload::Reload::new(
        reload::Script::new(vec![Ok(Attempt::Ready(Ready {
            loaded: Loaded {
                policy,
                commands,
                max_mode: PermissionMode::FullAuto,
                diagnostics: vec![],
            },
            deferred: None,
        }))]),
    ));
}

fn assert_no_execution(session: &Session) {
    assert!(!session.records.iter().any(|record| matches!(
        record.body,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
}

#[test]
fn credentials_in_any_original_url_deny_before_current_rules_or_prompting() {
    let pattern = format!("sk-{}", "a".repeat(24));
    for (urls, hidden, whole_url_match) in [
        (
            vec![format!("https://{KNOWN}@git.example.invalid/repository")],
            KNOWN,
            true,
        ),
        (
            vec![format!("https://{pattern}@git.example.invalid/repository")],
            pattern.as_str(),
            false,
        ),
        (
            vec![
                "https://first.example.invalid/repository".into(),
                format!("https://second.example.invalid/repository?auth={pattern}"),
            ],
            pattern.as_str(),
            true,
        ),
        (
            vec![
                "https://first.example.invalid/repository".into(),
                format!("https://second.example.invalid/{KNOWN}"),
            ],
            KNOWN,
            true,
        ),
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, true);
        interactive(&mut session, false);
        assert!(session.redactor.finds_credential(hidden));
        assert_eq!(
            urls.iter()
                .any(|url| crate::redact::hides_credential(&session.redactor, url)),
            whole_url_match
        );
        let op = git_call(&mut session);
        block_on(session.with_git_remote_consent(
            op,
            args(),
            description(&urls),
            Prepared::new(&["fetch", "origin"]),
            &CancellationToken::new(),
            |_, _, _| panic!("credential-bearing original URL admitted"),
        ))
        .unwrap();
        let recorded = decision(&session, op);
        assert_eq!(recorded.decision, Decision::Deny);
        assert_eq!(
            recorded.deny_reason,
            Some(Some(crate::record::PolicyDenial::CredentialInArguments))
        );
        assert!(
            matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied && outcome.reason == Some(DenyReason::CredentialInArguments))
        );
        assert!(
            !session
                .records
                .iter()
                .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
        );
        assert!(
            !serde_json::to_string(&session.records)
                .unwrap()
                .contains(hidden)
        );
        assert_no_execution(&session);
    }
}

#[test]
fn snapshot_only_or_live_only_read_only_denies_before_interactive_yes() {
    for snapshot_only in [false, true] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let mut policy = (*session.live.policy).clone();
        policy.mode = PermissionMode::ReadOnly;
        session.publish_policy(policy).unwrap();
        if snapshot_only {
            session.snapshot = session.live.clone();
            let mut policy = (*session.live.policy).clone();
            policy.mode = PermissionMode::Ask;
            session.publish_policy(policy).unwrap();
        }
        interactive(&mut session, false);
        let op = git_call(&mut session);
        let urls = vec!["https://git.example.invalid/repository".into()];
        block_on(session.with_git_remote_consent(
            op,
            args(),
            description(&urls),
            Prepared::new(&["fetch", "origin"]),
            &CancellationToken::new(),
            |_, _, _| panic!("read-only call admitted"),
        ))
        .unwrap();
        assert_eq!(decision(&session, op).decision, Decision::Deny);
        assert_eq!(
            decision(&session, op).deny_reason,
            Some(Some(crate::record::PolicyDenial::Rule))
        );
        assert!(
            matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied && outcome.reason == Some(DenyReason::Rule))
        );
        assert!(
            !session
                .records
                .iter()
                .any(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
        );
        assert_no_execution(&session);
    }
}

#[test]
fn cancelled_interactive_call_settles_without_a_decision_or_prompt() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    interactive(&mut session, false);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &cancel,
        |_, _, _| panic!("cancelled call admitted"),
    ))
    .unwrap();
    assert!(
        matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::NotExecuted && outcome.reason.is_none() && matches!(&outcome.result, crate::record::Spill::Inline(text) if text == admit::STOPPING))
    );
    assert!(!session.records.iter().any(|record| matches!(
        record.body,
        RecordBody::PermissionDecided(_) | RecordBody::ApprovalRequested(_)
    )));
    assert_no_execution(&session);
}

#[test]
fn cancellation_queued_after_yes_settles_before_the_continuation() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let (sender, receiver) = mpsc::channel(8);
    session.inbox = Some(receiver);
    session.events = Box::new(move |event| {
        if let EventKind::ShellPrompt { id, .. } = event.kind {
            sender
                .try_send(Command::AnswerShell {
                    id,
                    answer: ShellAnswer::Yes,
                })
                .unwrap();
            sender.try_send(Command::Cancel).unwrap();
        }
    });
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &CancellationToken::new(),
        |_, _, _| panic!("cancelled approval admitted"),
    ))
    .unwrap();
    assert_eq!(decision(&session, op).decision, Decision::Ask);
    assert!(session.records.iter().any(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Yes)));
    assert!(
        matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::NotExecuted && outcome.reason.is_none())
    );
    assert_no_execution(&session);
}

#[test]
fn headless_ask_records_no_and_user_denial_even_with_an_answer_channel() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    interactive(&mut session, false);
    session.ending = Ending::Exec;
    let op = git_call(&mut session);
    let urls = vec!["https://git.example.invalid/repository".into()];
    block_on(session.with_git_remote_consent(
        op,
        args(),
        description(&urls),
        Prepared::new(&["fetch", "origin"]),
        &CancellationToken::new(),
        |_, _, _| panic!("headless call admitted"),
    ))
    .unwrap();
    assert_eq!(decision(&session, op).decision, Decision::Ask);
    assert!(session.records.iter().any(|record| matches!(&record.body, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::No)));
    assert!(
        matches!(&session.records.last().unwrap().body, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied && outcome.reason == Some(DenyReason::User))
    );
    assert_no_execution(&session);
}

#[test]
fn model_git_remains_unoffered_without_permission_or_execution() {
    let mut h = harness_with(
        vec![
            calls(&[(
                "private",
                "git",
                r#"{"operation":"fetch","remote":"origin"}"#,
            )]),
            reply("done"),
        ],
        &Options {
            registered: &["git"],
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
        RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ToolIntent(_)
    )));
}
