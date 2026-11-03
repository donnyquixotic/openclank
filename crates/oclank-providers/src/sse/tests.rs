use proptest::prelude::*;

use super::*;

/// The frames `chunks` deliver, and the error that ended them, if any.
fn frames(chunks: &[&[u8]]) -> (Vec<Frame>, Option<InvalidReason>) {
    let mut framer = Framer::new();
    let mut out = Vec::new();
    for chunk in chunks {
        if let Err(reason) = framer.push(chunk, &mut out) {
            return (out, Some(reason));
        }
    }
    match framer.finish() {
        Ok(last) => {
            out.extend(last);
            (out, None)
        }
        Err(reason) => (out, Some(reason)),
    }
}

fn ok(chunks: &[&[u8]]) -> Vec<Frame> {
    let (frames, error) = frames(chunks);
    assert_eq!(error, None);
    frames
}

/// Pushes one read, keeping only the error.
fn push(framer: &mut Framer, read: &[u8]) -> Result<Vec<Frame>, InvalidReason> {
    let mut out = Vec::new();
    framer.push(read, &mut out).map(|()| out)
}

fn data(text: &str) -> Frame {
    Frame::Data(text.to_owned())
}

const STREAM: &[u8] = b"data: {\"a\":1}\n\n: keepalive\n\nevent: ping\r\n\r\ndata: one\r\ndata: two\r\n\r\nid: 7\rretry: 100\rdata:no-space\r\rdata: [DONE]\n\n";

#[test]
fn frames_are_cut_at_blank_lines_with_comments_and_other_fields_ignored() {
    assert_eq!(
        ok(&[STREAM]),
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
        prop_assert_eq!(ok(&chunks), ok(&[STREAM]));
    }
}

#[test]
fn a_character_split_across_reads_is_reassembled() {
    let text = "data: {\"t\":\"héllo 日本\"}\n\n";
    let split = text.find('日').unwrap() + 1;
    let bytes = text.as_bytes();
    assert_eq!(
        ok(&[&bytes[..split], &bytes[split..]]),
        [data("{\"t\":\"héllo 日本\"}")]
    );
}

#[test]
fn data_that_is_not_utf8_breaks_the_protocol() {
    assert_eq!(
        frames(&[b"data: \xff\xfe\n\n"]),
        (Vec::new(), Some(InvalidReason::Protocol))
    );
}

#[test]
fn a_last_frame_without_its_blank_line_still_counts() {
    assert_eq!(ok(&[b"data: tail"]), [data("tail")]);
    assert_eq!(ok(&[b"data: [DONE]\n"]), [Frame::Done]);
    assert_eq!(ok(&[b"\n\n: only a comment"]), []);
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
        framer.push(read, &mut out).unwrap();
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
        .map(|read| push(&mut framer, read))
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
        .map(|read| push(&mut framer, read))
        .find_map(Result::err);
    assert_eq!(failed, Some(InvalidReason::OversizedFrame));
}

#[test]
fn a_stream_of_keepalives_past_its_cap_fails() {
    let keepalives = b": keepalive\n\n".repeat(MAX_CHUNK_BYTES / 13);
    let mut framer = Framer::new();
    let mut read = 0;
    let failed = loop {
        match push(&mut framer, &keepalives) {
            Ok(completed) => assert_eq!(completed, []),
            Err(reason) => break reason,
        }
        read += keepalives.len();
        assert!(read <= MAX_STREAM_BYTES, "the cap was never applied");
    };
    assert_eq!(failed, InvalidReason::OversizedStream);
}

#[test]
fn frames_before_an_error_are_delivered_however_the_reads_fall() {
    let stream: &[u8] = b"data: valid\n\ndata: [DONE]\n\ndata: \xff\n\n";
    let together = frames(&[stream]);
    let apart = frames(&[&stream[..14], &stream[14..28], &stream[28..]]);
    assert_eq!(together, apart);
    assert_eq!(
        together,
        (
            vec![data("valid"), Frame::Done],
            Some(InvalidReason::Protocol)
        )
    );
}

#[test]
fn the_frames_before_the_stream_cap_are_delivered_however_the_reads_fall() {
    let tail: &[u8] = b"data: [DONE]\n\n\n";
    let fill = b": pad\n\n".repeat(MAX_CHUNK_BYTES / 7);
    let room = MAX_STREAM_BYTES - (tail.len() - 1);
    let deliver = |split: bool| {
        let mut framer = Framer::new();
        let mut out = Vec::new();
        let mut sent = 0;
        while sent + fill.len() <= room {
            framer.push(&fill, &mut out).unwrap();
            sent += fill.len();
        }
        let pad = b"\n".repeat(room - sent);
        framer.push(&pad, &mut out).unwrap();
        let result = if split {
            framer
                .push(&tail[..tail.len() - 1], &mut out)
                .and_then(|()| framer.push(&tail[tail.len() - 1..], &mut out))
        } else {
            framer.push(tail, &mut out)
        };
        (out, result)
    };
    let together = deliver(false);
    assert_eq!(together, deliver(true));
    assert_eq!(
        together,
        (vec![Frame::Done], Err(InvalidReason::OversizedStream))
    );
}
