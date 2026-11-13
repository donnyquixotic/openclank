use std::io::Write as _;

use super::*;

fn pipe() -> (File, File) {
    let (reader, writer) = nix::unistd::pipe2(OFlag::O_CLOEXEC | OFlag::O_NONBLOCK).unwrap();
    (File::from(reader), File::from(writer))
}

#[test]
fn pending_write_retains_every_binary_byte_across_partial_writes_and_would_block() {
    let (mut reader, writer) = pipe();
    let bytes: Vec<_> = (0..131_072)
        .map(|i| u8::try_from(i % 256).unwrap())
        .collect();
    let mut pending = Pending::new(bytes.clone());
    assert!(!pending.write(&writer).unwrap());
    let offset = pending.offset;
    assert!(offset > 0 && offset < bytes.len());
    assert!(!pending.write(&writer).unwrap());
    assert_eq!(pending.offset, offset);
    let mut actual = Vec::new();
    let mut buffer = [0; 4096];
    let mut complete = false;
    for _ in 0..1024 {
        match reader.read(&mut buffer) {
            Ok(count) => actual.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("pipe read: {error}"),
        }
        assert!(actual.len() <= bytes.len());
        if pending.write(&writer).unwrap() {
            complete = true;
            break;
        }
    }
    assert!(complete);
    drop(writer);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => actual.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < deadline, "pipe EOF deadline");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(error) => panic!("pipe drain: {error}"),
        }
    }
    assert_eq!(actual, bytes);
}

#[test]
fn one_source_read_failure_does_not_erase_the_other_stream_or_its_raw_account() {
    let root = crate::fixture::Scratch::created("supervisor-source-error");
    let bad = File::create(root.join("write-only")).unwrap();
    let mut stdout = Stream::new(bad);
    let (reader, mut writer) = pipe();
    writer.write_all(&[0, 255]).unwrap();
    drop(writer);
    let mut stderr = Stream::new(reader);
    let mut reports = Reports::default();
    stdout.poll(&mut reports, false).unwrap();
    stderr.poll(&mut reports, true).unwrap();
    stderr.poll(&mut reports, true).unwrap();
    assert_eq!(
        stdout.report,
        StreamReport {
            bytes: 0,
            input_failed: true
        }
    );
    assert_eq!(
        stderr.report,
        StreamReport {
            bytes: 2,
            input_failed: false
        }
    );
    assert!(stdout.closed());
    assert!(stderr.closed());
    assert_eq!(reports.frames.len(), 1);
    assert_eq!(
        reports.frames.front().unwrap().bytes,
        [3, 0, 0, 0, 4, 0, 255]
    );
}

#[test]
fn stalled_reports_bound_pending_output_and_stop_reading_source_bytes() {
    let (reader, mut writer) = pipe();
    let mut stream = Stream::new(reader);
    let mut reports = Reports::default();
    let bytes = [7; 8192];
    for _ in 0..256 {
        match writer.write(&bytes) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("pipe write: {error}"),
        }
        stream.poll(&mut reports, false).unwrap();
        assert!(reports.bytes < 3 * (MAX_PAYLOAD_BYTES + 5));
    }
    assert!(reports.full());
    let before = stream.report.bytes;
    stream.poll(&mut reports, false).unwrap();
    assert_eq!(stream.report.bytes, before);
}

#[test]
fn preparing_a_pipe_adds_nonblocking_without_changing_its_other_flags() {
    let (reader, _writer) = nix::unistd::pipe2(OFlag::O_CLOEXEC).unwrap();
    let reader = File::from(reader);
    fcntl(reader.as_raw_fd(), FcntlArg::F_SETFL(OFlag::O_APPEND)).unwrap();
    let before = fcntl(reader.as_raw_fd(), FcntlArg::F_GETFL).unwrap();
    assert_eq!(before & OFlag::O_NONBLOCK.bits(), 0);
    prepare(&reader).unwrap();
    assert_eq!(
        fcntl(reader.as_raw_fd(), FcntlArg::F_GETFL).unwrap(),
        before | OFlag::O_NONBLOCK.bits()
    );
    assert!(matches!(
        nonblocking(-1).unwrap_err().raw_os_error(),
        Some(libc::EBADF)
    ));
}

mod native;
