//! Capture reservations, context identity and reopened settlement guards.

use crate::capture::PreparedCapture;

use super::*;

fn prepared(writer: &Writer, bytes: &[u8]) -> PreparedCapture {
    let context = writer.capture_context();
    let mut collector = context.collector().unwrap();
    collector.push(bytes).unwrap();
    collector.finish().unwrap()
}

fn reopen(fs: &SimFs) -> Opened {
    open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap()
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
    let mut opened = reopen(&fs);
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

fn publish(
    writer: &mut Writer,
    op: Op,
    stream: OutputStream,
    value: PreparedCapture,
) -> Result<PublishedCapture, CapturePublishError> {
    writer
        .reserve_capture(op, stream, value)
        .map(ReservedCapture::publish)
}

fn outcome(stdout: CaptureStream, stderr: CaptureStream) -> RecordBody {
    RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(9),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline("observed output".to_owned()),
        capture: Some(Capture { stdout, stderr }),
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    })
}

fn empty() -> CaptureStream {
    CaptureStream {
        state: CaptureState::Complete,
        bytes_total: 0,
        bytes_retained: 0,
    }
}

#[test]
fn committed_counts_follow_retained_sampling_and_input_failure() {
    for (bound, failed, state) in [
        (32, false, CaptureState::Complete),
        (1, false, CaptureState::Sampled),
        (32, true, CaptureState::Failed),
    ] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let context = writer.capture_context();
        let mut collector = context.with_bounds(2, 2, bound, bound).unwrap();
        let mut bytes = KNOWN.as_bytes().to_vec();
        bytes.push(0xff);
        collector.push(&bytes).unwrap();
        let prepared = if failed {
            collector.fail()
        } else {
            collector.finish()
        }
        .unwrap();
        let expected = prepared.info().retained.text.clone();
        let published = publish(&mut writer, Seq(9), OutputStream::Stdout, prepared).unwrap();
        let capture = published.info().capture;
        assert_eq!(capture.state, state);
        assert_eq!(capture.bytes_total, bytes.len() as u64);
        assert_eq!(capture.bytes_retained, expected.len() as u64);
        assert!(published.info().replaced);
        assert!(!published.info().withheld);
        assert!(published.info().inline.omitted_bytes > 0);
        assert!(published.info().failure.is_none());
        assert!(!format!("{published:?}").contains(KNOWN));
        assert_eq!(
            fs.crash(0).snapshot()[&layout().payloads().join("9-stdout")],
            expected.as_bytes()
        );
        writer
            .append(outcome(published.info().capture, empty()))
            .unwrap();
        writer.sync_pending().unwrap();
        drop(writer);
        let crashed = fs.crash(0);
        drop(reopen(&crashed));
        assert_eq!(
            crashed.snapshot()[&layout().payloads().join("9-stdout")],
            expected.as_bytes()
        );
    }
}

#[test]
fn each_publication_failure_commits_zero_and_keeps_the_writer_usable() {
    let stages = [
        CapturePublicationStage::Inspect,
        CapturePublicationStage::Create,
        CapturePublicationStage::Write,
        CapturePublicationStage::Length,
        CapturePublicationStage::FileSync,
        CapturePublicationStage::Rename,
        CapturePublicationStage::DirectorySync,
    ];
    for (at, stage) in stages.into_iter().enumerate() {
        let fs = new_fs();
        let mut writer = create(&fs);
        let value = prepared(&writer, b"safe");
        fs.plan(at, Fault::Fail);
        let published = publish(&mut writer, Seq(9), OutputStream::Stdout, value).unwrap();
        assert_eq!(published.info().failure.as_ref().unwrap().stage(), stage);
        assert!(std::error::Error::source(published.info().failure.as_ref().unwrap()).is_some());
        let capture = published.info().capture;
        assert_eq!(capture.state, CaptureState::Failed);
        assert_eq!(capture.bytes_total, 4);
        assert_eq!(capture.bytes_retained, 0);
        assert!(writer.damage().is_none());
        assert!(published.info().inline.text.contains("safe"));
        let value = prepared(&writer, b"safe");
        let before = fs.steps();
        assert!(matches!(
            publish(&mut writer, Seq(9), OutputStream::Stdout, value),
            Err(CapturePublishError::AlreadyFinalized)
        ));
        assert_eq!(fs.steps(), before);
        writer
            .append(outcome(published.info().capture, empty()))
            .unwrap();
        writer.sync_pending().unwrap();
        drop(writer);
        let crashed = fs.crash(0);
        drop(reopen(&crashed));
        assert!(
            !crashed
                .snapshot()
                .keys()
                .any(|path| path.parent() == Some(layout().payloads().as_path()))
        );
    }
    let fs = new_fs();
    let mut writer = create(&fs);
    let value = prepared(&writer, b"safe");
    fs.shorten_next_write(1);
    let published = publish(&mut writer, Seq(9), OutputStream::Stdout, value).unwrap();
    assert_eq!(
        published.info().failure.as_ref().unwrap().stage(),
        CapturePublicationStage::Length
    );
    assert_eq!(published.info().capture.bytes_retained, 0);
    assert!(writer.damage().is_none());
}

#[test]
fn empty_and_colliding_names_are_finalized_without_overwrite_or_retry() {
    for name in [None, Some("9-stdout"), Some("9-stdout.pending")] {
        let fs = new_fs();
        let mut writer = create(&fs);
        if let Some(name) = name {
            fs.put(&layout().payloads().join(name), b"safe");
        }
        let value = prepared(&writer, if name.is_some() { b"safe" } else { b"" });
        let before = fs.snapshot();
        let published = publish(&mut writer, Seq(9), OutputStream::Stdout, value).unwrap();
        assert_eq!(fs.snapshot(), before);
        assert_eq!(published.info().capture.bytes_retained, 0);
        assert_eq!(published.info().failure.as_ref().is_some(), name.is_some());
        if let Some(failure) = published.info().failure.as_ref() {
            assert_eq!(failure.stage(), CapturePublicationStage::Inspect);
        } else {
            assert_eq!(published.info().capture.state, CaptureState::Complete);
        }
        let value = prepared(&writer, b"safe");
        let before = fs.steps();
        assert!(matches!(
            publish(&mut writer, Seq(9), OutputStream::Stdout, value),
            Err(CapturePublishError::AlreadyFinalized)
        ));
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn one_failed_stream_does_not_invalidate_the_other_committed_stream() {
    for failed in [OutputStream::Stdout, OutputStream::Stderr] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let value = prepared(&writer, b"safe");
        if failed == OutputStream::Stdout {
            fs.plan(2, Fault::Fail);
        }
        let stdout = publish(&mut writer, Seq(9), OutputStream::Stdout, value).unwrap();
        let value = prepared(&writer, b"other");
        if failed == OutputStream::Stderr {
            fs.plan(2, Fault::Fail);
        }
        let stderr = publish(&mut writer, Seq(9), OutputStream::Stderr, value).unwrap();
        let failed_capture = if failed == OutputStream::Stdout {
            &stdout
        } else {
            &stderr
        };
        assert_eq!(failed_capture.info().capture.bytes_retained, 0);
        assert_eq!(
            failed_capture.info().failure.as_ref().unwrap().stage(),
            CapturePublicationStage::Write
        );
        writer
            .append(outcome(stdout.info().capture, stderr.info().capture))
            .unwrap();
        writer.sync_pending().unwrap();
        drop(writer);
        let crashed = fs.crash(0);
        drop(reopen(&crashed));
        let (name, bytes) = if failed == OutputStream::Stdout {
            ("9-stderr", b"other".as_slice())
        } else {
            ("9-stdout", b"safe".as_slice())
        };
        assert_eq!(crashed.snapshot()[&layout().payloads().join(name)], bytes);
        for name in ["9-stdout.pending", "9-stderr.pending"] {
            assert!(
                !crashed
                    .snapshot()
                    .contains_key(&layout().payloads().join(name))
            );
        }
    }
}

#[test]
fn a_partial_write_error_never_commits_its_visible_prefix() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let value = prepared(&writer, b"safe");
    fs.plan(2, Fault::TornWrite(1));
    let published = publish(&mut writer, Seq(9), OutputStream::Stdout, value).unwrap();
    assert_eq!(published.info().capture.bytes_retained, 0);
    assert_eq!(
        published.info().failure.as_ref().unwrap().stage(),
        CapturePublicationStage::Write
    );
    assert_eq!(
        fs.snapshot()[&layout().payloads().join("9-stdout.pending")],
        b"s"
    );
    assert!(writer.damage().is_none());
    drop(writer);
    let crashed = fs.crash(usize::MAX);
    drop(reopen(&crashed));
    assert!(
        !crashed
            .snapshot()
            .keys()
            .any(|path| path.parent() == Some(layout().payloads().as_path()))
    );
}

#[test]
fn a_crash_at_each_publication_and_outcome_step_preserves_only_owned_bytes() {
    for at in 0.. {
        let fs = new_fs();
        let mut writer = create(&fs);
        let value = prepared(&writer, b"safe");
        fs.plan(at, Fault::Stop);
        if let Ok(published) = publish(&mut writer, Seq(9), OutputStream::Stdout, value) {
            let _ = writer.append(outcome(published.info().capture, empty()));
            let _ = writer.sync_pending();
        }
        drop(writer);
        for keep in [0, usize::MAX] {
            let crashed = fs.crash(keep);
            let opened = reopen(&crashed);
            let owned = opened.records.iter().any(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.capture.unwrap().stdout.bytes_retained > 0));
            assert_eq!(
                crashed
                    .snapshot()
                    .contains_key(&layout().payloads().join("9-stdout")),
                owned
            );
            if owned {
                assert_eq!(
                    crashed.snapshot()[&layout().payloads().join("9-stdout")],
                    b"safe"
                );
            }
            assert!(
                !crashed
                    .snapshot()
                    .contains_key(&layout().payloads().join("9-stdout.pending"))
            );
        }
        if !fs.is_stopped() {
            break;
        }
    }
}

#[test]
fn either_withheld_sample_requires_a_notice_without_an_io_failure() {
    for (inline, retained) in [(0, 32), (32, 0)] {
        let fs = new_fs();
        let mut redactor = Redactor::new();
        redactor.add_known_value(KNOWN).unwrap();
        redactor.add_known_value("REDACTED").unwrap();
        let mut writer =
            Writer::create(Arc::new(fs), Arc::new(redactor), layout(), new_session()).unwrap();
        let context = writer.capture_context();
        let mut collector = context
            .with_bounds(inline, inline, retained, retained)
            .unwrap();
        collector.push(KNOWN.as_bytes()).unwrap();
        let prepared = collector.finish().unwrap();
        assert_eq!(prepared.info().inline.withheld, inline > 0);
        assert_eq!(prepared.info().retained.withheld, retained > 0);
        let published = publish(&mut writer, Seq(9), OutputStream::Stdout, prepared).unwrap();
        assert!(published.info().withheld);
        assert!(!published.info().replaced);
        assert!(published.info().failure.is_none());
    }
}
