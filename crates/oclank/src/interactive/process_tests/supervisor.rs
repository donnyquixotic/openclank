//! A fatal engine result reaches the recovery diagnostic only after the real terminal restores.

use super::*;
use crate::interactive::finish as completion;
use crate::report;
use oclank_core::session::SessionError;
use std::sync::mpsc;

pub(super) fn child() -> ! {
    let mut control = UnixStream::connect(std::env::var_os(CHILD_SOCKET).unwrap()).unwrap();
    control.set_read_timeout(Some(PATIENCE)).unwrap();
    control.set_write_timeout(Some(PATIENCE)).unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    let redactor = Arc::new(redactor);
    let mut app = oclank_tui::App::new(Arc::clone(&redactor));
    let (sender, events) = mpsc::channel();
    sender.send(event(json!({"type":"tool_call","op":7,"call_id":"","tool":"shell","args_display":"","origin":"user"}))).unwrap();
    sender
        .send(event(
            json!({"type":"error","class":"fixture","message":format!("awaiting {KEY}"),"op":7}),
        ))
        .unwrap();
    let engine = thread::spawn(move || {
        let mut signal = [0];
        control.read_exact(&mut signal).unwrap();
        assert_eq!(signal, *b"H");
        sender.send(event(json!({"type":"error","class":"supervisor","message":"the supervisor could not be reaped","op":7}))).unwrap();
        drop(sender);
        control
    });
    let shown = oclank_tui::run(&mut app, &events, &mut |command| {
        panic!("unexpected command: {command:?}")
    });
    let mut control = engine.join().unwrap();
    writeln!(control, "restored").unwrap();
    writeln!(io::stdout().lock(), "restored").unwrap();
    let mut release = [0];
    control.read_exact(&mut release).unwrap();
    assert_eq!(release, *b"R");
    let id = serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap();
    let code = match completion::run(
        Err(SessionError::SupervisorHalt(id)),
        shown,
        &redactor,
        &mut io::stderr().lock(),
    ) {
        Ok(code) => code,
        Err(error) => {
            report::failure(&error, false, &redactor);
            1
        }
    };
    finish(i32::from(code))
}

#[test]
fn supervisor_halt_restores_terminal_before_reporting_and_exits_three() {
    let scratch = Scratch::created("s");
    let socket = scratch.join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut terminal = Terminal::fixture(&scratch, &socket, "supervisor", KEY);
    let mut connected = None;
    until(|| match listener.accept() {
        Ok((stream, _)) => {
            connected = Some(stream);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("accepting control: {error}"),
    });
    let mut control = connected.unwrap();
    control.set_nonblocking(false).unwrap();
    control.set_read_timeout(Some(PATIENCE)).unwrap();
    control.set_write_timeout(Some(PATIENCE)).unwrap();
    terminal.wait_for(b"awaiting");
    assert!(!terminal.cooked());
    control.write_all(b"H").unwrap();
    terminal.wait_for(b"restored");
    let mut restored = String::new();
    BufReader::new(&control).read_line(&mut restored).unwrap();
    assert_eq!(restored, "restored\n");
    assert_eq!(terminal.flags(), terminal.baseline());
    assert!(!has(terminal.output(), b"needs you"));
    control.write_all(b"R").unwrap();
    terminal.wait_for(b"needs you");
    assert_eq!(
        terminal.wait(),
        3,
        "{}",
        String::from_utf8_lossy(terminal.output())
    );
    assert_eq!(terminal.flags(), terminal.baseline());
    assert!(!has(terminal.output(), KEY.as_bytes()));
}
