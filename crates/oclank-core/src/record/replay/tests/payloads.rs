//! Payloads read back, and what stands in for one that cannot be.

use super::*;
use std::borrow::Cow;

fn stored_object(fs: &SimFs, bytes: &[u8]) -> Spill<JsonObject> {
    let key = PayloadKey::try_from("9-args".to_owned()).unwrap();
    fs.put(&layout().payload(&key), bytes);
    Spill::Spilled(PayloadRef {
        payload: key,
        bytes: u64::try_from(bytes.len()).unwrap(),
        hash: ContentHash::of(bytes),
    })
}

#[test]
fn original_inline_objects_borrow_without_io_or_rewriting() {
    let fs = SimFs::new();
    let layout = layout();
    let payloads = Payloads::new(&fs, &layout);
    for value in [
        json!({}),
        json!({"text":"unaltered","nested":{"x":[1,null]}}),
    ] {
        let field = Spill::Inline(serde_json::from_value::<JsonObject>(value).unwrap());
        let before = fs.steps();
        let Some(Cow::Borrowed(object)) = payloads.object(&field) else {
            panic!("inline object must be borrowed");
        };
        let Spill::Inline(original) = &field else {
            panic!("expected inline fixture");
        };
        assert!(std::ptr::eq(object, original));
        assert_eq!(fs.steps(), before);
    }
}

#[test]
fn original_spilled_empty_is_distinct_from_missing() {
    let fs = SimFs::new();
    let layout = layout();
    let field = stored_object(&fs, b"{}");
    let payloads = Payloads::new(&fs, &layout);
    assert!(matches!(payloads.object(&field), Some(Cow::Owned(object)) if object.is_empty()));
    let Spill::Spilled(reference) = &field else {
        panic!("expected spilled fixture");
    };
    fs.remove(&layout.payload(&reference.payload)).unwrap();
    assert_eq!(payloads.object(&field), None);
}

#[test]
fn original_spilled_objects_are_not_recursive_references_or_redacted() {
    let fs = SimFs::new();
    let layout = layout();
    for value in [
        json!({"credential":"canary-9f8e7d6c5b4a","nested":{"x":[1,null]}}),
        json!({"payload":"2-args","bytes":2,"hash":"a".repeat(64)}),
    ] {
        let bytes = serde_json::to_vec(&value).unwrap();
        let field = stored_object(&fs, &bytes);
        let before = fs.snapshot();
        let payloads = Payloads::new(&fs, &layout);
        let Some(Cow::Owned(object)) = payloads.object(&field) else {
            panic!("valid stored object must resolve");
        };
        assert_eq!(Value::Object(object), value);
        assert_eq!(fs.snapshot(), before);
    }
}

#[test]
fn original_argument_failures_never_supply_an_empty_object() {
    use crate::record::sim::Fault;

    let fs = SimFs::new();
    let layout = layout();
    let payloads = Payloads::new(&fs, &layout);
    for bytes in [
        b"[]".as_slice(),
        b"null",
        b"true",
        b"\"text\"",
        b"{",
        b"{\"x\":\"\xff\"}",
    ] {
        let field = stored_object(&fs, bytes);
        assert_eq!(payloads.object(&field), None);
    }
    let field = stored_object(&fs, b"{}");
    let Spill::Spilled(reference) = &field else {
        panic!("expected spilled fixture");
    };
    for bytes in [0, 1, 3, u64::MAX] {
        let mut changed = reference.clone();
        changed.bytes = bytes;
        assert_eq!(payloads.object(&Spill::Spilled(changed)), None);
    }
    let mut changed = reference.clone();
    changed.hash = ContentHash::of(b"different");
    assert_eq!(payloads.object(&Spill::Spilled(changed)), None);
    for at in [0, 1, 2] {
        fs.plan(at, Fault::Fail);
        assert_eq!(payloads.object(&field), None);
    }
}

#[test]
fn spilled_fields_read_back_from_their_payloads() {
    let long = "x".repeat(OVER_INLINE);
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    session.output(op, vec![text_block(&long)]);
    let replay = session.replay();
    assert_eq!(texts(&replay), [long]);
    assert_eq!(replay.payloads_missing, Vec::<String>::new());
}

#[test]
fn a_missing_text_payload_becomes_a_marker_and_is_listed_once() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let seq = session.output(op, vec![text_block(&"x".repeat(OVER_INLINE))]);
    let key = format!("{}-block-0", seq.0);
    remove_payload(&session, &key);
    let replay = session.replay();
    assert_eq!(texts(&replay), [format!("[payload missing: {key}]")]);
    assert_eq!(replay.payloads_missing, [key]);
}

#[test]
fn altered_payload_bytes_count_as_missing() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let seq = session.output(op, vec![text_block(&"x".repeat(OVER_INLINE))]);
    let key = PayloadKey::try_from(format!("{}-block-0", seq.0)).unwrap();
    session.fs.put(&layout().payload(&key), b"changed");
    let replay = session.replay();
    assert_eq!(replay.payloads_missing, [key.as_str()]);
}

#[test]
fn missing_arguments_become_an_empty_object_and_an_unavailable_result() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let args = json!({"text": "x".repeat(OVER_INLINE)});
    let output = session.output(op, vec![tool_use("call_1", args)]);
    let call = session.call("call_1", "shell", model_origin(output), "x");
    session.outcome(call, ToolStatus::Ok, "fine");
    remove_payload(&session, &format!("{}-block-0", output.0));
    let replay = session.replay();
    assert!(matches!(
        &replay.conversation[0].content[0],
        ContentBlock::ToolUse { args, .. } if args.is_empty()
    ));
    assert_eq!(
        replay.conversation[1].content,
        [ContentBlock::ToolResult {
            tool_use_id: "call_1".to_owned(),
            text: "arguments unavailable after resume".to_owned(),
            is_error: true,
        }]
    );
}

#[test]
fn a_missing_opaque_block_is_dropped_with_a_note() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let opaque = StoredBlock::Opaque {
        protocol: Protocol::AnthropicMessages,
        payload: Spill::Inline(json!({"signature": "y".repeat(OVER_INLINE)})),
    };
    let seq = session.output(op, vec![opaque]);
    let key = format!("{}-block-0", seq.0);
    remove_payload(&session, &key);
    let replay = session.replay();
    assert_eq!(texts(&replay), [format!("[provider state missing: {key}]")]);
    assert!(
        !replay.conversation[0]
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::Opaque { .. }))
    );
}

fn image(session: &mut Session, name: &str) -> InputImage {
    let key = PayloadKey::of_field(session.writer.next_seq(), name).unwrap();
    let payload = session.writer.publish_payload(key, b"png bytes").unwrap();
    InputImage {
        path: "shot.png".to_owned(),
        media_type: "image/png".to_owned(),
        hash: payload.hash.clone(),
        payload,
    }
}

#[test]
fn an_image_snapshotted_at_arrival_is_sent_from_its_payload() {
    let mut session = Session::new();
    let snapshot = image(&mut session, "image-0");
    let input = session.input_with("look", Vec::new(), vec![snapshot.clone()]);
    session.turn(1, vec![input]);
    let replay = session.replay();
    assert_eq!(
        replay.conversation[0].content[1],
        ContentBlock::Image {
            media_type: "image/png".to_owned(),
            hash: snapshot.hash,
            bytes: snapshot.payload.bytes,
            payload: snapshot.payload,
        }
    );
}

#[test]
fn a_missing_image_becomes_text() {
    let mut session = Session::new();
    let snapshot = image(&mut session, "image-0");
    let key = snapshot.payload.payload.as_str().to_owned();
    let input = session.input_with("look", Vec::new(), vec![snapshot]);
    session.turn(1, vec![input]);
    remove_payload(&session, &key);
    let replay = session.replay();
    assert_eq!(texts(&replay), [format!("look|[image missing: {key}]")]);
}

#[test]
fn a_payload_missing_twice_is_marked_twice_and_listed_once() {
    let mut session = Session::new();
    let op = session.reserve(Purpose::Turn);
    let seq = session.output(op, vec![text_block(&"x".repeat(OVER_INLINE))]);
    let key = format!("{}-block-0", seq.0);
    let reference = PayloadRef {
        payload: PayloadKey::try_from(key.clone()).unwrap(),
        bytes: 1,
        hash: hash(),
    };
    let op = session.reserve(Purpose::Turn);
    session.output(
        op,
        vec![StoredBlock::Text {
            text: Spill::Spilled(reference),
        }],
    );
    remove_payload(&session, &key);
    let replay = session.replay();
    let marker = format!("[payload missing: {key}]");
    assert_eq!(texts(&replay), [marker.clone(), marker]);
    assert_eq!(replay.payloads_missing, [key]);
}

#[test]
fn payload_reads_require_the_recorded_length_and_hash() {
    let fs = SimFs::new();
    let layout = layout();
    let key = PayloadKey::try_from("9-result".to_owned()).unwrap();
    fs.put(&layout.payload(&key), b"text");
    let mut reference = PayloadRef {
        payload: key,
        bytes: 4,
        hash: ContentHash::of(b"text"),
    };
    let payloads = Payloads::new(&fs, &layout);
    assert_eq!(payloads.read(&reference), Some(b"text".to_vec()));
    for bytes in [0, 3, 5, u64::MAX - 1] {
        reference.bytes = bytes;
        assert_eq!(payloads.read(&reference), None, "{bytes}");
    }
    reference.bytes = u64::MAX;
    let before = fs.steps();
    assert_eq!(payloads.read(&reference), None);
    assert_eq!(fs.steps(), before, "overflow refuses before opening");
    reference.bytes = 4;
    reference.hash = ContentHash::of(b"other");
    assert_eq!(payloads.read(&reference), None);
}

#[test]
fn payload_reads_stop_at_one_extra_byte_and_discard_partial_failures() {
    use crate::record::sim::Fault;

    let fs = SimFs::new();
    let layout = layout();
    let key = PayloadKey::try_from("9-result".to_owned()).unwrap();
    let text = vec![b'x'; 32 * 1024];
    fs.put(&layout.payload(&key), &text);
    let mut reference = PayloadRef {
        payload: key,
        bytes: 1,
        hash: ContentHash::of(&text),
    };
    let payloads = Payloads::new(&fs, &layout);
    fs.plan(usize::MAX, Fault::Fail);
    assert_eq!(payloads.read(&reference), None);
    assert_eq!(fs.steps(), 2, "open and one bounded read");
    reference.bytes = u64::try_from(text.len()).unwrap();
    for at in [0, 1, 2, 5] {
        fs.plan(at, Fault::Fail);
        assert_eq!(payloads.read(&reference), None, "step {at}");
    }
    for at in [1, 2, 5] {
        fs.plan(at, Fault::Interrupt);
        assert_eq!(payloads.read(&reference).as_deref(), Some(text.as_slice()));
    }
    assert_eq!(payloads.read(&reference), Some(text));
}
