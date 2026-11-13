use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt as _, FdMapping};

use super::*;

#[test]
fn native_io_fixture() {
    let Ok(mode) = std::env::var("OCLANK_NATIVE_IO_MODE") else {
        return;
    };
    let root = std::path::PathBuf::from(std::env::var_os("OCLANK_NATIVE_IO_ROOT").unwrap());
    let diagnostic = root.join("panic");
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::write(&diagnostic, info.to_string());
    }));
    nonblocking(3).unwrap();
    let mut control = Control::default();
    assert!(!control.poll().unwrap());
    let mut writer = io::stderr().lock();
    match mode.as_str() {
        "complete" => complete(&root, &mut control, &mut writer),
        "truncated" => {
            writer.write_all(&[1, 0]).unwrap();
            assert!(!control.poll().unwrap());
            nix::unistd::close(2).unwrap();
            assert!(matches!(
                eof(&root, &mut control),
                Err(Cause::Protocol(Protocol::Control))
            ));
        }
        "length" | "type" => {
            let bytes = if mode == "length" {
                [2, 0, 0, 0, 1]
            } else {
                [1, 0, 0, 0, 2]
            };
            writer.write_all(&bytes).unwrap();
            assert!(matches!(
                control.poll(),
                Err(Cause::Protocol(Protocol::Control))
            ));
        }
        "closed" => {
            nix::unistd::close(3).unwrap();
            assert!(matches!(
                control.poll(),
                Err(Cause::Io(Stage::Control, kind)) if kind == io::Error::from_raw_os_error(libc::EBADF).kind()
            ));
        }
        _ => panic!("unknown I/O fixture mode"),
    }
    let null = File::options().write(true).open("/dev/null").unwrap();
    nix::unistd::dup2(null.as_raw_fd(), 1).unwrap();
}

fn complete(root: &std::path::Path, control: &mut Control, writer: &mut io::StderrLock<'_>) {
    let cancel = [1, 0, 0, 0, 1];
    for split in 1..cancel.len() {
        writer.write_all(&cancel[..split]).unwrap();
        assert!(!control.poll().unwrap());
        assert!(!control.poll().unwrap());
        writer.write_all(&cancel[split..]).unwrap();
        assert!(control.poll().unwrap());
    }
    writer.write_all(&[cancel, cancel].concat()).unwrap();
    assert!(control.poll().unwrap());
    assert!(control.poll().unwrap());
    nix::unistd::close(2).unwrap();
    assert!(eof(root, control).unwrap());
    assert!(control.closed);
    assert!(!control.poll().unwrap());
    reports();
}

fn eof(root: &std::path::Path, control: &mut Control) -> Result<bool, Cause> {
    assert!(!control.poll().unwrap());
    std::fs::write(root.join("release"), b"waiting for EOF").unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match control.poll() {
            Ok(false) => {
                assert!(Instant::now() < deadline, "control EOF deadline");
                std::thread::sleep(Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

fn drain(bytes: &mut Vec<u8>) {
    let mut buffer = [0; 8192];
    loop {
        match nix::unistd::read(4, &mut buffer) {
            Ok(0) | Err(nix::errno::Errno::EAGAIN) => break,
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
            Err(error) => panic!("report read: {error}"),
        }
    }
}

fn reports() {
    nonblocking(1).unwrap();
    nonblocking(4).unwrap();
    drain(&mut Vec::new());
    fcntl(1, FcntlArg::F_SETPIPE_SZ(4096)).unwrap();
    let mut reports = Reports::default();
    assert!(reports.empty());
    let payload = vec![255; MAX_PAYLOAD_BYTES];
    reports
        .push(&ReportFrame::Stdout(payload.as_slice().into()))
        .unwrap();
    reports
        .push(&ReportFrame::Stderr(payload.as_slice().into()))
        .unwrap();
    let total = 2 * (MAX_PAYLOAD_BYTES + 5);
    assert_eq!(reports.bytes, total);
    assert!(reports.full());
    let (reader, mut writer) = pipe();
    writer.write_all(b"resume").unwrap();
    drop(writer);
    let mut stream = Stream::new(reader);
    stream.poll(&mut reports, false).unwrap();
    assert_eq!(stream.report.bytes, 0);
    reports.poll().unwrap();
    assert!(reports.bytes > MAX_PAYLOAD_BYTES + 5 && reports.bytes < total);
    let remaining = reports.bytes;
    reports.poll().unwrap();
    assert_eq!(reports.bytes, remaining);
    let mut actual = Vec::new();
    drain(&mut actual);
    for _ in 0..1024 {
        reports.poll().unwrap();
        drain(&mut actual);
        assert_eq!(actual.len() + reports.bytes, total);
        if reports.empty() {
            break;
        }
    }
    assert!(reports.empty());
    assert!(!reports.full());
    let mut expected = Vec::new();
    for tag in [3, 4] {
        expected.extend_from_slice(&[1, 0, 1, 0, tag]);
        expected.extend_from_slice(&payload);
    }
    assert_eq!(actual, expected);
    assert_eq!(reports.bytes, 0);
    reports.poll().unwrap();
    resumed_stream(&mut stream, &mut reports);
}

fn resumed_stream(stream: &mut Stream, reports: &mut Reports) {
    stream.poll(reports, false).unwrap();
    stream.poll(reports, false).unwrap();
    assert!(stream.closed());
    assert_eq!(stream.report.bytes, 6);
    assert!(!stream.report.input_failed);
    reports.poll().unwrap();
    let mut actual = Vec::new();
    drain(&mut actual);
    assert_eq!(actual, b"\x07\0\0\0\x03resume");
    let root = crate::fixture::Scratch::created("supervisor-counted-failure");
    stream.input = Some(File::create(root.join("write-only")).unwrap());
    stream.poll(reports, false).unwrap();
    assert!(stream.report.input_failed);
    assert_eq!(stream.report.bytes, 6);
    nix::unistd::close(4).unwrap();
    reports
        .push(&ReportFrame::Stdout((&b"failed"[..]).into()))
        .unwrap();
    assert!(matches!(
        reports.poll(),
        Err(Cause::Io(Stage::Report, io::ErrorKind::BrokenPipe))
    ));
}

#[test]
fn native_pipes_preserve_control_and_report_state_across_backpressure_and_failures() {
    for mode in ["complete", "truncated", "length", "type", "closed"] {
        let root = crate::fixture::Scratch::created("supervisor-io");
        let (control_read, control_write) = nix::unistd::pipe2(OFlag::O_CLOEXEC).unwrap();
        let (report_read, report_write) = nix::unistd::pipe2(OFlag::O_CLOEXEC).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "command::supervisor::io::tests::native::native_io_fixture",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", root.as_ref())
            .env("OCLANK_NATIVE_IO_MODE", mode)
            .env("OCLANK_NATIVE_IO_ROOT", root.as_ref())
            .stdin(Stdio::null())
            .stdout(Stdio::from(File::from(report_write)))
            .stderr(Stdio::from(File::from(control_write)))
            .fd_mappings(vec![
                FdMapping {
                    parent_fd: control_read,
                    child_fd: 3,
                },
                FdMapping {
                    parent_fd: report_read,
                    child_fd: 4,
                },
            ])
            .unwrap();
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        // The retained parent writer makes WouldBlock before EOF deterministic.
        while matches!(mode, "complete" | "truncated")
            && !root.join("release").exists()
            && Instant::now() < deadline
            && child.try_wait().unwrap().is_none()
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(command);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("I/O fixture deadline: {mode}");
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let diagnostic = std::fs::read_to_string(root.join("panic")).unwrap_or_default();
        assert!(
            status.success(),
            "I/O fixture {mode}: {status}\n{diagnostic}"
        );
    }
}
