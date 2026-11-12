use super::*;

mod fragments;

fn spec<'a>(argv: &'a [String], environment: &'a BTreeMap<String, String>) -> SandboxSpec<'a> {
    SandboxSpec {
        lookup: Cow::Borrowed("/bin/tool"),
        argv: Cow::Borrowed(argv),
        cwd: Cow::Borrowed("/work"),
        environment: Cow::Borrowed(environment),
        timeout_ms: 25,
        engine_pid: 7,
    }
}

#[test]
fn spec_json_borrows_for_writing_and_owns_exact_fields_after_eof() {
    let argv = ["original".to_owned(), "quote\"\\\né".to_owned()];
    let environment = BTreeMap::from([
        ("Z".to_owned(), "2".to_owned()),
        ("A".to_owned(), String::new()),
    ]);
    let input = spec(&argv, &environment);
    let expected = r#"{"lookup":"/bin/tool","argv":["original","quote\"\\\né"],"cwd":"/work","environment":{"A":"","Z":"2"},"timeout_ms":25,"engine_pid":7}"#;
    let mut bytes = Vec::new();
    write_spec(&mut bytes, &input).unwrap();
    assert_eq!(bytes, expected.as_bytes());
    let decoded = read_spec(expected.as_bytes()).unwrap();
    assert_eq!(decoded.lookup, "/bin/tool");
    assert_eq!(&*decoded.argv, argv);
    assert_eq!(decoded.cwd, "/work");
    assert_eq!(&*decoded.environment, &environment);
    assert_eq!(decoded.timeout_ms, 25);
    assert_eq!(decoded.engine_pid, 7);
    assert!(matches!(decoded.lookup, Cow::Owned(_)));
    assert!(matches!(decoded.argv, Cow::Owned(_)));
    assert!(matches!(decoded.environment, Cow::Owned(_)));
    for input in [
        String::new(),
        "{".to_owned(),
        format!("{expected} {expected}"),
        expected.replace("\"engine_pid\":7", "\"engine_pid\":7,\"unknown\":true"),
    ] {
        assert_eq!(
            read_spec(input.as_bytes()).err().unwrap(),
            TransportError::Json
        );
    }
}

#[test]
fn spec_has_no_new_frame_sized_limit() {
    let environment = BTreeMap::from([("LARGE".to_owned(), "x".repeat(70_000))]);
    let argv = ["original".to_owned()];
    let input = spec(&argv, &environment);
    let mut bytes = Vec::new();
    write_spec(&mut bytes, &input).unwrap();
    assert!(bytes.len() > 65_536);
    assert_eq!(
        read_spec(&bytes[..]).unwrap().environment["LARGE"].len(),
        70_000
    );
}

#[test]
fn raw_literals_keep_binary_bytes_and_read_exactly_one_frame() {
    let first = b"\x03\0\0\0\x03\0\xff";
    let second = b"\x02\0\0\0\x04x";
    let mut encoded = Vec::new();
    wire::write(&mut encoded, 3, &[0, 255]).unwrap();
    assert_eq!(encoded, first);
    encoded.clear();
    wire::write(&mut encoded, 4, b"x").unwrap();
    assert_eq!(encoded, second);
    let joined = [first.as_slice(), second.as_slice()].concat();
    let mut reader = joined.as_slice();
    assert_eq!(wire::read(&mut reader).unwrap(), Some((3, vec![0, 255])));
    assert_eq!(reader, second);
    assert_eq!(wire::read(&mut reader).unwrap(), Some((4, b"x".to_vec())));
    assert!(wire::read(&mut reader).unwrap().is_none());
}

#[test]
fn control_literal_eof_truncation_and_rejection_are_distinct() {
    let literal = [1, 0, 0, 0, 1];
    let mut encoded = Vec::new();
    write_control(&mut encoded, Control::Cancel).unwrap();
    assert_eq!(encoded, literal);
    assert_eq!(read_control(&[][..]).unwrap(), None);
    for end in 1..literal.len() {
        assert_eq!(
            read_control(&literal[..end]).err().unwrap(),
            if end < 4 {
                TransportError::Header
            } else {
                TransportError::Body
            }
        );
    }
    let joined = [literal, literal].concat();
    let mut reader = joined.as_slice();
    assert_eq!(read_control(&mut reader).unwrap(), Some(Control::Cancel));
    assert_eq!(reader, literal);
    assert_eq!(read_control(&mut reader).unwrap(), Some(Control::Cancel));
    assert_eq!(read_control(&mut reader).unwrap(), None);
    for tag in [0, 2, 255] {
        assert_eq!(
            read_control(&[1, 0, 0, 0, tag][..]).err().unwrap(),
            TransportError::Tag
        );
    }
    assert_eq!(
        read_control(&[2, 0, 0, 0, 1, 0][..]).err().unwrap(),
        TransportError::Control
    );
}

#[test]
fn raw_header_and_body_boundaries_never_become_clean_eof() {
    let literal = [3, 0, 0, 0, 3, 0, 255];
    assert!(wire::read(&[][..]).unwrap().is_none());
    for end in 1..literal.len() {
        assert_eq!(
            wire::read(&literal[..end]).err().unwrap(),
            if end < 4 {
                TransportError::Header
            } else {
                TransportError::Body
            }
        );
    }
    for header in [[0, 0, 0, 0], [2, 0, 1, 0], [255, 255, 255, 255]] {
        assert_eq!(
            wire::read(&header[..]).err().unwrap(),
            TransportError::Length
        );
        assert_eq!(
            read_control(&header[..]).err().unwrap(),
            TransportError::Length
        );
    }
}

#[test]
fn raw_payload_limit_counts_bytes_and_rejects_before_writing() {
    let payload = vec![255; 65_536];
    let mut encoded = Vec::new();
    wire::write(&mut encoded, 3, &payload).unwrap();
    assert_eq!(&encoded[..5], [1, 0, 1, 0, 3]);
    assert_eq!(encoded.len(), 65_541);
    assert_eq!(wire::read(encoded.as_slice()).unwrap(), Some((3, payload)));
    encoded.clear();
    assert_eq!(
        wire::write(&mut encoded, 3, &vec![0; 65_537]),
        Err(TransportError::Length)
    );
    assert_eq!(encoded, [] as [u8; 0]);
}
