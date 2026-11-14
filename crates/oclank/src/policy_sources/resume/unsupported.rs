use super::*;
use crate::fixture::Scratch;
use crate::store::FileSystem;
use oclank_core::record::{NewSession, Seq, SessionId, UndoIntent};
use std::fs;

#[test]
fn unsupported_scope_keeps_recovery_readable_and_never_hands_off_a_writer() {
    let scratch = Scratch::created("resume-unsupported");
    let root = fs::canonicalize(&scratch).unwrap();
    let data = root.join("data");
    let work = root.join("work");
    fs::create_dir(&data).unwrap();
    fs::create_dir(&work).unwrap();
    let id = SessionId::generate();
    let layout = Layout::new(data.join("sessions").join(id.to_string()));
    let effects: Arc<dyn Effects> = Arc::new(FileSystem);
    let redactor = Arc::new(Redactor::new());
    let mut writer = Writer::create(
        Arc::clone(&effects),
        Arc::clone(&redactor),
        layout.clone(),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    writer
        .append(RecordBody::UndoIntent(UndoIntent {
            op: writer.next_seq(),
            checkpoint: Seq(1),
            paths: Vec::new(),
        }))
        .unwrap();
    drop(writer);
    let mut recovered = recover(&effects, &redactor, &layout, &data, |_| {
        panic!("scope refusal precedes source prompts")
    })
    .unwrap();
    assert!(matches!(
        recovered.failure(),
        Some(Failure::Scope(ScopeFailure::Mismatch))
    ));
    assert!(recovered.warning().is_none());
    assert!(
        recovered
            .records()
            .iter()
            .any(|record| matches!(record.body, RecordBody::Resumed(_)))
    );
    let entry = recovered.recovery().reconcile[0].clone();
    let mut output = Vec::new();
    crate::recovery::render::present(recovered.recovery(), &entry, &redactor, &mut output).unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .ends_with("abandon or quit\n")
    );
    recovered.reconcile(&entry, Action::Abandon).unwrap();
    assert_eq!(recovered.recovery().reconcile, []);
    assert!(
        recovered
            .records()
            .iter()
            .any(|record| matches!(record.body, RecordBody::UndoOutcome(_)))
    );
    let result = recovered.into_ready().map(
        |Continuation {
             commands,
             writer,
             binding,
             max_mode,
             diagnostics,
             warning,
         }| drop((commands, writer, binding, max_mode, diagnostics, warning)),
    );
    assert!(result.is_err());
    assert!(!data.join("rules").exists());
    assert_record_only_screen(effects, redactor, layout, &data);
}

fn assert_record_only_screen(
    effects: Arc<dyn Effects>,
    redactor: Arc<Redactor>,
    layout: Layout,
    data: &Path,
) {
    let recovered = recover(&effects, &redactor, &layout, data, |_| {
        panic!("unsupported recovery never asks for authority")
    })
    .unwrap();
    let mut output = Vec::new();
    assert_eq!(
        crate::recovery::screen(
            recovered,
            data,
            &redactor,
            &mut io::Cursor::new(b""),
            &mut output
        )
        .unwrap(),
        std::process::ExitCode::from(3)
    );
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("1 items still need you")
    );
    let records = oclank_core::record::open(effects, redactor, layout)
        .unwrap()
        .records;
    assert!(matches!(
        records.last().map(|record| &record.body),
        Some(RecordBody::Shutdown(Shutdown {
            reason: ShutdownReason::Quit
        }))
    ));
}
