use super::Utf8Decoder;
use proptest::prelude::*;

fn project(chunks: &[&[u8]]) -> (String, bool) {
    let mut decoder = Utf8Decoder::new();
    let mut text = String::new();
    let mut emit = |piece: &str| {
        text.push_str(piece);
        Ok::<(), ()>(())
    };
    for chunk in chunks {
        decoder.push(chunk, &mut emit).expect("infallible sink");
        assert!(decoder.pending_len <= 3);
    }
    let replaced = decoder.finish(emit).expect("infallible sink");
    (text, replaced)
}

#[test]
fn every_partition_preserves_valid_and_invalid_sequences() {
    for input in [
        b"a\xc2\xa2\xe2\x82\xac\xf0\x9f\x92\xa9".as_slice(),
        b"\xe2\x82\xffa\xf0\x9f\x92",
        b"\xe0\x80\xed\xa0\x80\xf4\x90\x80\x80",
        b"\xff\xfe\xc0\xaf\r\n\0",
    ] {
        let expected = String::from_utf8_lossy(input);
        for mask in 0..1_usize << (input.len() - 1) {
            let mut chunks = Vec::new();
            let mut start = 0;
            for end in 1..input.len() {
                if mask & (1 << (end - 1)) != 0 {
                    chunks.push(&input[start..end]);
                    chunks.push(&[]);
                    start = end;
                }
            }
            chunks.push(&input[start..]);
            assert_eq!(
                project(&chunks),
                (expected.to_string(), std::str::from_utf8(input).is_err())
            );
        }
    }
}

#[test]
fn incomplete_input_waits_until_completion_or_finish() {
    let mut decoder = Utf8Decoder::new();
    let mut text = String::new();
    for bytes in [b"\xf0".as_slice(), b"", b"\x9f", b"\x92"] {
        decoder
            .push(bytes, |piece| {
                text.push_str(piece);
                Ok::<(), ()>(())
            })
            .expect("infallible sink");
        assert_eq!(text, "");
        assert!(!decoder.replaced);
    }
    assert!(
        decoder
            .finish(|piece| {
                text.push_str(piece);
                Ok::<(), ()>(())
            })
            .expect("infallible sink")
    );
    assert_eq!(text, "\u{fffd}");
    assert_eq!(project(&[b"\xf0\x9f", b"\x92\xa9"]), ("💩".into(), false));
}

#[test]
fn literal_replacement_characters_are_valid_input() {
    assert_eq!(
        project(&["\u{fffd}".as_bytes()]),
        ("\u{fffd}".into(), false)
    );
    assert_eq!(project(&[b""]), (String::new(), false));
    assert_eq!(project(&[b"a\xffb"]), ("a\u{fffd}b".into(), true));
}

#[test]
fn callback_failure_stops_emission_and_is_propagated() {
    for fail_at in 1..=3 {
        let mut decoder = Utf8Decoder::new();
        let mut seen = Vec::new();
        assert_eq!(
            decoder.push(b"a\xffb", |piece| {
                seen.push(piece.to_owned());
                if seen.len() == fail_at {
                    Err("sink")
                } else {
                    Ok(())
                }
            }),
            Err("sink")
        );
        assert_eq!(seen, ["a", "\u{fffd}", "b"][..fail_at]);
    }
    let mut decoder = Utf8Decoder::new();
    decoder
        .push(b"\xe2\x82", |_| Ok::<(), ()>(()))
        .expect("held");
    let mut seen = Vec::new();
    assert_eq!(
        decoder.push(b"\xactail", |piece| {
            seen.push(piece.to_owned());
            Err("completed sink")
        }),
        Err("completed sink")
    );
    assert_eq!(seen, ["€"]);
    let mut decoder = Utf8Decoder::new();
    decoder
        .push(b"\xe2\x82", |_| Ok::<(), ()>(()))
        .expect("held");
    assert_eq!(decoder.finish(|_| Err("final sink")), Err("final sink"));
    assert_eq!(Utf8Decoder::new().finish(|_| Err("unused")), Ok(false));
}

#[test]
fn debug_exposes_only_pending_length_and_replacement_state() {
    let mut decoder = Utf8Decoder::new();
    decoder
        .push(b"\xf0\x9f\x92", |_| Ok::<(), ()>(()))
        .expect("held");
    assert_eq!(
        format!("{decoder:?}"),
        "Utf8Decoder { pending_bytes: 3, replaced: false, .. }"
    );
}

proptest! {
    #[test]
    fn arbitrary_bytes_and_chunk_sizes_match_whole_projection(
        input in proptest::collection::vec(any::<u8>(), 0..4096),
        chunk_size in 1..128_usize,
    ) {
        let chunks: Vec<&[u8]> = input.chunks(chunk_size).collect();
        let (text, replaced) = project(&chunks);
        prop_assert_eq!(text, String::from_utf8_lossy(&input));
        prop_assert_eq!(replaced, std::str::from_utf8(&input).is_err());
    }
}
