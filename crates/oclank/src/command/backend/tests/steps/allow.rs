//! Ordinary steps reject unsafe rule paths using actual native metadata and symlinks.

use super::*;
use oclank_core::permissions::{CommandRules, LiteralProjection, SourceEnvelope, SourceKind};
use oclank_core::record::{Decision, Policy};
use std::os::unix::fs::symlink;
mod write;

#[test]
fn ordinary_read_path_alternatives_refuse_an_actual_outside_destination() {
    client::tests::driver("step-allow-outside");
}
#[test]
fn ordinary_read_path_alternatives_refuse_an_actual_escaping_symlink() {
    client::tests::driver("step-allow-escape");
}

#[test]
fn ordinary_read_path_alternatives_accept_an_actual_worktree_destination() {
    client::tests::driver("step-allow-inside");
}

pub(super) fn native(root: &Path, executable: &Path, case: &str) {
    let work = root.join("work");
    let data = root.join("data");
    let outside = root.join("outside");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&data).unwrap();
    fs::create_dir(&outside).unwrap();
    symlink(&outside, work.join("alias")).unwrap();
    let invocation = if case.starts_with("step-allow-write-") {
        write::invocation(&work, &data, case)
    } else {
        let value = if case == "step-allow-outside" {
            outside.join("file").to_str().unwrap().to_owned()
        } else if case == "step-allow-escape" {
            "alias/file".into()
        } else {
            "ordinary/file".into()
        };
        let args = serde_json::from_value(
            serde_json::json!({"argv":["/bin/true",format!("--file={value}")],"timeout_s":5}),
        )
        .unwrap();
        let canonical = fs::canonicalize("/bin/true").unwrap();
        let (policy, commands) = loaded(&format!(
            "version=1\n[[rule]]\nname='read'\nexecutable={:?}\neffect='read'\noptions={{allow=['--file=*','--file=path:worktree'],deny=[]}}",
            canonical.to_str().unwrap()
        ));
        Invocation {
            args,
            policy,
            commands,
            binding: Binding::Plain(work.to_str().unwrap().into()),
            allowed: case == "step-allow-inside",
        }
    };
    let allowed = invocation.allowed;
    let records = run(root, executable, &work, &data, invocation);
    verify(&records, allowed);
    if case.starts_with("step-allow-write-") {
        write::verify(&work, case);
    }
}

struct Invocation {
    args: oclank_core::record::JsonObject,
    policy: Policy,
    commands: CommandRules,
    binding: Binding,
    allowed: bool,
}

fn run(
    root: &Path,
    executable: &Path,
    work: &Path,
    data: &Path,
    invocation: Invocation,
) -> Vec<RecordBody> {
    let mut connection =
        crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    let script = Arc::new(Script {
        inner: Arc::clone(&connection.provider),
        replies: Mutex::new(responses(&invocation.args)),
        requests: Mutex::new(vec![]),
    });
    connection.provider = script;
    let redactor = Arc::clone(&connection.redactor);
    let mut setup = crate::launch::fixture_setup(connection, invocation.policy);
    setup.commands = invocation.commands;
    setup.shell = Some(Arc::new(Backend {
        search: SearchPath::new(work, Some(std::ffi::OsStr::new("/usr/bin:/bin"))).unwrap(),
        binding: invocation.binding,
        data: Arc::new(DataRoots::new(data, data).unwrap()),
        environment: vec![].into(),
        home: Some(root.into()),
        self_exe: executable.into(),
    }));
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    let front = sender.clone();
    let records = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&records);
    let session = Session::start(
        session_writer(work, data, redactor),
        setup,
        Box::new(move |event| {
            if let EventKind::Record(appended) = event.kind {
                if matches!(appended.record.body, RecordBody::TurnFinished(_)) {
                    front.try_send(Command::Quit).unwrap();
                }
                seen.lock().unwrap().push(appended.record.body);
            }
        }),
    )
    .unwrap();
    sender
        .try_send(Command::Submit(Submission {
            text: "native path rule".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Stdin,
        }))
        .unwrap();
    crate::launch::runtime()
        .unwrap()
        .block_on(session.run(receiver, Ending::Exec, CancellationToken::new()))
        .unwrap();
    records.lock().unwrap().clone()
}

fn verify(records: &[RecordBody], allowed: bool) {
    let intents = records
        .iter()
        .filter(|record| matches!(record, RecordBody::ToolIntent(_)))
        .count();
    let started = records
        .iter()
        .filter(|record| matches!(record, RecordBody::ProcessStarted(_)))
        .count();
    assert_eq!(intents, if allowed { 2 } else { 0 });
    assert_eq!(started, intents);
    let decisions = records
        .iter()
        .filter_map(|record| {
            if let RecordBody::PermissionDecided(decision) = record {
                Some(decision)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(decisions.len(), 2);
    assert!(decisions.iter().all(|decision| decision.decision
        == if allowed {
            Decision::Allow
        } else {
            Decision::Ask
        }));
    let outcomes = records
        .iter()
        .filter_map(|record| {
            if let RecordBody::ToolOutcome(outcome) = record {
                Some(outcome)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.iter().all(|outcome| if allowed {
        outcome.status == ToolStatus::Ok && outcome.process.is_some_and(|process| process.reaped)
    } else {
        outcome.status == ToolStatus::Denied && outcome.process.is_none()
    }));
}

fn loaded(text: &str) -> (Policy, CommandRules) {
    let redactor = Redactor::new();
    let projected = SourceEnvelope::parse(SourceKind::Global, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(LiteralProjection::Present(literal.as_str().to_owned()))
        })
        .unwrap();
    let mut policy =
        oclank_core::permissions::builtin_policy(PermissionMode::Ask, crate::launch::sandbox());
    policy.rules = projected.rules.clone();
    let commands = CommandRules::from_sources(Some(&projected), None, None).unwrap();
    (policy, commands)
}
