use super::*;

mod fragments;

fn spec<'a>(argv: &'a [String], environment: &'a BTreeMap<String, String>) -> SandboxSpec<'a> {
    SandboxSpec {
        terminal: Terminal::Inherited,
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
    let expected = r#"{"lookup":"/bin/tool","argv":["original","quote\"\\\né"],"cwd":"/work","environment":{"A":"","Z":"2"},"timeout_ms":25,"terminal":"inherited","engine_pid":7}"#;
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
fn terminal_mode_is_explicit_and_unknown_modes_refuse() {
    let argv = ["git".to_owned()];
    let environment = BTreeMap::new();
    let mut input = spec(&argv, &environment);
    input.terminal = Terminal::Detached;
    let mut bytes = Vec::new();
    write_spec(&mut bytes, &input).unwrap();
    assert!(read_spec(bytes.as_slice()).unwrap().terminal == Terminal::Detached);
    let text = String::from_utf8(bytes).unwrap();
    let omitted = text.replace(",\"terminal\":\"detached\"", "");
    assert!(read_spec(omitted.as_bytes()).unwrap().terminal == Terminal::Inherited);
    let invalid = text.replace("\"detached\"", "\"unsupported\"");
    assert!(matches!(
        read_spec(invalid.as_bytes()),
        Err(TransportError::Json)
    ));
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

fn report() -> RunReport {
    RunReport {
        exit: Exit::Code(0),
        completion: Completion::Exited,
        ownership: Ownership::Known,
        stdout: StreamReport {
            bytes: 2,
            input_failed: false,
        },
        stderr: StreamReport {
            bytes: 0,
            input_failed: true,
        },
    }
}

fn fixtures() -> Vec<(ReportFrame<'static>, [u8; 5], &'static [u8])> {
    vec![
        (ReportFrame::Identity(ProcessIdentity { pid: 7, start_time: 9, boot_id: "boot".into() }),
            [42, 0, 0, 0, 1], br#"{"pid":7,"start_time":9,"boot_id":"boot"}"#),
        (ReportFrame::Started(Started { pid: 2, pgid: 2 }),
            [19, 0, 0, 0, 2], br#"{"pid":2,"pgid":2}"#),
        (ReportFrame::Stdout(Cow::Borrowed(&[0, 255])), [3, 0, 0, 0, 3], &[0, 255]),
        (ReportFrame::Stderr(Cow::Borrowed(b"x")), [2, 0, 0, 0, 4], b"x"),
        (ReportFrame::LaunchError(LaunchError { step: 4, errno: 2 }),
            [21, 0, 0, 0, 5], br#"{"step":4,"errno":2}"#),
        (ReportFrame::Report(report()), [145, 0, 0, 0, 6],
            br#"{"exit":{"code":0},"completion":"exited","ownership":"known","stdout":{"bytes":2,"input_failed":false},"stderr":{"bytes":0,"input_failed":true}}"#),
    ]
}

fn assert_fixture(tag: u8, frame: ReportFrame<'_>) {
    match (tag, frame) {
        (1, ReportFrame::Identity(value)) => {
            assert_eq!(value.pid, 7);
            assert_eq!(value.start_time, 9);
            assert_eq!(value.boot_id, "boot");
        }
        (2, ReportFrame::Started(value)) => assert_eq!(value, Started { pid: 2, pgid: 2 }),
        (3, ReportFrame::Stdout(value)) => assert_eq!(&*value, [0, 255]),
        (4, ReportFrame::Stderr(value)) => assert_eq!(&*value, b"x"),
        (5, ReportFrame::LaunchError(value)) => {
            assert_eq!(value, LaunchError { step: 4, errno: 2 });
        }
        (6, ReportFrame::Report(value)) => assert_eq!(value, report()),
        _ => panic!("wrong report variant"),
    }
}

#[test]
fn every_report_tag_has_an_independent_literal_encoding() {
    for (frame, header, payload) in fixtures() {
        let expected = [header.as_slice(), payload].concat();
        let mut bytes = Vec::new();
        write_report(&mut bytes, &frame).unwrap();
        assert_eq!(bytes, expected);
        assert_fixture(
            header[4],
            read_report(expected.as_slice()).unwrap().unwrap(),
        );
    }
    let mut cancel = Vec::new();
    write_control(&mut cancel, Control::Cancel).unwrap();
    assert_eq!(cancel, [1, 0, 0, 0, 1]);
    assert_eq!(read_control(&cancel[..]).unwrap(), Some(Control::Cancel));
}

#[test]
fn clean_eof_is_distinct_from_every_truncated_boundary() {
    assert!(read_report(&[][..]).unwrap().is_none());
    assert_eq!(read_control(&[][..]).unwrap(), None);
    for (_, header, payload) in fixtures() {
        let bytes = [header.as_slice(), payload].concat();
        for end in 1..bytes.len() {
            assert_eq!(
                read_report(&bytes[..end]).err().unwrap(),
                if end < 4 {
                    TransportError::Header
                } else {
                    TransportError::Body
                },
                "tag {} cut {end}",
                header[4]
            );
        }
    }
    for end in 1..5 {
        assert_eq!(
            read_control(&[1, 0, 0, 0, 1][..end]).err().unwrap(),
            if end < 4 {
                TransportError::Header
            } else {
                TransportError::Body
            }
        );
    }
}

#[test]
fn invalid_lengths_tags_and_control_payloads_never_resynchronize() {
    for header in [[0, 0, 0, 0], [2, 0, 1, 0], [255, 255, 255, 255]] {
        assert_eq!(
            read_report(&header[..]).err().unwrap(),
            TransportError::Length
        );
        assert_eq!(
            read_control(&header[..]).err().unwrap(),
            TransportError::Length
        );
    }
    for tag in [0, 7, 255] {
        let mut bytes = vec![1, 0, 0, 0, tag];
        bytes.extend_from_slice(&[2, 0, 0, 0, 4, b'x']);
        assert_eq!(read_report(&bytes[..]).err().unwrap(), TransportError::Tag);
    }
    assert_eq!(
        read_control(&[1, 0, 0, 0, 2][..]).err().unwrap(),
        TransportError::Tag
    );
    assert_eq!(
        read_control(&[2, 0, 0, 0, 1, 0][..]).err().unwrap(),
        TransportError::Control
    );
}

#[test]
fn raw_payloads_allow_exactly_sixty_four_kib_and_metadata_is_bounded_too() {
    for stderr in [false, true] {
        let payload = vec![255; 65_536];
        let frame = if stderr {
            ReportFrame::Stderr(Cow::Borrowed(&payload))
        } else {
            ReportFrame::Stdout(Cow::Borrowed(&payload))
        };
        let mut bytes = Vec::new();
        write_report(&mut bytes, &frame).unwrap();
        assert_eq!(&bytes[..4], [1, 0, 1, 0]);
        assert_eq!(bytes.len(), 65_541);
        match read_report(&bytes[..]).unwrap().unwrap() {
            ReportFrame::Stdout(value) | ReportFrame::Stderr(value) => assert_eq!(&*value, payload),
            _ => panic!("raw output decoded as metadata"),
        }
        let oversized = vec![0; 65_537];
        let frame = if stderr {
            ReportFrame::Stderr(Cow::Borrowed(&oversized))
        } else {
            ReportFrame::Stdout(Cow::Borrowed(&oversized))
        };
        bytes.clear();
        assert_eq!(
            write_report(&mut bytes, &frame),
            Err(TransportError::Length)
        );
        assert_eq!(bytes, [] as [u8; 0]);
    }
    let mut bytes = Vec::new();
    let frame = ReportFrame::Identity(ProcessIdentity {
        pid: 7,
        start_time: 9,
        boot_id: "x".repeat(65_536),
    });
    assert_eq!(
        write_report(&mut bytes, &frame),
        Err(TransportError::Length)
    );
    assert_eq!(bytes, [] as [u8; 0]);
}

#[test]
fn malformed_metadata_and_trailing_json_are_value_free_errors() {
    let secret = b"private-transport-fixture";
    for tag in [1, 2, 5, 6] {
        for payload in [&b"{"[..], &b"null"[..], &b"{} {}"[..], secret] {
            let mut frame = vec![u8::try_from(payload.len() + 1).unwrap(), 0, 0, 0, tag];
            frame.extend_from_slice(payload);
            let error = read_report(frame.as_slice()).err().unwrap();
            assert_eq!(error, TransportError::Json);
            assert!(!error.to_string().contains("private-transport-fixture"));
        }
    }
    for (_, header, payload) in fixtures() {
        if [1, 2, 5, 6].contains(&header[4]) {
            let length = u32::try_from(payload.len() + 4).unwrap().to_le_bytes();
            let frame = [length.as_slice(), &[header[4]], payload, b" {}"].concat();
            assert_eq!(
                read_report(frame.as_slice()).err().unwrap(),
                TransportError::Json
            );
        }
    }
}

#[test]
fn reads_exactly_one_report_frame() {
    let first = b"\x03\0\0\0\x03\0\xff";
    let second = b"\x02\0\0\0\x04x";
    let bytes = [first.as_slice(), second.as_slice()].concat();
    let mut reader = bytes.as_slice();
    assert_fixture(3, read_report(&mut reader).unwrap().unwrap());
    assert_eq!(reader, second);
    assert_fixture(4, read_report(&mut reader).unwrap().unwrap());
    assert!(read_report(&mut reader).unwrap().is_none());
}

#[test]
fn terminal_literals_keep_nonzero_signal_timeout_cancel_and_unknown_ownership() {
    for (exit, completion, ownership, payload, length) in [
        (Exit::Code(7), Completion::Exited, Ownership::Known,
            &br#"{"exit":{"code":7},"completion":"exited","ownership":"known","stdout":{"bytes":2,"input_failed":false},"stderr":{"bytes":0,"input_failed":true}}"#[..], 145),
        (Exit::Signal(9), Completion::TimedOut, Ownership::Known,
            &br#"{"exit":{"signal":9},"completion":"timed_out","ownership":"known","stdout":{"bytes":2,"input_failed":false},"stderr":{"bytes":0,"input_failed":true}}"#[..], 150),
        (Exit::Signal(15), Completion::Cancelled, Ownership::Unknown,
            &br#"{"exit":{"signal":15},"completion":"cancelled","ownership":"unknown","stdout":{"bytes":2,"input_failed":false},"stderr":{"bytes":0,"input_failed":true}}"#[..], 153),
    ] {
        let expected = [[length, 0, 0, 0, 6].as_slice(), payload].concat();
        let value = RunReport { exit, completion, ownership, ..report() };
        let mut encoded = Vec::new();
        write_report(&mut encoded, &ReportFrame::Report(value.clone())).unwrap();
        assert_eq!(encoded, expected);
        let Some(ReportFrame::Report(decoded)) = read_report(expected.as_slice()).unwrap() else {
            panic!("wrong terminal variant");
        };
        assert_eq!(decoded, value);
    }
}
