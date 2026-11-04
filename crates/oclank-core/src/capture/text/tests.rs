use super::Utf8CaptureBuffer;
use proptest::prelude::*;

impl Utf8CaptureBuffer {
    pub(crate) fn seed_total(&mut self, total: u64) {
        self.0.total = total;
    }
}

fn sample(head: usize, tail: usize, chunks: &[&str]) -> (String, u64) {
    let mut buffer = Utf8CaptureBuffer::new(head, tail).expect("valid bounds");
    let mut total = 0;
    for chunk in chunks {
        buffer.push(chunk).expect("small input");
        total += chunk.len() as u64;
        assert_eq!(buffer.bytes_total(), total);
        assert!(buffer.0.head.len() <= head);
        assert!(buffer.0.tail.len() <= tail);
    }
    let sample = buffer.finish().expect("UTF-8 input");
    let omitted = sample.omitted_bytes();
    (sample.into_text(), omitted)
}

#[test]
fn exact_fit_preserves_characters_split_between_the_two_buffers() {
    assert_eq!(sample(2, 7, &["a€𐀀z"]), ("a€𐀀z".into(), 0));
    assert_eq!(sample(0, 0, &[""]), (String::new(), 0));
    assert_eq!(sample(4, 0, &["a€"]), ("a€".into(), 0));
}

#[test]
fn boundary_trimming_counts_every_omitted_utf8_byte() {
    for (head, tail, expected, omitted) in [
        (2, 2, "a\n[oclank: 7 bytes omitted]\nz", 7),
        (0, 4, "\n[oclank: 8 bytes omitted]\nz", 8),
        (4, 0, "a€\n[oclank: 5 bytes omitted]\n", 5),
        (0, 0, "\n[oclank: 9 bytes omitted]\n", 9),
        (2, 1, "a\n[oclank: 7 bytes omitted]\nz", 7),
    ] {
        assert_eq!(sample(head, tail, &["a€𐀀z"]), (expected.into(), omitted));
    }
}

#[test]
fn every_text_partition_gives_the_same_sample() {
    let text = "a¢€𐀀z";
    let boundaries: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    for mask in 0..1_usize << (boundaries.len() - 1) {
        let mut chunks = Vec::new();
        let mut start = 0;
        for (bit, end) in boundaries[1..].iter().copied().enumerate() {
            if mask & (1 << bit) != 0 {
                chunks.push(&text[start..end]);
                chunks.push("");
                start = end;
            }
        }
        chunks.push(&text[start..]);
        for (head, tail) in [(0, 0), (1, 2), (2, 4), (5, 8), (12, 0)] {
            assert_eq!(sample(head, tail, &chunks), sample(head, tail, &[text]));
        }
    }
}

#[test]
fn debug_exposes_metadata_without_raw_or_numeric_content() {
    let mut buffer = Utf8CaptureBuffer::new(32, 32).expect("valid bounds");
    buffer.push("private-output-value").expect("small input");
    assert_eq!(
        format!("{buffer:?}"),
        "Utf8CaptureBuffer(CaptureBuffer { head_bound: 32, tail_bound: 32, bytes_total: 20, bytes_omitted: 0, .. })"
    );
    let sample = buffer.finish().expect("UTF-8 input");
    assert_eq!(
        format!("{sample:?}"),
        "Utf8Sample { text_bytes: 20, omitted_bytes: 0, .. }"
    );
}

proptest! {
    #[test]
    fn arbitrary_unicode_matches_string_boundary_oracle(
        chars in proptest::collection::vec(any::<char>(), 0..256),
        head in 0..64_usize,
        tail in 0..64_usize,
        chunk_chars in 1..32_usize,
    ) {
        let text: String = chars.iter().collect();
        let owned: Vec<String> = chars.chunks(chunk_chars).map(|chars| chars.iter().collect()).collect();
        let chunks: Vec<&str> = owned.iter().map(String::as_str).collect();
        let (actual, omitted) = sample(head, tail, &chunks);
        let (expected, expected_omitted) = if text.len() <= head + tail {
            (text, 0)
        } else {
            let end = text.floor_char_boundary(head);
            let start = text.ceil_char_boundary(text.len() - tail);
            let omitted = start - end;
            (format!("{}\n[oclank: {omitted} bytes omitted]\n{}", &text[..end], &text[start..]), omitted as u64)
        };
        prop_assert_eq!(actual, expected);
        prop_assert_eq!(omitted, expected_omitted);
    }
}
