use std::collections::VecDeque;

use super::*;
use crate::command::transport::{
    self, Completion, LaunchError, Ownership, RunReport, Started, StreamReport,
};
use oclank_core::record::Exit;

use crate::command::transport::ProcessIdentity;

enum Step {
    Bytes(Vec<u8>),
    Fail(io::ErrorKind),
}

#[derive(Default)]
struct Source {
    steps: VecDeque<Step>,
    calls: usize,
}

impl Read for Source {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        match self.steps.pop_front() {
            None => Ok(0),
            Some(Step::Fail(kind)) => Err(kind.into()),
            Some(Step::Bytes(bytes)) => {
                let count = buffer.len().min(bytes.len());
                buffer[..count].copy_from_slice(&bytes[..count]);
                if count < bytes.len() {
                    self.steps.push_front(Step::Bytes(bytes[count..].to_vec()));
                }
                Ok(count)
            }
        }
    }
}

fn encode(frame: &ReportFrame<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    transport::write_report(&mut bytes, frame).unwrap();
    bytes
}

fn frames() -> Vec<ReportFrame<'static>> {
    vec![
        ReportFrame::Identity(ProcessIdentity {
            pid: 100,
            start_time: 912,
            boot_id: "boot".into(),
        }),
        ReportFrame::Started(Started {
            pid: 101,
            pgid: 101,
        }),
        ReportFrame::Stdout(vec![0, 255, 13, 10, 240, 159, 146, 169].into()),
        ReportFrame::Stderr(b"separate\0stderr".as_slice().into()),
        ReportFrame::LaunchError(LaunchError { step: 10, errno: 2 }),
        ReportFrame::Report(RunReport {
            exit: Exit::Code(7),
            completion: Completion::Cancelled,
            ownership: Ownership::Unknown,
            stdout: StreamReport {
                bytes: 8,
                input_failed: true,
            },
            stderr: StreamReport {
                bytes: 15,
                input_failed: false,
            },
        }),
    ]
}

#[test]
fn every_frame_split_retains_header_body_and_retry_progress_without_changing_bytes() {
    for frame in frames() {
        let expected = encode(&frame);
        for split in 0..=expected.len() {
            let mut steps = VecDeque::new();
            if split > 0 {
                steps.push_back(Step::Bytes(expected[..split].to_vec()));
            }
            steps.push_back(Step::Fail(io::ErrorKind::WouldBlock));
            steps.push_back(Step::Fail(io::ErrorKind::Interrupted));
            if split < expected.len() {
                steps.push_back(Step::Bytes(expected[split..].to_vec()));
            }
            let mut source = Source { steps, calls: 0 };
            let mut decoder = Decoder::default();
            let actual = loop {
                assert!(source.calls < 10);
                match decoder.poll(&mut source).unwrap() {
                    Decoded::Pending => {}
                    Decoded::Frame(frame) => break frame,
                    Decoded::Eof => panic!("frame lost at split {split}"),
                }
            };
            assert_eq!(encode(&actual), expected);
            while matches!(decoder.poll(&mut source).unwrap(), Decoded::Pending) {}
            assert!(matches!(decoder.poll(&mut source).unwrap(), Decoded::Eof));
            let calls = source.calls;
            assert!(matches!(decoder.poll(&mut source).unwrap(), Decoded::Eof));
            assert_eq!(source.calls, calls);
        }
    }
}

#[test]
fn invalid_length_is_rejected_after_four_bytes_before_allocation_or_reading_the_tag() {
    for length in [0, u32::MAX, u32::try_from(MAX_PAYLOAD_BYTES + 2).unwrap()] {
        let mut source = Source {
            steps: [
                Step::Bytes(length.to_le_bytes().to_vec()),
                Step::Fail(io::ErrorKind::Other),
            ]
            .into(),
            calls: 0,
        };
        let mut decoder = Decoder::default();
        assert!(matches!(
            decoder.poll(&mut source),
            Err(TransportError::Length)
        ));
        assert_eq!(source.calls, 1);
        assert_eq!(decoder.payload.capacity(), 0);
        assert!(matches!(
            decoder.poll(&mut source),
            Err(TransportError::Length)
        ));
        assert_eq!(source.calls, 1);
    }
}

#[test]
fn every_partial_eof_is_classified_and_permanently_retires_the_decoder() {
    let packet = encode(&ReportFrame::Stdout(b"body".as_slice().into()));
    for cut in 1..packet.len() {
        let mut source = Source {
            steps: [Step::Bytes(packet[..cut].to_vec())].into(),
            calls: 0,
        };
        let mut decoder = Decoder::default();
        let expected = if cut < 4 {
            TransportError::Header
        } else {
            TransportError::Body
        };
        loop {
            match decoder.poll(&mut source) {
                Ok(Decoded::Pending) => {}
                Err(error) => {
                    assert_eq!(error, expected);
                    break;
                }
                Ok(Decoded::Frame(_) | Decoded::Eof) => panic!("truncation accepted"),
            }
        }
        let calls = source.calls;
        assert!(matches!(decoder.poll(&mut source), Err(error) if error == expected));
        assert_eq!(source.calls, calls);
    }
}

#[test]
fn consecutive_frames_include_the_maximum_binary_payload_and_clean_eof() {
    let expected = encode(&ReportFrame::Stdout(vec![255; MAX_PAYLOAD_BYTES].into()));
    let mut bytes = expected.clone();
    bytes.extend(encode(&ReportFrame::Stderr(Vec::new().into())));
    let last = encode(&ReportFrame::Stdout(b"next frame".as_slice().into()));
    bytes.extend_from_slice(&last);
    let mut source = Source {
        steps: [Step::Bytes(bytes)].into(),
        calls: 0,
    };
    let mut decoder = Decoder::default();
    let Decoded::Frame(frame) = decoder.poll(&mut source).unwrap() else {
        panic!("missing maximum frame");
    };
    assert_eq!(encode(&frame), expected);
    assert!(
        matches!(decoder.poll(&mut source).unwrap(), Decoded::Frame(ReportFrame::Stderr(bytes)) if bytes.is_empty())
    );
    let Decoded::Frame(frame) = decoder.poll(&mut source).unwrap() else {
        panic!("missing frame after empty payload");
    };
    assert_eq!(encode(&frame), last);
    assert!(matches!(decoder.poll(&mut source).unwrap(), Decoded::Eof));
}

#[test]
fn malformed_tags_metadata_and_permanent_io_failures_never_resynchronize() {
    for (bytes, expected) in [
        (vec![1, 0, 0, 0, 99], TransportError::Tag),
        (vec![2, 0, 0, 0, 1, b'{'], TransportError::Json),
    ] {
        let mut source = Source {
            steps: [Step::Bytes(bytes)].into(),
            calls: 0,
        };
        let mut decoder = Decoder::default();
        assert!(matches!(decoder.poll(&mut source), Err(error) if error == expected));
        let calls = source.calls;
        assert!(matches!(decoder.poll(&mut source), Err(error) if error == expected));
        assert_eq!(source.calls, calls);
    }
    let mut source = Source {
        steps: [Step::Fail(io::ErrorKind::PermissionDenied)].into(),
        calls: 0,
    };
    let mut decoder = Decoder::default();
    for _ in 0..2 {
        assert!(matches!(
            decoder.poll(&mut source),
            Err(TransportError::Io(io::ErrorKind::PermissionDenied))
        ));
    }
    assert_eq!(source.calls, 1);
}
