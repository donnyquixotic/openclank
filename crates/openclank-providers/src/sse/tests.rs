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
