use super::{CaptureBuffer, CaptureError, INLINE_END_BYTES, MAX_MARKER_BYTES, RETAINED_END_BYTES};
use proptest::prelude::*;

fn collect(head: usize, tail: usize, chunks: &[&[u8]]) -> CaptureBuffer {
    let mut capture = CaptureBuffer::new(head, tail).expect("valid bounds");
    for chunk in chunks {
        capture.push(chunk).expect("bounded test input");
    }
    capture
}

#[test]
fn defaults_pin_the_inline_and_retained_bounds() {
    assert_eq!(INLINE_END_BYTES, 4096);
    assert_eq!(RETAINED_END_BYTES, 8_388_608);
}

#[test]
fn empty_and_exact_capacity_captures_are_complete() {
    for bytes in [b"".as_slice(), b"a", b"abcd", b"abcdef"] {
        let capture = collect(2, 4, &[bytes]);
        assert_eq!(capture.bytes_total(), bytes.len() as u64);
        assert_eq!(capture.bytes_omitted(), 0);
        assert_eq!(capture.into_bytes(), bytes);
    }
}

#[test]
fn one_byte_over_capacity_adds_the_exact_omission_marker() {
    let capture = collect(2, 4, &[b"abcdefg"]);
    assert_eq!(capture.bytes_total(), 7);
    assert_eq!(capture.bytes_omitted(), 1);
    assert_eq!(capture.into_bytes(), b"ab\n[oclank: 1 bytes omitted]\ndefg");
}

#[test]
fn a_large_chunk_replaces_the_rolling_tail() {
    let capture = collect(3, 4, &[b"abcdefgh", b"ijklmnopqrstuvwxyz"]);
    assert_eq!(capture.bytes_total(), 26);
    assert_eq!(capture.bytes_omitted(), 19);
    assert_eq!(
        capture.into_bytes(),
        b"abc\n[oclank: 19 bytes omitted]\nwxyz"
    );
}

#[test]
fn zero_bounds_still_count_every_source_byte() {
    for (head, tail, expected) in [
        (0, 0, b"\n[oclank: 6 bytes omitted]\n".as_slice()),
        (0, 2, b"\n[oclank: 4 bytes omitted]\nef"),
        (2, 0, b"ab\n[oclank: 4 bytes omitted]\n"),
    ] {
        let capture = collect(head, tail, &[b"abc", b"def"]);
        assert_eq!(capture.bytes_total(), 6);
        assert_eq!(capture.into_bytes(), expected);
    }
}

#[test]
fn byte_boundaries_preserve_non_utf8_and_split_characters() {
    let capture = collect(1, 1, &[&[0xff, 0xe2], &[0x82, 0xac, 0xfe]]);
    assert_eq!(capture.bytes_total(), 5);
    assert_eq!(
        capture.into_bytes(),
        b"\xff\n[oclank: 3 bytes omitted]\n\xfe"
    );
}

#[test]
fn debug_never_contains_the_retained_bytes() {
    let capture = collect(32, 32, &[b"a-private-output-value"]);
    let debug = format!("{capture:?}");
    assert_eq!(
        debug,
        "CaptureBuffer { head_bound: 32, tail_bound: 32, bytes_total: 22, bytes_omitted: 0, .. }"
    );
}

#[test]
fn bounds_and_counter_overflow_are_refused_without_mutation() {
    assert!(matches!(
        CaptureBuffer::new(usize::MAX, 1),
        Err(CaptureError::BoundOverflow)
    ));
    let mut capture = collect(1, 1, &[b"ab"]);
    capture.total = u64::MAX;
    assert_eq!(capture.push(b"c"), Err(CaptureError::CountOverflow));
    assert_eq!(capture.bytes_total(), u64::MAX);
    assert_eq!(capture.head, b"a");
    assert_eq!(capture.tail.iter().copied().collect::<Vec<_>>(), b"b");
}

#[test]
fn constructor_reserves_marker_space_within_the_vector_limit_without_allocating() {
    let marker = format!("\n[oclank: {} bytes omitted]\n", u64::MAX);
    assert_eq!(MAX_MARKER_BYTES, marker.len());
    let limit = isize::MAX as usize - MAX_MARKER_BYTES;
    for (head, tail) in [
        (limit - 1, 0),
        (limit, 0),
        (0, limit),
        (limit / 2, limit - limit / 2),
    ] {
        let capture = CaptureBuffer::new(head, tail).expect("representable final capacity");
        assert_eq!(capture.head.capacity(), 0);
        assert_eq!(capture.tail.capacity(), 0);
        assert_eq!(capture.bytes_total(), 0);
    }
    for (head, tail) in [
        (limit + 1, 0),
        (limit, 1),
        (0, isize::MAX as usize),
        (usize::MAX, 1),
    ] {
        assert!(matches!(
            CaptureBuffer::new(head, tail),
            Err(CaptureError::BoundOverflow)
        ));
    }
}

proptest! {
    #[test]
    fn arbitrary_chunking_matches_a_whole_stream(
        input in proptest::collection::vec(any::<u8>(), 0..4096),
        head in 0..64_usize,
        tail in 0..64_usize,
        chunk_size in 1..128_usize,
    ) {
        let mut capture = CaptureBuffer::new(head, tail).expect("small bounds");
        for chunk in input.chunks(chunk_size) {
            capture.push(chunk).expect("small input");
            capture.push(&[]).expect("empty chunk");
            prop_assert!(capture.head.len() <= head);
            prop_assert!(capture.tail.len() <= tail);
        }
        let kept = input.len().min(head + tail);
        let omitted = input.len() - kept;
        prop_assert_eq!(capture.bytes_total(), input.len() as u64);
        prop_assert_eq!(capture.bytes_omitted(), omitted as u64);
        let expected = if omitted == 0 {
            input.clone()
        } else {
            let mut bytes = input[..head].to_vec();
            bytes.extend_from_slice(format!("\n[oclank: {omitted} bytes omitted]\n").as_bytes());
            bytes.extend_from_slice(&input[input.len() - tail..]);
            bytes
        };
        prop_assert_eq!(capture.into_bytes(), expected);
    }
}
