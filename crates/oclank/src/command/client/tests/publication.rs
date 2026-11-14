use oclank_core::record::{
    CapturePublicationStage, CaptureState, ErrorClass, ErrorInfo, OutputStream, ProcessOutcome,
    Record, RecordBody, Spill, ToolOutcome, ToolStatus,
};

use super::*;

pub(super) fn case(root: &Path, executable: &Path) {
    let (mut writer, layout) = writer(root);
    let context = writer.capture_context();
    let result = run(
        executable,
        &spec(root, "printf out; printf err >&2; exit 7", 10000),
        &context,
        &stop(10000),
        |_, _| true,
    )
    .unwrap();
    let (account, stdout, stderr, duration) = result.into_parts();
    let Account::Report { pgid, report } = account else {
        panic!("native command report missing");
    };
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
    let op = writer.next_seq();
    crate::store::faults::fail_sync_after(0);
    let stdout = writer
        .reserve_capture(op, OutputStream::Stdout, stdout.unwrap())
        .unwrap()
        .publish();
    let stderr = writer
        .reserve_capture(op, OutputStream::Stderr, stderr.unwrap())
        .unwrap()
        .publish();
    let appended = writer
        .append_captured_outcome(
            ToolOutcome {
                op,
                status: ToolStatus::Error,
                reason: None,
                error: Some(ErrorInfo {
                    class: ErrorClass::Execution,
                    message: "Command exited with code 7.".into(),
                }),
                exit: Some(report.exit),
                duration_ms: u64::try_from(duration.as_millis()).unwrap(),
                result: Spill::Inline("Command exited with code 7.".into()),
                capture: None,
                touched: None,
                process: Some(ProcessOutcome {
                    pgid: Some(pgid),
                    reaped: report.ownership == Ownership::Known,
                    ownership: report.ownership,
                }),
                edit: None,
                envelope: None,
            },
            stdout,
            stderr,
        )
        .unwrap();
    assert_eq!(
        appended.failures.stdout.as_ref().unwrap().stage(),
        CapturePublicationStage::DirectorySync
    );
    assert!(appended.failures.stderr.is_none());
    let record: Record = serde_json::from_str(&appended.appended.line).unwrap();
    let RecordBody::ToolOutcome(outcome) = record.body else {
        panic!("capture outcome missing");
    };
    assert_eq!(outcome.status, ToolStatus::Error);
    assert_eq!(outcome.exit, Some(Exit::Code(7)));
    assert_eq!(outcome.error.unwrap().class, ErrorClass::Execution);
    let capture = outcome.capture.unwrap();
    assert_eq!(capture.stdout.state, CaptureState::Failed);
    assert_eq!(capture.stdout.bytes_total, 3);
    assert_eq!(capture.stdout.bytes_retained, 0);
    assert_eq!(capture.stderr.state, CaptureState::Complete);
    assert_eq!(capture.stderr.bytes_total, 3);
    assert_eq!(capture.stderr.bytes_retained, 3);
    assert_eq!(
        outcome.process.unwrap(),
        ProcessOutcome {
            pgid: Some(pgid),
            reaped: true,
            ownership: Ownership::Known
        }
    );
}
