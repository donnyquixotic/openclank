//! Receipt provenance, execution facts and protected result-prefix handling.

use crate::capture::MAX_RESULT_BYTES;

use super::*;

fn receipt(
    writer: &mut Writer,
    op: Op,
    stream: OutputStream,
    bytes: &[u8],
    inline: usize,
) -> PublishedCapture {
    let context = writer.capture_context();
    let mut collector = context.with_bounds(inline, inline, 32, 32).unwrap();
    collector.push(bytes).unwrap();
    writer
        .reserve_capture(op, stream, collector.finish().unwrap())
        .unwrap()
        .publish()
}

fn pair(writer: &mut Writer, op: Op) -> (PublishedCapture, PublishedCapture) {
    let stdout = receipt(writer, op, OutputStream::Stdout, b"source text", 2);
    let stderr = receipt(writer, op, OutputStream::Stderr, b"", 2);
    (stdout, stderr)
}

fn completed(prefix: String) -> ToolOutcome {
    ToolOutcome {
        op: Seq(9),
        status: ToolStatus::Error,
        reason: Some(DenyReason::Resumed),
        error: Some(ErrorInfo {
            class: ErrorClass::Execution,
            message: "tool-specific failure".to_owned(),
        }),
        exit: Some(Exit::Code(7)),
        duration_ms: 27,
        result: Spill::Inline(prefix),
        capture: None,
        touched: Some(vec![Touched {
            path: "src/lib.rs".to_owned(),
            before: Some(ContentHash::of(b"before")),
            after: None,
            mode_before: Some(Mode::Regular),
            mode_after: None,
        }]),
        process: Some(ProcessOutcome {
            pgid: Some(42),
            reaped: false,
            ownership: Ownership::Unknown,
        }),
        edit: Some(EditOutcome {
            class: EditClass::NoMatch,
        }),
        envelope: Some(Envelope {
            status: EnvelopeStatus::Unreadable,
            findings: Spill::Inline("child findings".to_owned()),
            paths: vec!["src/lib.rs".to_owned()],
            paths_omitted: 0,
            transcript: new_session().id,
            usage: Usage::default(),
            cost_usd: Cost::default(),
        }),
    }
}

fn text(fs: &SimFs, appended: &Appended) -> String {
    let RecordBody::ToolOutcome(outcome) = &appended.record.body else {
        panic!("outcome fixture");
    };
    match &outcome.result {
        Spill::Inline(text) => text.clone(),
        Spill::Spilled(reference) => {
            String::from_utf8(fs.snapshot()[&layout().payload(&reference.payload)].clone()).unwrap()
        }
    }
}

#[test]
fn notices_and_capture_failure_do_not_change_execution_facts() {
    for status in [ToolStatus::Ok, ToolStatus::Error, ToolStatus::Cancelled] {
        let fs = new_fs();
        let mut writer = create(&fs);
        fs.plan(2, Fault::Fail);
        let stdout = receipt(&mut writer, Seq(9), OutputStream::Stdout, b"out\xff", 2);
        let stderr = receipt(&mut writer, Seq(9), OutputStream::Stderr, b"normal text", 2);
        let mut expected = completed("protected control notice".to_owned());
        expected.status = status;
        let result = writer
            .append_captured_outcome(expected.clone(), stdout, stderr)
            .unwrap();
        assert!(std::error::Error::source(result.failures.stdout.as_ref().unwrap()).is_some());
        assert!(result.failures.stderr.is_none());
        assert!(!format!("{result:?}").contains("protected control notice"));
        let RecordBody::ToolOutcome(actual) = &result.appended.record.body else {
            panic!("outcome fixture");
        };
        expected.result = actual.result.clone();
        expected.capture = actual.capture;
        assert_eq!(actual, &expected);
        assert_eq!(actual.capture.unwrap().stdout.state, CaptureState::Failed);
        assert_eq!(actual.capture.unwrap().stdout.bytes_retained, 0);
        assert_eq!(actual.capture.unwrap().stderr.state, CaptureState::Complete);
        let text = text(&fs, &result.appended);
        for notice in [
            "protected control notice",
            "operation 9",
            "source bytes observed 4",
            "retained text bytes 0",
            "invalid UTF-8 replaced",
            "inline sample omitted",
            "retention failed during write",
        ] {
            assert!(text.contains(notice), "{notice}");
        }
        assert!(writer.damage().is_none());
    }
}

#[test]
fn swapped_foreign_operation_and_foreign_writer_receipts_never_append() {
    enum Mismatch {
        Streams,
        Operation,
        Writer,
        Stderr,
    }
    for case in [
        Mismatch::Streams,
        Mismatch::Operation,
        Mismatch::Writer,
        Mismatch::Stderr,
    ] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let (stdout, stderr) = match case {
            Mismatch::Streams => {
                let (stdout, stderr) = pair(&mut writer, Seq(9));
                (stderr, stdout)
            }
            Mismatch::Operation => pair(&mut writer, Seq(8)),
            Mismatch::Writer | Mismatch::Stderr => {
                let mut other = Writer::create(
                    Arc::new(new_fs()),
                    Arc::clone(writer.redactor()),
                    layout(),
                    new_session(),
                )
                .unwrap();
                let (stdout, stderr) = pair(&mut other, Seq(9));
                if matches!(case, Mismatch::Stderr) {
                    (
                        receipt(&mut writer, Seq(9), OutputStream::Stdout, b"valid", 2),
                        stderr,
                    )
                } else {
                    (stdout, stderr)
                }
            }
        };
        let before = fs.steps();
        let error = writer
            .append_captured_outcome(completed("x".repeat(MAX_RESULT_BYTES + 1)), stdout, stderr)
            .unwrap_err();
        let expected = if matches!(case, Mismatch::Stderr) {
            OutputStream::Stderr
        } else {
            OutputStream::Stdout
        };
        assert!(matches!(
            error.kind,
            CaptureOutcomeErrorKind::ForeignReceipt(stream) if stream == expected
        ));
        assert_eq!(fs.steps(), before);
        assert_eq!(writer.next_seq(), Seq(2));
    }
}

#[test]
fn receipts_cannot_survive_reopen_and_orphan_collection() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let redactor = Arc::clone(writer.redactor());
    let (stdout, stderr) = pair(&mut writer, Seq(9));
    drop(writer);
    let mut opened = open(Arc::new(fs.clone()), redactor, layout()).unwrap();
    assert!(
        !fs.snapshot()
            .contains_key(&layout().payloads().join("9-stdout"))
    );
    let before = fs.steps();
    let error = opened
        .writer
        .append_captured_outcome(completed(String::new()), stdout, stderr)
        .unwrap_err();
    assert!(matches!(
        error.kind,
        CaptureOutcomeErrorKind::ForeignReceipt(_)
    ));
    assert_eq!(fs.steps(), before);
}

#[test]
fn large_protected_prefix_is_whole_while_only_capture_text_is_sampled() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let prefix = "Guidance and control notice stay whole.\n".repeat(2000);
    let stdout = receipt(
        &mut writer,
        Seq(9),
        OutputStream::Stdout,
        &vec![b'x'; 300_000],
        160_000,
    );
    let stderr = receipt(&mut writer, Seq(9), OutputStream::Stderr, b"", 2);
    let result = writer
        .append_captured_outcome(completed(prefix.clone()), stdout, stderr)
        .unwrap();
    let result = text(&fs, &result.appended);
    assert!(result.starts_with(&prefix));
    assert!(result.contains("Tool result excerpt:"));
    assert!(result.contains("bytes omitted"));
    assert!(result.len() <= MAX_RESULT_BYTES);
}

#[test]
fn append_failure_retains_causes_and_reopen_collects_unowned_publications() {
    for capture_failed in [false, true] {
        let fs = new_fs();
        let mut writer = create(&fs);
        if capture_failed {
            fs.plan(2, Fault::Fail);
        }
        let stdout = receipt(&mut writer, Seq(9), OutputStream::Stdout, b"source text", 2);
        let stderr = receipt(&mut writer, Seq(9), OutputStream::Stderr, b"stderr text", 2);
        fs.shorten_next_write(1);
        let error = writer
            .append_captured_outcome(completed(String::new()), stdout, stderr)
            .unwrap_err();
        assert!(matches!(
            error.kind,
            CaptureOutcomeErrorKind::Writer(WriteError::Damaged(_))
        ));
        assert_eq!(error.failures.stdout.is_some(), capture_failed);
        if let Some(failure) = &error.failures.stdout {
            assert!(std::error::Error::source(failure).is_some());
        }
        assert!(writer.damage().is_some());
        drop(writer);
        for keep in [0, usize::MAX] {
            let crashed = fs.crash(keep);
            let opened = open(
                Arc::new(crashed.clone()),
                Arc::new(Redactor::new()),
                layout(),
            )
            .unwrap();
            assert!(
                !opened
                    .records
                    .iter()
                    .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
            );
            assert!(
                !crashed
                    .snapshot()
                    .keys()
                    .any(|path| path.parent() == Some(layout().payloads().as_path()))
            );
        }
    }
}

#[test]
fn record_sync_failure_and_durable_outcomes_recover_capture_ownership() {
    for sync_fails in [false, true] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let stdout = receipt(&mut writer, Seq(9), OutputStream::Stdout, b"source text", 2);
        let stderr = receipt(&mut writer, Seq(9), OutputStream::Stderr, b"stderr text", 2);
        let expected = Capture {
            stdout: stdout.info().capture,
            stderr: stderr.info().capture,
        };
        writer
            .append_captured_outcome(completed(String::new()), stdout, stderr)
            .unwrap();
        if sync_fails {
            fs.plan(0, Fault::Fail);
            assert!(writer.sync_pending().is_err());
        } else {
            writer.sync_pending().unwrap();
        }
        drop(writer);
        for keep in [0, usize::MAX] {
            let crashed = fs.crash(keep);
            let opened = open(
                Arc::new(crashed.clone()),
                Arc::new(Redactor::new()),
                layout(),
            )
            .unwrap();
            let outcome = opened.records.iter().find_map(|record| match &record.body {
                RecordBody::ToolOutcome(outcome) => Some(outcome),
                _ => None,
            });
            let owned = !sync_fails || keep == usize::MAX;
            assert_eq!(outcome.is_some(), owned);
            if let Some(outcome) = outcome {
                assert_eq!(outcome.capture, Some(expected));
            }
            for (name, bytes) in [("9-stdout", b"source text"), ("9-stderr", b"stderr text")] {
                let key = layout().payloads().join(name);
                assert_eq!(crashed.snapshot().contains_key(&key), owned);
                if owned {
                    assert_eq!(crashed.crash(0).snapshot()[&key], bytes);
                }
            }
        }
    }
}

#[test]
fn settled_spilled_and_damaged_inputs_refuse_without_record_io() {
    enum Rejection {
        Settled,
        Spilled,
        Damaged,
    }
    for case in [Rejection::Settled, Rejection::Spilled, Rejection::Damaged] {
        let fs = new_fs();
        let mut writer = create(&fs);
        fs.plan(2, Fault::Fail);
        let (stdout, stderr) = pair(&mut writer, Seq(9));
        let mut outcome = completed(String::new());
        match case {
            Rejection::Settled => {
                writer
                    .append(RecordBody::ToolOutcome(outcome.clone()))
                    .unwrap();
            }
            Rejection::Spilled => {
                outcome.result = Spill::Spilled(PayloadRef {
                    payload: PayloadKey::of_field(Seq(1), "result").unwrap(),
                    bytes: 1,
                    hash: ContentHash::of(b"x"),
                });
            }
            Rejection::Damaged => {
                fs.shorten_next_write(1);
                assert!(writer.append(input("damage")).is_err());
                outcome.result = Spill::Inline("p".repeat(MAX_RESULT_BYTES + 1));
            }
        }
        let before = fs.steps();
        let error = writer
            .append_captured_outcome(outcome, stdout, stderr)
            .unwrap_err();
        match case {
            Rejection::Settled => assert!(matches!(
                error.kind,
                CaptureOutcomeErrorKind::AlreadySettled
            )),
            Rejection::Spilled => {
                assert!(matches!(error.kind, CaptureOutcomeErrorKind::SpilledResult));
            }
            Rejection::Damaged => assert!(matches!(
                error.kind,
                CaptureOutcomeErrorKind::Writer(WriteError::Damaged(_))
            )),
        }
        assert!(error.failures.stdout.is_some());
        assert_eq!(fs.steps(), before);
    }
}
