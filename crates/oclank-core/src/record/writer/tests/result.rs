//! Protected prefixes, bounded capture excerpts and complete-field screening.

use crate::capture::MAX_RESULT_BYTES;

use super::*;

fn receipt(
    writer: &mut Writer,
    stream: OutputStream,
    bytes: &[u8],
    inline: usize,
) -> PublishedCapture {
    receipt_bounds(writer, stream, bytes, (inline, inline))
}

fn receipt_bounds(
    writer: &mut Writer,
    stream: OutputStream,
    bytes: &[u8],
    ends: (usize, usize),
) -> PublishedCapture {
    let context = writer.capture_context();
    let mut collector = context.with_bounds(ends.0, ends.1, 32, 32).unwrap();
    collector.push(bytes).unwrap();
    writer
        .reserve_capture(Seq(9), stream, collector.finish().unwrap())
        .unwrap()
        .publish()
}

fn maximum_prefix(
    writer: &Writer,
    stdout: &PublishedInfo,
    stderr: &PublishedInfo,
    suffix: &str,
) -> usize {
    let mut fits = suffix.len();
    let mut refused = MAX_RESULT_BYTES;
    while fits + 1 < refused {
        let middle = usize::midpoint(fits, refused);
        let prefix = "p".repeat(middle - suffix.len()) + suffix;
        match writer.format_capture_result(Seq(9), prefix, stdout, stderr) {
            Err(CaptureResultError::RequiredTextTooLarge) => refused = middle,
            Ok(_) | Err(CaptureResultError::ResultTooLarge) => fits = middle,
            Err(error) => panic!("unexpected prefix fixture error: {error}"),
        }
    }
    fits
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
    assert!(text.contains("stdout: text withheld by screening"));
    assert!(stdout.info().failure.is_none());
    assert_eq!(stdout.info().capture.state, CaptureState::Complete);
}

#[test]
fn final_screen_growth_cannot_break_the_total_bound() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    for value in ["control\n", "tion 9\n\n", "tes 94\n\n", "ext:\nxxx"] {
        redactor.add_known_spelling(value).unwrap();
    }
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        layout(),
        new_session(),
    )
    .unwrap();
    let source = vec![b'x'; 10_000];
    let stdout = receipt(&mut writer, OutputStream::Stdout, &source, source.len());
    let stderr = receipt(&mut writer, OutputStream::Stderr, &source, source.len());
    assert_eq!(stdout.info().capture.bytes_retained, 94);
    let before = fs.steps();
    let fits = maximum_prefix(&writer, stdout.info(), stderr.info(), "control");
    let prefix = |len| "p".repeat(len - "control".len()) + "control";
    assert_eq!(
        writer.format_capture_result(Seq(9), prefix(fits - 12), stdout.info(), stderr.info()),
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

#[test]
fn mandatory_facts_survive_both_large_streams_and_zero_or_asymmetric_samples() {
    for ends in [
        ((0, 0), (1, 0)),
        ((0, 1), (0, 0)),
        ((160_000, 160_000), (160_000, 160_000)),
    ] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let source = vec![b'x'; 300_000];
        fs.plan(2, Fault::Fail);
        let stdout = receipt_bounds(&mut writer, OutputStream::Stdout, &source, ends.0);
        let mut other = source;
        other.push(0xff);
        let stderr = receipt_bounds(&mut writer, OutputStream::Stderr, &other, ends.1);
        let before = fs.steps();
        let text = writer
            .format_capture_result(
                Seq(9),
                "p".repeat(MAX_RESULT_BYTES / 2),
                stdout.info(),
                stderr.info(),
            )
            .unwrap();
        for notice in [
            "operation 9",
            "stdout: capture failed",
            "stderr: capture sampled",
            "stdout: retention failed during write",
            "stderr: invalid UTF-8 replaced",
            "stdout inline text:",
            "stderr inline text:",
        ] {
            assert!(text.contains(notice), "{notice}");
        }
        assert!(text.contains("source bytes observed 300000; retained text bytes 0"));
        assert!(text.contains(&format!(
            "source bytes observed 300001; retained text bytes {}",
            stderr.info().capture.bytes_retained
        )));
        assert!(text.len() <= MAX_RESULT_BYTES);
        assert_eq!(
            writer.format_capture_result(Seq(9), "p".repeat(131_004), stdout.info(), stderr.info()),
            Err(CaptureResultError::RequiredTextTooLarge)
        );
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn withholding_introduced_by_fixed_formatting_gets_its_own_notice() {
    for label in ["Retained", "Tool result", "control notice", "inline text"] {
        let fs = new_fs();
        let mut redactor = Redactor::new();
        redactor.add_known_spelling(label).unwrap();
        redactor.add_known_value("REDACTED").unwrap();
        let mut writer = Writer::create(
            Arc::new(fs.clone()),
            Arc::new(redactor),
            layout(),
            new_session(),
        )
        .unwrap();
        let source = vec![b'x'; 100_000];
        let stdout = receipt(&mut writer, OutputStream::Stdout, &source, source.len());
        let stderr = receipt(&mut writer, OutputStream::Stderr, &source, source.len());
        assert!(!stdout.info().withheld && !stderr.info().withheld);
        let before = fs.steps();
        let text = writer
            .format_capture_result(
                Seq(9),
                "control notice".to_owned(),
                stdout.info(),
                stderr.info(),
            )
            .unwrap();
        assert!(text.contains("Result text withheld by screening."));
        assert!(text.contains("stdout: capture sampled"));
        assert!(text.contains("stderr: capture sampled"));
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn withholding_introduced_by_a_new_content_cut_is_reported() {
    let fs = new_fs();
    let mut redactor = Redactor::new();
    for value in ["a0\n[oclan", "REDACTED"] {
        redactor.add_known_spelling(value).unwrap();
    }
    let mut writer = Writer::create(
        Arc::new(fs.clone()),
        Arc::new(redactor),
        layout(),
        new_session(),
    )
    .unwrap();
    let stdout = receipt(&mut writer, OutputStream::Stdout, b"a0123456789z", 32);
    let stderr = receipt(&mut writer, OutputStream::Stderr, b"", 2);
    assert!(!stdout.info().withheld && !stderr.info().withheld);
    let fits = maximum_prefix(&writer, stdout.info(), stderr.info(), "");
    let before = fs.steps();
    let text = writer
        .format_capture_result(Seq(9), "p".repeat(fits - 8), stdout.info(), stderr.info())
        .unwrap();
    assert!(text.contains("Result text withheld by screening."));
    assert!(text.contains("stdout: capture complete"));
    assert!(text.contains("stderr: capture complete"));
    assert_eq!(fs.steps(), before);
}
