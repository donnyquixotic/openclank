use std::fs::File;
use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::process::CommandExt as _;

use oclank_core::record::ProcessIdentity;

use super::*;
use crate::command::transport::{self, ReportFrame, StreamReport};

fn frame(frame: &ReportFrame<'_>) {
    let mut output = std::io::stdout().lock();
    transport::write_report(&mut output, frame).unwrap();
    output.flush().unwrap();
}

#[test]
fn supervisor_fixture() {
    let Ok(mode) = std::env::var("OCLANK_SYNTHETIC_MODE") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("OCLANK_SYNTHETIC_ROOT").unwrap());
    let pid = rustix::process::getpid();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    });
    let restore = File::options().write(true).open("/dev/null").unwrap();
    nix::unistd::dup2(4, 1).unwrap();
    nix::unistd::close(4).unwrap();
    let _spec = transport::read_spec(std::io::stdin().lock()).unwrap();
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let start_time = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_ascii_whitespace()
        .nth(19)
        .unwrap()
        .parse()
        .unwrap();
    frame(&ReportFrame::Identity(ProcessIdentity {
        pid: std::process::id(),
        start_time,
        boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim()
            .into(),
    }));
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            if mode == "stream-failure" {
                "exit 7"
            } else {
                "exit 0"
            },
        ])
        .env_clear()
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let command = Started {
        pid: child.id(),
        pgid: child.id(),
    };
    frame(&ReportFrame::Started(command));
    let status = child.wait().unwrap();
    let counts = payloads(&mode);
    let report = RunReport {
        exit: Exit::Code(status.code().unwrap()),
        completion: Completion::Exited,
        ownership: Ownership::Known,
        stdout: StreamReport {
            bytes: counts[0],
            input_failed: mode == "stream-failure",
        },
        stderr: StreamReport {
            bytes: counts[1],
            input_failed: false,
        },
    };
    if matches!(mode.as_str(), "missing-timeout" | "missing-cancel") {
        std::thread::sleep(Duration::from_secs(18));
    } else if mode == "truncated" {
        let mut output = std::io::stdout().lock();
        output.write_all(&[8, 0, 0]).unwrap();
        output.flush().unwrap();
    } else {
        let terminal = ReportFrame::Report(report);
        frame(&terminal);
        if mode == "terminal-delay" {
            fs::write(root.join("terminal"), b"").unwrap();
            std::thread::sleep(Duration::from_millis(250));
            fs::write(root.join("exiting"), b"").unwrap();
        }
        if mode == "duplicate" {
            frame(&terminal);
        }
        if mode == "trailing" {
            let mut output = std::io::stdout().lock();
            output.write_all(&[8, 0, 0]).unwrap();
            output.flush().unwrap();
        }
    }
    nix::unistd::dup2(restore.as_raw_fd(), 1).unwrap();
}

fn payloads(mode: &str) -> [u64; 2] {
    let mut counts = [0, 0];
    if mode == "diagnostics" {
        let diagnostic = std::thread::spawn(|| {
            std::io::stderr()
                .lock()
                .write_all(&vec![b'd'; 1024 * 1024])
                .unwrap();
        });
        for _ in 0..16 {
            frame(&ReportFrame::Stdout(vec![b'o'; 65536].into()));
            frame(&ReportFrame::Stderr(vec![b'e'; 65536].into()));
        }
        diagnostic.join().unwrap();
        counts = [1024 * 1024; 2];
    } else if mode == "stream-failure" {
        for byte in format!("before{KEY}after").bytes() {
            frame(&ReportFrame::Stdout(vec![byte].into()));
            counts[0] += 1;
        }
        frame(&ReportFrame::Stderr(b"side".as_slice().into()));
        counts[1] = 4;
    } else {
        frame(&ReportFrame::Stdout(b"prefix".as_slice().into()));
        counts[0] = 6;
    }
    counts
}

pub(super) fn case(root: &Path, mode: &str) {
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    let process = launch::synthetic(root, mode, &spec(root, "unused", 10000));
    let stop = stop(if mode == "missing-timeout" {
        100
    } else {
        30000
    });
    let mut cancel_at = None;
    let result = pump::Pump::new(process, capture::Streams::new(&context).unwrap())
        .drive(&stop, |_, _| {
            if mode == "missing-cancel" {
                stop.cancel().cancel();
                cancel_at = Some(Instant::now());
            }
            true
        })
        .unwrap();
    let (account, stdout, stderr, duration) = result.into_parts();
    let stdout = stdout.unwrap();
    let stderr = stderr.unwrap();
    if matches!(
        mode,
        "truncated" | "duplicate" | "trailing" | "missing-timeout" | "missing-cancel"
    ) {
        let expected = match mode {
            "missing-timeout" => Completion::TimedOut,
            "missing-cancel" => Completion::Cancelled,
            _ => Completion::Exited,
        };
        assert!(matches!(
            account,
            Account::Lost {
                pgid: Some(_),
                completion,
            } if completion == expected
        ));
        assert_eq!(stdout.info().inline.text, "prefix");
        assert!(stdout.info().failed && stderr.info().failed);
    } else {
        let Account::Report { report, .. } = account else {
            panic!("synthetic report missing");
        };
        verify(root, mode, &report, &stdout, &stderr);
    }
    if mode == "missing-timeout" {
        assert!(
            Instant::now().saturating_duration_since(stop.deadline()) >= Duration::from_secs(10)
        );
        assert!(duration < Duration::from_secs(14));
    }
    if let Some(cancel_at) = cancel_at {
        assert!(cancel_at.elapsed() >= Duration::from_secs(10));
        assert!(duration < Duration::from_secs(14));
    }
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
}

fn verify(
    root: &Path,
    mode: &str,
    report: &RunReport,
    stdout: &PreparedCapture,
    stderr: &PreparedCapture,
) {
    if mode == "terminal-delay" {
        assert!(root.join("terminal").exists());
        assert!(root.join("exiting").exists());
    }
    if mode == "diagnostics" {
        assert_eq!(stdout.info().bytes_total, 1024 * 1024);
        assert_eq!(stderr.info().bytes_total, 1024 * 1024);
        assert!(stdout.info().inline.text.starts_with("oooo"));
        assert!(stderr.info().inline.text.starts_with("eeee"));
        assert!(
            !stdout.info().inline.text.contains("dddd")
                && !stderr.info().inline.text.contains("dddd")
        );
    }
    if mode == "stream-failure" {
        assert_eq!(report.exit, Exit::Code(7));
        assert!(stdout.info().failed);
        assert!(!stderr.info().failed);
        assert!(!stdout.info().inline.text.contains(KEY));
        assert!(!stdout.info().retained.text.contains(KEY));
        assert_eq!(stderr.info().inline.text, "side");
    }
}
