//! Protected prefixes, bounded capture excerpts and complete-field screening.

use crate::capture::MAX_RESULT_BYTES;

use super::*;

fn receipt(
    writer: &mut Writer,
    stream: OutputStream,
    bytes: &[u8],
    inline: usize,
) -> PublishedCapture {
    let context = writer.capture_context();
    let mut collector = context.with_bounds(inline, inline, 32, 32).unwrap();
    collector.push(bytes).unwrap();
    writer
        .reserve_capture(Seq(9), stream, collector.finish().unwrap())
        .unwrap()
        .publish()
}

#[test]
fn notices_label_retention_facts_and_preserve_typed_capture_failure() {
    let fs = new_fs();
    let mut writer = create(&fs);
    fs.plan(2, Fault::Fail);
    let stdout = receipt(&mut writer, OutputStream::Stdout, b"out\xff", 2);
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"normal text", 2);
    let before = fs.steps();
    let text = writer
        .format_capture_result(
            Seq(9),
            "protected control notice".to_owned(),
            stdout.info(),
            stderr.info(),
        )
        .unwrap();
    assert_eq!(fs.steps(), before);
    for notice in [
        "protected control notice",
        "operation 9",
        "stdout: capture failed",
        "stderr: capture complete",
        "source bytes observed 4",
        "retained text bytes 0",
        "invalid UTF-8 replaced",
        "inline sample omitted",
        "retention failed during write",
    ] {
        assert!(text.contains(notice), "{notice}");
    }
    assert!(std::error::Error::source(stdout.info().failure.as_ref().unwrap()).is_some());
    assert!(writer.damage().is_none());
}

#[test]
fn large_protected_prefix_is_whole_while_only_capture_text_is_sampled() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let prefix = "Guidance and control notice stay whole.\n".repeat(2000);
    let stdout = receipt(
        &mut writer,
        OutputStream::Stdout,
        &vec![b'x'; 300_000],
        160_000,
    );
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    let before = fs.steps();
    let text = writer
        .format_capture_result(Seq(9), prefix.clone(), stdout.info(), stderr.info())
        .unwrap();
    assert!(text.starts_with(&prefix));
    assert!(text.contains("Tool result excerpt:"));
    assert!(text.contains("bytes omitted"));
    assert!(text.len() <= MAX_RESULT_BYTES);
    assert_eq!(fs.steps(), before);
}

#[test]
fn prefix_overflow_including_redaction_growth_returns_no_partial_result() {
    for grows in [false, true] {
        let fs = new_fs();
        let mut redactor = Redactor::new();
        redactor.add_known_value("abcdefgh").unwrap();
        let mut writer = Writer::create(
            Arc::new(fs.clone()),
            Arc::new(redactor),
            layout(),
            new_session(),
        )
        .unwrap();
        let stdout = receipt(&mut writer, OutputStream::Stdout, b"source text", 2);
        let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
        let prefix = if grows {
            "abcdefgh ".repeat(6250)
        } else {
            "x".repeat(MAX_RESULT_BYTES + 1)
        };
        if grows {
            assert!(prefix.len() < 64 * 1024);
        }
        let before = fs.steps();
        assert_eq!(
            writer.format_capture_result(Seq(9), prefix, stdout.info(), stderr.info()),
            Err(CaptureResultError::PrefixTooLarge)
        );
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn final_screen_catches_known_spelling_crossing_the_prefix_separator() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("guidance\nRetained").unwrap();
    let mut writer =
        Writer::create(Arc::new(fs), Arc::new(redactor), layout(), new_session()).unwrap();
    let stdout = receipt(&mut writer, OutputStream::Stdout, b"source", 2);
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    let text = writer
        .format_capture_result(Seq(9), "guidance".to_owned(), stdout.info(), stderr.info())
        .unwrap();
    assert!(!text.contains("guidance\nRetained"));
}

#[test]
fn deliberate_withholding_gets_a_notice_without_an_io_failure() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    redactor.add_known_value(KNOWN).unwrap();
    redactor.add_known_value("REDACTED").unwrap();
    let mut writer =
        Writer::create(Arc::new(fs), Arc::new(redactor), layout(), new_session()).unwrap();
    let stdout = receipt(&mut writer, OutputStream::Stdout, KNOWN.as_bytes(), 32);
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    let text = writer
        .format_capture_result(Seq(9), String::new(), stdout.info(), stderr.info())
        .unwrap();
    assert!(text.contains("text withheld by screening"));
    assert!(stdout.info().failure.is_none());
    assert_eq!(stdout.info().capture.state, CaptureState::Complete);
}

#[test]
fn final_screen_growth_cannot_break_the_total_bound() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("control\n").unwrap();
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        layout(),
        new_session(),
    )
    .unwrap();
    let source = vec![b'x'; 10_000_000];
    let stdout = receipt(&mut writer, OutputStream::Stdout, &source, source.len());
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    let prefix_len = MAX_RESULT_BYTES - 46 - "Tool result excerpt:\n".len() - 1;
    let prefix = "x".repeat(prefix_len - "control".len()) + "control";
    let before = fs.steps();
    assert_eq!(
        writer.format_capture_result(Seq(9), prefix, stdout.info(), stderr.info()),
        Err(CaptureResultError::ResultTooLarge)
    );
    assert_eq!(fs.steps(), before);
}

#[test]
fn raw_prefix_work_is_bounded_even_when_screening_would_shrink_it() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    let key = "a".repeat(4096);
    redactor.add_known_value(&key).unwrap();
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        layout(),
        new_session(),
    )
    .unwrap();
    let stdout = receipt(&mut writer, OutputStream::Stdout, b"", 2);
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    let prefix = (key + " ").repeat(33);
    let before = fs.steps();
    assert_eq!(
        writer.format_capture_result(Seq(9), prefix, stdout.info(), stderr.info()),
        Err(CaptureResultError::PrefixTooLarge)
    );
    assert_eq!(fs.steps(), before);
}
