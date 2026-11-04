//! Native and callback errors stay typed until the caller settles its view.

use super::*;
use crate::record::sim::Fault;
use std::cell::Cell;
use std::io;

#[derive(Debug)]
enum Failure {
    Io(io::Error),
    Stopped,
}
impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn capture(bytes: usize) -> CaptureStream {
    CaptureStream {
        state: CaptureState::Complete,
        bytes_total: u64::try_from(bytes).unwrap(),
        bytes_retained: u64::try_from(bytes).unwrap(),
    }
}
fn key() -> PayloadKey {
    PayloadKey::try_from("9-stdout".to_owned()).unwrap()
}

#[test]
fn native_errors_keep_their_cause_even_after_requested_text_was_seen() {
    let fs = SimFs::new();
    let layout = layout();
    let text = vec![b'x'; 32 * 1024];
    fs.put(&layout.payload(&key()), &text);
    let payloads = Payloads::new(&fs, &layout);
    for at in [0, 1, 5] {
        fs.plan(at, Fault::Fail);
        let mut visited = 0;
        let result = payloads.scan_capture(
            &key(),
            capture(text.len()),
            || {
                if fs.steps() > at {
                    Err(Failure::Stopped)
                } else {
                    Ok(())
                }
            },
            |text| {
                visited += text.len();
                Ok(())
            },
        );
        let Err(Failure::Io(cause)) = result else {
            panic!("native cause");
        };
        assert_eq!(cause.kind(), io::ErrorKind::Other);
        assert_eq!(cause.to_string(), "injected failure");
        if at == 5 {
            assert_eq!(visited, text.len());
        }
    }
    fs.plan(1, Fault::Interrupt);
    let result = payloads.scan_capture(
        &key(),
        capture(text.len()),
        || {
            if fs.steps() >= 2 {
                Err(Failure::Stopped)
            } else {
                Ok(())
            }
        },
        |_| Ok(()),
    );
    assert!(matches!(result, Err(Failure::Stopped)));
    assert_eq!(fs.steps(), 2);
    fs.remove_for_test(&layout.payload(&key()));
    assert!(
        matches!(payloads.scan_capture(&key(), capture(text.len()), || Ok::<(), Failure>(()), |_| Ok(())), Err(Failure::Io(cause)) if cause.kind() == io::ErrorKind::NotFound)
    );
}

#[test]
fn checkpoints_stop_before_open_after_open_and_between_bounded_reads() {
    let fs = SimFs::new();
    let layout = layout();
    let text = vec![b'x'; 32 * 1024];
    fs.put(&layout.payload(&key()), &text);
    let payloads = Payloads::new(&fs, &layout);
    for stop_at in [0, 1, 3] {
        fs.plan(usize::MAX, Fault::Fail);
        let mut visited = 0;
        let result = payloads.scan_capture(
            &key(),
            capture(text.len()),
            || {
                if fs.steps() >= stop_at {
                    Err(Failure::Stopped)
                } else {
                    Ok(())
                }
            },
            |text| {
                visited += text.len();
                Ok(())
            },
        );
        assert!(matches!(result, Err(Failure::Stopped)));
        assert_eq!(fs.steps(), stop_at);
        if stop_at == 3 {
            assert_eq!(visited, 8 * 1024);
        }
    }
}

#[test]
fn callback_failure_is_propagated_without_reading_again() {
    let fs = SimFs::new();
    let layout = layout();
    let text = vec![b'x'; 32 * 1024];
    fs.put(&layout.payload(&key()), &text);
    let payloads = Payloads::new(&fs, &layout);
    let mut visits = 0;
    fs.plan(usize::MAX, Fault::Fail);
    let result = payloads.scan_capture(
        &key(),
        capture(text.len()),
        || Ok::<(), Failure>(()),
        |_| {
            visits += 1;
            Err(Failure::Stopped)
        },
    );
    assert!(matches!(result, Err(Failure::Stopped)));
    assert_eq!(visits, 1);
    assert_eq!(fs.steps(), 2);
    fs.plan(usize::MAX, Fault::Fail);
    let error = payloads
        .scan_capture(
            &key(),
            capture(text.len()),
            || Ok::<(), io::Error>(()),
            |_| Err(io::ErrorKind::Interrupted.into()),
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs.steps(), 2);
}

#[test]
fn control_is_checked_after_the_final_decoder_callback() {
    let fs = SimFs::new();
    let layout = layout();
    let text = b"text\xf0\x9f";
    fs.put(&layout.payload(&key()), text);
    let payloads = Payloads::new(&fs, &layout);
    let stop = Cell::new(false);
    let result = payloads.scan_capture(
        &key(),
        capture(text.len()),
        || {
            if stop.get() {
                Err(Failure::Stopped)
            } else {
                Ok(())
            }
        },
        |part| {
            if part == "\u{fffd}" {
                stop.set(true);
            }
            Ok(())
        },
    );
    assert!(matches!(result, Err(Failure::Stopped)));
    let result = payloads.scan_capture(
        &key(),
        capture(text.len()),
        || Ok::<(), Failure>(()),
        |part| {
            if part == "\u{fffd}" {
                Err(Failure::Stopped)
            } else {
                Ok(())
            }
        },
    );
    assert!(matches!(result, Err(Failure::Stopped)));
}

#[test]
fn malformed_bytes_are_unavailable_without_becoming_io_failures() {
    let fs = SimFs::new();
    let layout = layout();
    let payloads = Payloads::new(&fs, &layout);
    for (text, expected) in [(b"bad\xff".as_slice(), 4), (b"short", 9), (b"extra", 2)] {
        fs.put(&layout.payload(&key()), text);
        assert!(matches!(
            payloads.scan_capture(
                &key(),
                capture(expected),
                || Ok::<(), Failure>(()),
                |_| Ok(())
            ),
            Ok(false)
        ));
    }
    fs.put(&layout.payload(&key()), b"literal\xef\xbf\xbd\n");
    assert!(matches!(
        payloads.scan_capture(&key(), capture(11), || Ok::<(), Failure>(()), |_| Ok(())),
        Ok(true)
    ));
}
