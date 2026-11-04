//! Capture reservations, context identity and reopened settlement guards.

use crate::capture::PreparedCapture;

use super::*;

fn prepared(writer: &Writer, bytes: &[u8]) -> PreparedCapture {
    let context = writer.capture_context();
    let mut collector = context.collector().unwrap();
    collector.push(bytes).unwrap();
    collector.finish().unwrap()
}

#[test]
fn capture_context_does_not_block_queued_input_records() {
    let mut writer = create(&new_fs());
    let context = writer.capture_context();
    let mut collector = context.collector().unwrap();
    collector.push(KNOWN.as_bytes()).unwrap();
    let RecordBody::UserInput(mut queued) = input("arriving input") else {
        panic!("input fixture");
    };
    queued.state = InputState::Queued;
    let appended = writer.append(RecordBody::UserInput(queued)).unwrap();
    assert!(matches!(
        appended.record.body,
        RecordBody::UserInput(UserInput {
            state: InputState::Queued,
            ..
        })
    ));
    let prepared = collector.finish().unwrap();
    assert!(prepared.matches_context(&writer.capture_context()));
    assert!(!prepared.info().retained.text.contains(KNOWN));
    drop(
        writer
            .reserve_capture(Seq(9), OutputStream::Stdout, prepared)
            .unwrap(),
    );
}

#[test]
fn empty_and_abandoned_reservations_consume_one_attempt_without_io() {
    for bytes in [b"".as_slice(), b"private-output"] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let value = prepared(&writer, bytes);
        let before = fs.steps();
        let reservation = writer
            .reserve_capture(Seq(9), OutputStream::Stdout, value)
            .unwrap();
        assert!(!format!("{reservation:?}").contains("private-output"));
        drop(reservation);
        assert_eq!(fs.steps(), before);
        let value = prepared(&writer, bytes);
        assert!(matches!(
            writer.reserve_capture(Seq(9), OutputStream::Stdout, value),
            Err(CapturePublishError::AlreadyFinalized)
        ));
        assert_eq!(fs.steps(), before);
        let value = prepared(&writer, bytes);
        drop(
            writer
                .reserve_capture(Seq(9), OutputStream::Stderr, value)
                .unwrap(),
        );
        let value = prepared(&writer, bytes);
        drop(
            writer
                .reserve_capture(Seq(10), OutputStream::Stdout, value)
                .unwrap(),
        );
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn mismatched_context_and_damaged_writer_refuse_without_reserving() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let other = Writer::create(
        Arc::new(new_fs()),
        Arc::new(Redactor::new()),
        layout(),
        new_session(),
    )
    .unwrap();
    for other in [&other, &create(&new_fs())] {
        let value = prepared(other, b"private-output");
        let before = fs.steps();
        let error = writer
            .reserve_capture(Seq(9), OutputStream::Stdout, value)
            .unwrap_err();
        assert!(matches!(error, CapturePublishError::ContextMismatch));
        assert!(!format!("{error:?} {error}").contains("private-output"));
        assert_eq!(fs.steps(), before);
    }
    let value = prepared(&writer, b"safe");
    drop(
        writer
            .reserve_capture(Seq(9), OutputStream::Stdout, value)
            .unwrap(),
    );
    fs.shorten_next_write(1);
    assert!(writer.append(input("record failure")).is_err());
    let value = prepared(&writer, b"safe");
    let before = fs.steps();
    assert!(matches!(
        writer.reserve_capture(Seq(9), OutputStream::Stderr, value),
        Err(CapturePublishError::Writer(WriteError::Damaged(_)))
    ));
    assert_eq!(fs.steps(), before);
}

#[test]
fn settled_operations_remain_refused_after_reopen() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer
        .append(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(9),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: Spill::Inline(String::new()),
            capture: None,
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }))
        .unwrap();
    let value = prepared(&writer, b"safe");
    let before = fs.steps();
    assert!(matches!(
        writer.reserve_capture(Seq(9), OutputStream::Stdout, value),
        Err(CapturePublishError::AlreadySettled)
    ));
    assert_eq!(fs.steps(), before);
    writer.sync_pending().unwrap();
    drop(writer);
    let mut opened = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap();
    let value = prepared(&opened.writer, b"safe");
    let before = fs.steps();
    assert!(matches!(
        opened
            .writer
            .reserve_capture(Seq(9), OutputStream::Stderr, value),
        Err(CapturePublishError::AlreadySettled)
    ));
    assert_eq!(fs.steps(), before);
}
