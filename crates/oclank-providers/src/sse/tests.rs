use proptest::prelude::*;

use super::*;

fn frames(chunks: &[&[u8]]) -> Result<Vec<Frame>, InvalidReason> {
    let mut framer = Framer::new();
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend(framer.push(chunk)?);
    }
    out.extend(framer.finish()?);
    Ok(out)
}

fn data(text: &str) -> Frame {
    Frame::Data(text.to_owned())
}

const STREAM: &[u8] = b"data: {\"a\":1}\n\n: keepalive\n\nevent: ping\r\n\r\ndata: one\r\ndata: two\r\n\r\nid: 7\rretry: 100\rdata:no-space\r\rdata: [DONE]\n\n";

#[test]
fn frames_are_cut_at_blank_lines_with_comments_and_other_fields_ignored() {
    assert_eq!(
        frames(&[STREAM]).unwrap(),
        [
            data("{\"a\":1}"),
            data("one\ntwo"),
            data("no-space"),
            Frame::Done
        ]
    );
}

proptest! {
    #[test]
    fn any_chunking_yields_the_same_frames(cuts in proptest::collection::vec(0..STREAM.len(), 0..12)) {
        let mut cuts = cuts;
        cuts.sort_unstable();
        let mut chunks = Vec::new();
        let mut from = 0;
        for cut in cuts {
            chunks.push(&STREAM[from..cut]);
            from = cut;
        }
        chunks.push(&STREAM[from..]);
        prop_assert_eq!(frames(&chunks).unwrap(), frames(&[STREAM]).unwrap());
    }
}

#[test]
fn a_character_split_across_reads_is_reassembled() {
    let text = "data: {\"t\":\"héllo 日本\"}\n\n";
    let split = text.find('日').unwrap() + 1;
    let bytes = text.as_bytes();
    assert_eq!(
        frames(&[&bytes[..split], &bytes[split..]]).unwrap(),
        [data("{\"t\":\"héllo 日本\"}")]
    );
}

#[test]
fn data_that_is_not_utf8_breaks_the_protocol() {
    assert_eq!(
        frames(&[b"data: \xff\xfe\n\n"]),
        Err(InvalidReason::Protocol)
    );
}

#[test]
fn a_last_frame_without_its_blank_line_still_counts() {
    assert_eq!(frames(&[b"data: tail"]).unwrap(), [data("tail")]);
    assert_eq!(frames(&[b"data: [DONE]\n"]).unwrap(), [Frame::Done]);
    assert_eq!(frames(&[b"\n\n: only a comment"]).unwrap(), []);
}

/// A frame of exactly `bytes` bytes, its field name and line ending
/// included.
fn frame_of(bytes: usize) -> Vec<u8> {
    let mut frame = b"data: ".to_vec();
    frame.resize(bytes - 1, b'x');
    frame.push(b'\n');
    frame
}

#[test]
fn a_frame_at_its_cap_and_the_next_one_may_share_a_read() {
    let mut chunk = frame_of(MAX_FRAME_BYTES);
    chunk.extend_from_slice(b"\ndata: next\n\n");
    let mut framer = Framer::new();
    let mut out = Vec::new();
    for read in chunk.chunks(MAX_CHUNK_BYTES) {
        out.extend(framer.push(read).unwrap());
    }
    assert_eq!(out.len(), 2);
    assert_eq!(out[1], data("next"));
}

#[test]
fn a_frame_one_byte_past_its_cap_fails_however_it_arrives() {
    let frame = frame_of(MAX_FRAME_BYTES + 1);
    let mut framer = Framer::new();
    let failed = frame
        .chunks(MAX_CHUNK_BYTES)
        .map(|read| framer.push(read))
        .find_map(Result::err);
    assert_eq!(failed, Some(InvalidReason::OversizedFrame));
    // Spread over several lines of one frame, comments included.
    let mut lines = Vec::new();
    while lines.len() <= MAX_FRAME_BYTES {
        lines.extend_from_slice(b": a comment of the same frame\n");
    }
    let mut framer = Framer::new();
    let failed = lines
        .chunks(MAX_CHUNK_BYTES)
        .map(|read| framer.push(read))
        .find_map(Result::err);
    assert_eq!(failed, Some(InvalidReason::OversizedFrame));
}

#[test]
fn a_stream_of_keepalives_past_its_cap_fails() {
    let keepalives = b": keepalive\n\n".repeat(MAX_CHUNK_BYTES / 13);
    let mut framer = Framer::new();
    let mut read = 0;
    let failed = loop {
        match framer.push(&keepalives) {
            Ok(completed) => assert_eq!(completed, []),
            Err(reason) => break reason,
        }
        read += keepalives.len();
        assert!(read <= MAX_STREAM_BYTES, "the cap was never applied");
    };
    assert_eq!(failed, InvalidReason::OversizedStream);
}
