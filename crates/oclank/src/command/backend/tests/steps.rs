//! Real native outcomes are driven by normal provider stream, decision, approval and step dispatch.

use super::*;
mod allow;
mod always;
use std::collections::VecDeque;
use std::sync::Mutex;

use oclank_core::frontend::{Command, EventKind, Submission};
use oclank_core::provider::{
    BoxStream, Capabilities, EndpointId, ModelId, ModelRequest, Protocol, Provider, ProviderError,
    StopReason, StreamEvent, TokenEstimate,
};
use oclank_core::record::{InputSource, PermissionMode, RecordBody, ToolStatus};
use oclank_core::session::{Ending, Session};

struct Script {
    inner: Arc<dyn Provider>,
    replies: Mutex<VecDeque<Vec<StreamEvent>>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl Provider for Script {
    fn endpoint(&self) -> &EndpointId {
        self.inner.endpoint()
    }
    fn protocol(&self) -> Protocol {
        self.inner.protocol()
    }
    fn capabilities(&self, model: &ModelId) -> Capabilities {
        let mut capabilities = self.inner.capabilities(model);
        capabilities.tools = true;
        capabilities
    }
    fn estimate_input_tokens(&self, request: &ModelRequest) -> TokenEstimate {
        self.inner.estimate_input_tokens(request)
    }
    fn output_limit(&self, request: &ModelRequest) -> u32 {
        self.inner.output_limit(request)
    }
    fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        self.requests.lock().unwrap().push(request);
        oclank_core::session::test_support::event_stream(
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("ordinary step made an extra request"),
        )
    }
}

fn responses(args: &oclank_core::record::JsonObject) -> VecDeque<Vec<StreamEvent>> {
    let mut calls = vec![StreamEvent::Started { response_id: None }];
    for index in 0..2 {
        calls.extend([
            StreamEvent::ToolCallStart {
                index,
                id: format!("step-{index}"),
                name: "shell".into(),
            },
            StreamEvent::ToolCallArgsDelta {
                index,
                text: serde_json::to_string(args).unwrap(),
            },
            StreamEvent::ToolCallEnd { index },
        ]);
    }
    calls.extend([
        StreamEvent::Stop(StopReason::ToolUse),
        usage(),
        StreamEvent::Done,
    ]);
    [
        calls,
        vec![
            StreamEvent::Started { response_id: None },
            StreamEvent::TextDelta("done".into()),
            StreamEvent::Stop(StopReason::End),
            usage(),
            StreamEvent::Done,
        ],
    ]
    .into()
}

fn usage() -> StreamEvent {
    StreamEvent::Usage {
        usage: oclank_core::provider::PendingUsage {
            input: Some(1),
            output: Some(1),
            ..Default::default()
        },
        is_final: true,
    }
}

#[test]
fn ordinary_steps_produce_real_native_success_and_execution_error() {
    for case in ["step-success", "step-error", "step-launch-error"] {
        client::tests::driver(case);
    }
}
#[test]
fn ordinary_steps_stop_after_real_native_timeout_and_cancellation() {
    for case in ["step-timeout", "step-cancel"] {
        client::tests::driver(case);
    }
}
#[test]
fn ordinary_steps_refuse_headless_and_interactive_no_before_native_launch() {
    for case in ["step-headless", "step-no"] {
        client::tests::driver(case);
    }
}

#[test]
fn ordinary_step_propagates_an_actual_wait_failure_without_settling_or_dispatching_later() {
    client::tests::driver("step-unreaped");
}

#[test]
fn read_only_startup_does_not_construct_a_command_backend() {
    client::tests::driver("step-readonly-startup");
}

pub(in crate::command) fn native(root: &Path, executable: &Path, case: &str) {
    if case.starts_with("step-allow-") {
        allow::native(root, executable, case);
    } else {
        ordinary_native(root, executable, case);
    }
}

fn ordinary_native(root: &Path, executable: &Path, case: &str) {
    let work = root.join("work");
    let data = root.join("data");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(work.join("canary"), crate::fixture::KEY).unwrap();
    let args = arguments(case, &work);
    let mut connection =
        crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value(crate::fixture::KEY).unwrap();
    let redactor = Arc::new(redactor);
    connection.redactor = Arc::clone(&redactor);
    let script = Arc::new(Script {
        inner: Arc::clone(&connection.provider),
        replies: Mutex::new(responses(&args)),
        requests: Mutex::new(vec![]),
    });
    connection.provider = script.clone();
    let mut setup = crate::launch::fixture_setup(
        connection,
        oclank_core::permissions::builtin_policy(PermissionMode::Ask, crate::launch::sandbox()),
    );
    setup.shell = Some(native_backend(root, &work, &data, executable, case));
    let writer = session_writer(&work, &data, redactor);
    let (sender, commands) = tokio::sync::mpsc::channel(64);
    let front = sender.clone();
    let records = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&records);
    let mode = case.to_owned();
    let target = work.join("vanishing");
    let session = Session::start(
        writer,
        setup,
        Box::new(move |event| {
            assert!(
                !matches!(&event.kind, EventKind::Change { .. }),
                "shell consent is presented by ApprovalRequested, without a separate preview"
            );
            if let EventKind::Record(appended) = event.kind {
                if let RecordBody::ApprovalRequested(request) = &appended.record.body {
                    if mode == "step-launch-error" {
                        fs::remove_file(&target).unwrap();
                    }
                    if mode != "step-headless" {
                        front
                            .try_send(Command::AnswerShell {
                                id: oclank_core::frontend::ShellPromptId::initial(request.op),
                                answer: if mode == "step-no" {
                                    oclank_core::frontend::ShellAnswer::No
                                } else {
                                    oclank_core::frontend::ShellAnswer::Yes
                                },
                            })
                            .unwrap();
                    }
                }
                if mode == "step-cancel"
                    && matches!(appended.record.body, RecordBody::ProcessStarted(_))
                {
                    front.try_send(Command::Cancel).unwrap();
                }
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
            text: "ordinary native step".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Stdin,
        }))
        .unwrap();
    let completion = crate::launch::runtime().unwrap().block_on(session.run(
        commands,
        if case == "step-headless" {
            Ending::Exec
        } else {
            Ending::Interactive
        },
        CancellationToken::new(),
    ));
    if case == "step-unreaped" {
        assert!(matches!(
            completion,
            Err(oclank_core::session::SessionError::SupervisorHalt(_))
        ));
        verify_fatal(&records.lock().unwrap(), &script.requests.lock().unwrap());
        return;
    }
    completion.unwrap();
    verify(
        case,
        &records.lock().unwrap(),
        &script.requests.lock().unwrap(),
    );
}

fn native_backend(
    root: &Path,
    work: &Path,
    data: &Path,
    executable: &Path,
    case: &str,
) -> Arc<dyn CommandBackend> {
    if case == "step-unreaped" {
        return Arc::new(test_support::Native::new(
            work,
            data,
            executable.into(),
            test_support::Point::Report,
            test_support::FailureKind::Wait,
        ));
    }
    Arc::new(Backend {
        search: SearchPath::new(work, Some(std::ffi::OsStr::new("/usr/bin:/bin"))).unwrap(),
        binding: Binding::Plain(work.to_str().unwrap().into()),
        data: Arc::new(DataRoots::new(data, data).unwrap()),
        environment: vec![].into(),
        home: Some(root.into()),
        self_exe: executable.into(),
    })
}

fn verify_fatal(records: &[RecordBody], requests: &[ModelRequest]) {
    assert_eq!(requests.len(), 1);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, RecordBody::ToolCall(_)))
            .count(),
        1
    );
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ApprovalAnswered(answer) if answer.answer==oclank_core::record::Answer::Yes)).count(),1);
    assert!(
        records
            .iter()
            .any(|record| matches!(record, RecordBody::ToolIntent(_)))
    );
    assert!(matches!(records.last(),Some(RecordBody::Error(error)) if error.class=="supervisor"));
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
    )));
}

fn arguments(case: &str, work: &Path) -> oclank_core::record::JsonObject {
    use std::os::unix::fs::PermissionsExt as _;
    let argv = match case {
        "step-timeout" | "step-cancel" => vec!["/bin/sleep".to_owned(), "5".into()],
        "step-error" => vec!["/bin/sh".into(), "-c".into(), "exit 7".into()],
        "step-launch-error" => {
            let target = work.join("vanishing");
            fs::write(&target, b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
            vec![target.to_str().unwrap().to_owned()]
        }
        _ => vec![
            "/bin/sh".into(),
            "-c".into(),
            "cat canary; printf out; printf err >&2".into(),
        ],
    };
    serde_json::from_value(
        serde_json::json!({"argv":argv,"timeout_s":if case=="step-timeout" {1} else {5}}),
    )
    .unwrap()
}

fn verify(case: &str, records: &[RecordBody], requests: &[ModelRequest]) {
    assert!(
        requests
            .iter()
            .all(|request| request.tools.iter().any(|tool| tool.name == "shell"))
    );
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
    let expected = match case {
        "step-error" | "step-launch-error" => ToolStatus::Error,
        "step-timeout" => ToolStatus::Timeout,
        "step-cancel" => ToolStatus::Cancelled,
        "step-headless" | "step-no" => ToolStatus::Denied,
        _ => ToolStatus::Ok,
    };
    assert_eq!(
        outcomes[0].status,
        expected,
        "reason={:?}; result={:?}; outputs={:?}",
        outcomes[0].reason,
        outcomes[0].result,
        records
            .iter()
            .filter(|body| matches!(body, RecordBody::ModelOutput(_)))
            .collect::<Vec<_>>()
    );
    if matches!(case, "step-headless" | "step-no") {
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        assert!(
            outcomes
                .iter()
                .all(|outcome| outcome.capture.is_none() && outcome.process.is_none())
        );
        if case == "step-headless" {
            assert!(outcomes.iter().all(|outcome| matches!(&outcome.result,
                oclank_core::record::Spill::Inline(text) if text == "Approval required; a headless session cannot ask, and this kind of command asks every time.")));
        }
    } else {
        verify_execution(case, outcomes[0], outcomes[1], requests);
    }
}

fn verify_execution(
    case: &str,
    first: &oclank_core::record::ToolOutcome,
    remaining: &oclank_core::record::ToolOutcome,
    requests: &[ModelRequest],
) {
    let process = first.process.unwrap();
    assert!(process.reaped);
    assert_eq!(process.ownership, Ownership::Known);
    assert!(first.capture.is_some());
    assert!(
        !serde_json::to_string(first)
            .unwrap()
            .contains(crate::fixture::KEY)
    );
    match case {
        "step-error" => assert_eq!(first.exit, Some(Exit::Code(7))),
        "step-launch-error" => {
            assert_eq!(first.error.as_ref().unwrap().class, ErrorClass::Io);
            assert_eq!(process.pgid, None);
            assert_eq!(
                remaining.error.as_ref().unwrap().class,
                ErrorClass::PreExecution
            );
        }
        "step-timeout" | "step-cancel" => {
            assert_eq!(remaining.status, ToolStatus::NotExecuted);
            assert_eq!(requests.len(), 1);
        }
        _ => {
            assert_eq!(first.exit, Some(Exit::Code(0)));
            assert!(
                matches!(&first.result,oclank_core::record::Spill::Inline(text) if text.contains("out") && text.contains("err"))
            );
        }
    }
}

fn session_writer(work: &Path, data: &Path, redactor: Arc<Redactor>) -> Writer {
    let id = SessionId::generate();
    Writer::create(
        Arc::new(crate::store::FileSystem),
        redactor,
        Layout::new(data.join(id.to_string())),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap()
}

pub(in crate::command) fn read_only_startup(root: &Path, executable: &Path) {
    use std::os::unix::ffi::OsStringExt as _;
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let invalid = root.join(OsString::from_vec(vec![0xff]));
    fs::create_dir(&invalid).unwrap();
    fs::create_dir(work.join(".oclank")).unwrap();
    for mode in ["read-only", "ask"] {
        fs::write(
            work.join(".oclank/config.toml"),
            format!("max_mode='{mode}'\n"),
        )
        .unwrap();
        let output = std::process::Command::new(executable)
            .current_dir(&work)
            .env_clear()
            .env("HOME", root)
            .env("OCLANK_CONFIG_DIR", root.join("no-config"))
            .env("OCLANK_DATA_DIR", root.join(mode))
            .env("OCLANK_NO_KEYCHAIN", "1")
            .env("PATH", &invalid)
            .args(["exec", "--model", "echo/echo", "hello"])
            .output()
            .unwrap();
        if mode == "read-only" {
            assert!(output.status.success(), "{output:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "hello");
        } else {
            assert_eq!(output.status.code(), Some(1));
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("command backend"), "{error}");
        }
    }
}
