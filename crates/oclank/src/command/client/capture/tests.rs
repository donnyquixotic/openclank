use std::fs;
use std::path::Path;
use std::sync::Arc;

use oclank_core::record::{
    CapturePublishError, Layout, NewSession, OutputStream, SessionId, Writer,
};
use oclank_core::redact::Redactor;

use super::*;
use crate::fixture::{KEY, Scratch};

fn writer(root: &Path) -> (Writer, Layout) {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    let id = SessionId::generate();
    let layout = Layout::new(root.join(id.to_string()));
    let writer = Writer::create(
        Arc::new(crate::store::FileSystem),
        Arc::new(redactor),
        layout.clone(),
        NewSession {
            id,
            repository: root.to_str().unwrap().into(),
            worktree: root.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    (writer, layout)
}

fn payload_count(layout: &Layout) -> usize {
    fs::read_dir(layout.payloads()).unwrap().count()
}

#[test]
fn both_streams_reserve_only_with_the_originating_writer() {
    let scratch = Scratch::created("client-capture-context");
    let (mut origin, origin_layout) = writer(&scratch);
    let (mut other, other_layout) = writer(&scratch);
    let context = origin.capture_context();
    for (destination, matching) in [(&mut other, false), (&mut origin, true)] {
        let mut streams = Streams::new(&context).unwrap();
        streams.stdout(b"out");
        streams.stderr(b"error");
        let (stdout, stderr) = streams.finish([false; 2]);
        for (stream, prepared) in [
            (OutputStream::Stdout, stdout.unwrap()),
            (OutputStream::Stderr, stderr.unwrap()),
        ] {
            assert!(prepared.matches_context(&context));
            assert_eq!(
                prepared.matches_context(&destination.capture_context()),
                matching
            );
            let result = destination.reserve_capture(destination.next_seq(), stream, prepared);
            if matching {
                drop(result.unwrap());
            } else {
                assert!(matches!(result, Err(CapturePublishError::ContextMismatch)));
            }
        }
    }
    assert_eq!(payload_count(&origin_layout), 0);
    assert_eq!(payload_count(&other_layout), 0);
}

#[test]
fn partitioned_secrets_are_screened_with_separate_stream_counts() {
    let scratch = Scratch::created("client-capture-screening");
    let (writer, _) = writer(&scratch);
    let context = writer.capture_context();
    let mut streams = Streams::new(&context).unwrap();
    streams.stdout(b"out:");
    streams.stderr(b"err:");
    for chunk in KEY.as_bytes().chunks(3) {
        streams.stdout(chunk);
    }
    for chunk in KEY.as_bytes().chunks(7) {
        streams.stderr(chunk);
    }
    streams.stderr(b"!");
    let (stdout, stderr) = streams.finish([false; 2]);
    for (prepared, count, expected) in [
        (stdout.unwrap(), KEY.len() + 4, "out:[REDACTED:credential]"),
        (stderr.unwrap(), KEY.len() + 5, "err:[REDACTED:credential]!"),
    ] {
        let info = prepared.info();
        assert_eq!(info.bytes_total, u64::try_from(count).unwrap());
        assert!(!info.failed);
        for sample in [&info.inline, &info.retained] {
            assert_eq!(sample.text, expected);
            assert_eq!(sample.omitted_bytes, 0);
            assert!(!sample.withheld);
        }
    }
}

#[test]
fn input_failure_marks_only_its_own_stream() {
    let scratch = Scratch::created("client-capture-failure");
    let (writer, layout) = writer(&scratch);
    let context = writer.capture_context();
    for failed in [[true, false], [false, true], [true, true]] {
        let mut streams = Streams::new(&context).unwrap();
        streams.stdout(b"out");
        streams.stderr(b"error");
        let (stdout, stderr) = streams.finish(failed);
        for (prepared, failed, bytes, text) in [
            (stdout.unwrap(), failed[0], 3, "out"),
            (stderr.unwrap(), failed[1], 5, "error"),
        ] {
            assert_eq!(prepared.info().failed, failed);
            assert_eq!(prepared.info().bytes_total, bytes);
            assert_eq!(prepared.info().retained.text, text);
        }
    }
    assert_eq!(payload_count(&layout), 0);
}

#[test]
fn dropping_or_finishing_collection_never_publishes_payloads() {
    let scratch = Scratch::created("client-capture-deferred");
    let (writer, layout) = writer(&scratch);
    let context = writer.capture_context();
    for finish in [false, true] {
        let mut streams = Streams::new(&context).unwrap();
        streams.stdout(&vec![b'o'; 20 * 1024]);
        streams.stderr(&vec![b'e'; 10 * 1024]);
        assert_eq!(payload_count(&layout), 0);
        if finish {
            let (stdout, stderr) = streams.finish([false; 2]);
            assert_eq!(stdout.unwrap().info().bytes_total, 20 * 1024);
            assert_eq!(stderr.unwrap().info().bytes_total, 10 * 1024);
        } else {
            drop(streams);
        }
        assert_eq!(payload_count(&layout), 0);
    }
}
