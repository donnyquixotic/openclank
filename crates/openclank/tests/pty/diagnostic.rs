//! Temporary, for one macOS run: what a terminal closed without a SIGHUP
//! reports here, and where a session on one stands five seconds after the
//! close. Written to the job's summary on CI and to standard error
//! otherwise; it asserts nothing.

use std::fmt::Write as _;
use std::process::Command;

use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use super::*;

/// Blocks in each way of waiting on standard input, already waiting when
/// the far end closes, and logs every return with the wall clock; then
/// asks again after the close. `spin` adds a thread that reads as the
/// interface does.
const PROBE: &str = r#"
import fcntl, os, select, struct, sys, termios, threading, time
out, spin = sys.argv[1], sys.argv[2] == "spin"
log = []
def note(name, what):
    log.append(f"{time.time():.3f} {name}: {what}")
def names(value):
    found = [n for n in ["POLLIN", "POLLPRI", "POLLOUT", "POLLERR", "POLLHUP", "POLLNVAL"] if value & getattr(select, n)]
    return "|".join(found) or "none"
def poll_waiter(name, events):
    end = time.time() + 4
    while time.time() < end:
        poller = select.poll()
        poller.register(0, events)
        got = poller.poll(max(1, int((end - time.time()) * 1000)))
        note(name, names(got[0][1]) if got else "nothing")
        if got and got[0][1] & (select.POLLHUP | select.POLLNVAL):
            return
        if got:
            time.sleep(0.1)
def select_waiter():
    end = time.time() + 4
    count = 0
    while time.time() < end and count < 10:
        got = select.select([0], [], [], max(0.01, end - time.time()))[0]
        note("select", "readable" if got else "nothing")
        count += 1
        if got:
            time.sleep(0.1)
def kqueue_waiter():
    if not hasattr(select, "kqueue"):
        return
    end = time.time() + 4
    while time.time() < end:
        queue = select.kqueue()
        change = select.kevent(0, select.KQ_FILTER_READ, select.KQ_EV_ADD)
        got = queue.control([change], 1, max(0.01, end - time.time()))
        if not got:
            note("kqueue", "nothing")
            continue
        eof = bool(got[0].flags & select.KQ_EV_EOF)
        note("kqueue", f"eof={eof} data={got[0].data}")
        if eof:
            return
        time.sleep(0.1)
def reader():
    end = time.time() + 4
    reads = 0
    while time.time() < end:
        try:
            got = os.read(0, 1024)
        except OSError as error:
            note("reader", f"error {error.errno}")
            return
        reads += 1
        if reads <= 3 or not got and reads % 100000 == 0:
            note("reader", repr(got))
    note("reader", f"{reads} reads")
threads = [
    threading.Thread(target=poll_waiter, args=("poll HUP", select.POLLHUP)),
    threading.Thread(target=poll_waiter, args=("poll IN|HUP", select.POLLIN | select.POLLHUP)),
    threading.Thread(target=select_waiter),
    threading.Thread(target=kqueue_waiter),
]
if spin:
    threads.append(threading.Thread(target=reader))
note("self", f"pid {os.getpid()} sid {os.getsid(0)} pgrp {os.getpgrp()}")
for thread in threads:
    thread.start()
time.sleep(0.3)
os.write(1, b"ready\r\n")
for thread in threads:
    thread.join()
poller = select.poll()
poller.register(0, select.POLLHUP)
got = poller.poll(200)
note("after, poll HUP", names(got[0][1]) if got else "nothing")
try:
    waiting = struct.unpack("i", fcntl.ioctl(0, termios.FIONREAD, b"\0\0\0\0"))[0]
    note("after, FIONREAD", waiting)
except OSError as error:
    note("after, FIONREAD", f"error {error.errno}")
with open(out, "w") as file:
    file.write("\n".join(log) + "\ndone\n")
"#;

/// The wall clock, as the probe writes it.
fn now() -> String {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    format!("{:.3}", since.as_secs_f64())
}

/// What `program` with `args` prints, or why it couldn't run.
fn run(program: &str, args: &[&str]) -> String {
    Command::new(program).args(args).output().map_or_else(
        |error| format!("{program}: {error}\n"),
        |output| {
            let text = String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr);
            text.lines().take(300).collect::<Vec<_>>().join("\n") + "\n"
        },
    )
}

/// The probe on a terminal that isn't its controlling one, closed without
/// a keystroke or with the session tests' `hang_up`.
fn probe(report: &mut String, style: &str) {
    let dir = scratch(&format!("diagnostic-{style}"));
    let script = dir.join("probe.py");
    fs::write(&script, PROBE).unwrap();
    let out = dir.join("probe.out");
    let mut command = CommandBuilder::new("python3");
    command.arg("-I");
    command.arg(&script);
    command.arg(&out);
    command.arg(if style == "spin" { "spin" } else { "still" });
    command.set_controlling_tty(false);
    let closed = if style == "clean" {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pty.slave.spawn_command(command).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let mut seen = Vec::new();
        let mut buffer = [0; 256];
        while !String::from_utf8_lossy(&seen).contains("ready") {
            let read = reader.read(&mut buffer).unwrap();
            assert!(read > 0, "the probe ended early");
            seen.extend_from_slice(&buffer[..read]);
        }
        drop(reader);
        drop(pty.master);
        let closed = now();
        let _ = child.wait();
        closed
    } else {
        let mut terminal = Terminal::spawned(&dir, command);
        terminal.wait_for("ready");
        terminal.hang_up();
        let closed = now();
        let _ = terminal.child.wait();
        closed
    };
    let found = fs::read_to_string(&out).unwrap_or_else(|error| format!("no output: {error}\n"));
    let _ = writeln!(report, "## probe, {style} close at {closed}\n{found}");
}

/// The session at the trust question, five seconds after a close that
/// sends no SIGHUP: its state and threads, and the terminals each side
/// still holds.
fn session(report: &mut String) {
    let dir = scratch("diagnostic-session");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::uncontrolled(&dir);
    terminal.wait_for("Trust");
    terminal.hang_up();
    let closed = now();
    thread::sleep(Duration::from_secs(5));
    let pid = terminal.child.process_id().unwrap().to_string();
    let ended = terminal.child.try_wait().unwrap();
    let _ = writeln!(
        report,
        "## session, closed at {closed}, after five seconds: {ended:?}"
    );
    if ended.is_none() {
        report.push_str(&run("ps", &["-o", "pid,stat,%cpu,command", "-p", &pid]));
        report.push_str(&run("lsof", &["-p", &pid]));
        if cfg!(target_os = "macos") {
            report.push_str(&run("sample", &[&pid, "1"]));
        } else {
            report.push_str(&run(
                "sh",
                &[
                    "-c",
                    &format!(
                        "for t in /proc/{pid}/task/*; do echo $(cat $t/comm) $(cat $t/wchan); done"
                    ),
                ],
            ));
        }
    }
    report.push_str(&run(
        "lsof",
        &["-a", "-p", &std::process::id().to_string(), "-d", "0-200"],
    ));
}

#[test]
fn diagnostic_what_a_terminal_closed_without_a_sighup_reports() {
    let mut report = String::new();
    for style in ["clean", "hang-up", "spin"] {
        probe(&mut report, style);
    }
    session(&mut report);
    let text = format!("```text\n{report}```\n");
    match std::env::var_os("GITHUB_STEP_SUMMARY") {
        Some(summary) => {
            let mut file = fs::OpenOptions::new().append(true).open(summary).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }
        None => io::stderr().write_all(text.as_bytes()).unwrap(),
    }
}
