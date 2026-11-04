use super::*;
use proptest::prelude::*;

fn with_keys(values: &[&str]) -> CaptureContext {
    let mut redactor = Redactor::new();
    for value in values {
        redactor.add_known_spelling(value).expect("bounded fixture");
    }
    CaptureContext::new(Arc::new(redactor))
}

fn collect(context: &CaptureContext, input: &[u8], chunk: usize) -> PreparedCapture {
    let mut collector = context.with_bounds(2, 3, 128, 128).expect("bounds");
    for bytes in input.chunks(chunk) {
        collector.push(bytes).expect("representable counters");
        assert!(collector.stage.len() < CHUNK_BYTES);
        assert!(
            collector
                .stream
                .as_ref()
                .is_none_or(|stream| stream.held_bytes() <= PENDING_BYTES)
        );
    }
    collector.finish().expect("UTF-8 samples")
}

#[test]
fn raw_counts_replacement_and_samples_are_independent() {
    let context = with_keys(&["secretxx"]);
    let prepared = collect(&context, b"secretxx\xff", 1);
    let info = prepared.info();
    assert_eq!(info.bytes_total, 9);
    assert!(info.replaced);
    assert!(!info.failed);
    assert_eq!(info.retained.text, "[REDACTED:credential]\u{fffd}");
    assert_eq!(info.retained.omitted_bytes, 0);
    assert_eq!(info.inline.omitted_bytes, 19);
    assert!(prepared.matches_context(&context));
    assert!(!prepared.matches_context(&with_keys(&[])));
    assert!(!prepared.matches_context(&with_keys(&["otherkey"])));
}

#[test]
fn canonical_pieces_ignore_transport_splits() {
    let context = with_keys(&["secretxx"]);
    let mut input = vec![b'x'; CHUNK_BYTES - 2];
    input.extend_from_slice("€secretxx".as_bytes());
    input.extend(vec![b'y'; CHUNK_BYTES + 4]);
    let expected = collect(&context, &input, input.len());
    for chunk in [1, 7, CHUNK_BYTES - 1, CHUNK_BYTES, CHUNK_BYTES + 1] {
        assert_eq!(collect(&context, &input, chunk).info(), expected.info());
    }
}

#[test]
fn canonical_stage_uses_the_longest_utf8_prefix_within_64_kib() {
    let context = with_keys(&[]);
    let mut collector = context.with_bounds(0, 0, 0, 0).expect("bounds");
    collector.push(&vec![b'x'; 65_535]).expect("small source");
    assert_eq!(collector.stage.len(), 65_535);
    collector.push("€".as_bytes()).expect("small source");
    assert_eq!(collector.stage, "€");
    collector.push(&vec![b'x'; 65_533]).expect("small source");
    assert_eq!(collector.stage, "");
}

#[test]
fn overlapping_values_withhold_whole_stream_without_capture_failure() {
    let first = "a".repeat(4093);
    let second = "a".repeat(4091);
    let context = with_keys(&[&first, &second]);
    let mut boundary = context.with_bounds(0, 0, 0, 0).expect("bounds");
    boundary.push(&vec![b'a'; 131_072]).expect("pending bound");
    assert!(!boundary.withheld);
    assert_eq!(
        boundary.stream.as_ref().expect("screening").held_bytes(),
        131_072
    );
    boundary
        .push(&vec![b'a'; 65_536])
        .expect("whole withholding");
    assert!(boundary.withheld);
    let mut input = b"safe-released-prefix\n".to_vec();
    input.extend(vec![b'a'; 3 * CHUNK_BYTES]);
    for chunk in [1, CHUNK_BYTES - 1, CHUNK_BYTES, CHUNK_BYTES + 1] {
        let mut collector = context.with_bounds(2, 3, 128, 128).expect("bounds");
        for bytes in input.chunks(chunk) {
            collector.push(bytes).expect("bounded pending fallback");
        }
        assert!(collector.withheld);
        assert!(collector.stream.is_none());
        assert_eq!(collector.stage, "");
        collector.push(b"more").expect("continued source count");
        let prepared = collector.finish().expect("UTF-8 samples");
        assert_eq!(prepared.info.bytes_total, input.len() as u64 + 4);
        assert!(!prepared.info.failed);
        for sample in [&prepared.info.inline, &prepared.info.retained] {
            assert_eq!(sample.text, WITHHELD_MESSAGE);
            assert!(sample.withheld);
        }
    }
}

#[test]
fn source_and_presentation_overflow_withhold_and_fail() {
    let context = with_keys(&[]);
    let mut collector = context.with_bounds(0, 0, 0, 0).expect("bounds");
    collector.source_count = SourceCount::Exact(u64::MAX - 1);
    for bytes in [b"xy".as_slice(), b"z"] {
        assert_eq!(collector.push(bytes), Err(CaptureError::CountOverflow));
    }
    let prepared = collector.finish().expect("UTF-8 samples");
    assert_eq!(prepared.info.bytes_total, u64::MAX - 1);
    assert!(prepared.info.failed);
    assert!(prepared.info.retained.withheld);
    assert_eq!(prepared.info.retained.omitted_bytes, 3);
    for retained in [false, true] {
        let mut collector = context.with_bounds(0, 0, 0, 0).expect("bounds");
        if retained {
            collector.retained.seed_total(u64::MAX);
        } else {
            collector.inline.seed_total(u64::MAX);
        }
        assert_eq!(
            collector.push(&vec![b'x'; CHUNK_BYTES]),
            Err(CaptureError::CountOverflow)
        );
        collector.push(b"more").expect("continued source count");
        let prepared = collector.finish().expect("UTF-8 samples");
        assert_eq!(prepared.info.bytes_total, CHUNK_BYTES as u64 + 4);
        assert!(prepared.info.failed);
        assert!(prepared.info.retained.withheld);
    }
}

#[test]
fn finalization_recovery_withholds_and_preserves_source_counts() {
    let first = "a".repeat(4093);
    let second = "a".repeat(4091);
    let context = with_keys(&[&first, &second]);
    let mut collector = context.with_bounds(32, 32, 32, 32).expect("bounds");
    collector
        .push(&vec![b'a'; 131_073])
        .expect("bounded pushes");
    assert!(!collector.withheld);
    let prepared = collector.finish().expect("whole withholding");
    assert_eq!(prepared.info.bytes_total, 131_073);
    assert!(!prepared.info.failed);
    for sample in [&prepared.info.inline, &prepared.info.retained] {
        assert_eq!(sample.text, WITHHELD_MESSAGE);
        assert!(sample.withheld);
    }

    for (values, input) in [(&[][..], b"x".as_slice()), (&["secretxx"][..], b"secr")] {
        let context = with_keys(values);
        for retained in [false, true] {
            let mut collector = context.with_bounds(32, 32, 32, 32).expect("bounds");
            collector.push(input).expect("small source");
            if retained {
                collector.retained.seed_total(u64::MAX);
            } else {
                collector.inline.seed_total(u64::MAX);
            }
            let prepared = collector.finish().expect("overflow recovery");
            assert_eq!(prepared.info.bytes_total, input.len() as u64);
            assert!(prepared.info.failed);
            for sample in [&prepared.info.inline, &prepared.info.retained] {
                assert_eq!(sample.text, WITHHELD_MESSAGE);
                assert!(sample.withheld);
            }
        }
    }
}

#[test]
fn composed_samples_are_screened_whole_without_unsafe_recut() {
    for values in [&["a\n[oclan", "mitted]\nz"][..], &["a\n[oclan", "REDACTED"]] {
        let context = with_keys(values);
        let mut collector = context.with_bounds(1, 1, 32, 32).expect("bounds");
        collector.push(b"a0123456789z").expect("small source");
        let prepared = collector.finish().expect("UTF-8 samples");
        assert_eq!(prepared.info.inline.text, WITHHELD_MESSAGE);
        assert_eq!(prepared.info.inline.omitted_bytes, 10);
        assert!(prepared.info.inline.withheld);
        assert_eq!(prepared.info.retained.text, "a0123456789z");
        assert!(!prepared.info.failed);
    }
}

#[test]
fn failed_input_finishes_incomplete_utf8_and_safe_observed_prefix() {
    let context = with_keys(&["secretxx"]);
    let mut collector = context.with_bounds(32, 32, 32, 32).expect("bounds");
    collector.push(b"secretxx\xf0\x9f").expect("small source");
    let prepared = collector.fail().expect("UTF-8 samples");
    assert_eq!(prepared.info.bytes_total, 10);
    assert!(prepared.info.failed);
    assert!(prepared.info.replaced);
    assert_eq!(prepared.info.retained.text, "[REDACTED:credential]\u{fffd}");
}

#[test]
fn all_debug_surfaces_expose_only_metadata() {
    let context = with_keys(&[]);
    let mut collector = context.with_bounds(32, 32, 32, 32).expect("bounds");
    collector
        .push(b"private-output-value")
        .expect("small source");
    assert_eq!(
        format!("{collector:?}"),
        "CaptureCollector { bytes_total: 20, failed: false, replaced: false, withheld: false, .. }"
    );
    let prepared = collector.finish().expect("UTF-8 samples");
    assert_eq!(
        format!("{prepared:?}"),
        concat!(
            "PreparedCapture { context: CaptureContext(Redactor { known_values: 0 }), info: PreparedInfo { bytes_total: 20, failed: false, replaced: false, ",
            "inline: TextSample { text_bytes: 20, omitted_bytes: 0, withheld: false, .. }, retained: TextSample { text_bytes: 20, omitted_bytes: 0, withheld: false, .. } } }"
        )
    );
}

proptest! {
    #[test]
    fn arbitrary_bytes_preserve_partitioned_screening(
        mut input in proptest::collection::vec(any::<u8>(), 0..2048),
        chunk in 1..128_usize,
    ) {
        let context = with_keys(&["secretxx"]);
        input.splice(input.len() / 2..input.len() / 2, b"secretxx".iter().copied());
        let expected = collect(&context, &input, input.len());
        let actual = collect(&context, &input, chunk);
        prop_assert_eq!(actual.info(), expected.info());
        prop_assert!(!actual.info.retained.text.contains("secretxx"));
        prop_assert_eq!(actual.info.bytes_total, input.len() as u64);
    }
}
