//! Actual terminal keys pass through the public-event ownership prompt and restore the terminal.

use super::*;
use oclank_core::record::ContentHash;

use std::sync::mpsc;

pub(super) fn child() -> ! {
    let mut control = UnixStream::connect(std::env::var_os(CHILD_SOCKET).unwrap()).unwrap();
    control.set_write_timeout(Some(PATIENCE)).unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    let mut app = oclank_tui::App::new(Arc::new(redactor));
    let (sender, events) = mpsc::channel();
    for body in [
        json!({"type":"tool_call","op":7,"call_id":"","tool":"shell","args_display":"","origin":"user"}),
        json!({
            "type":"tool_intent","op":7,"tool":"shell","args":{"argv":["sleep","9",KEY]},
            "intent_hash":ContentHash::of(b"fixture"),"cwd":"/work","observed_absent":[],
            "sandbox":{"applied":"none","network":true},
            "env_policy":ContentHash::of(b"environment"),"timeout_ms":1000,"policy":1
        }),
        json!({
            "type":"tool_outcome","op":7,"status":"error","duration_ms":0,"result":"",
            "process":{"pgid":17,"reaped":false,"ownership":"unknown"}
        }),
    ] {
        sender.send(event(body)).unwrap();
    }
    let mut sender = Some(sender);
    oclank_tui::run(&mut app, &events, &mut |command| {
        match command {
            Command::Acknowledge { op } => {
                assert_eq!(op, Seq(7));
                writeln!(control, "acknowledged").unwrap();
                sender
                    .as_ref()
                    .unwrap()
                    .send(event(json!({
                        "type":"reconciled","op":7,"note":"","ownership":"resolved"
                    })))
                    .unwrap();
            }
            Command::Quit => writeln!(control, "quit").unwrap(),
            other => panic!("unexpected command: {other:?}"),
        }
        drop(sender.take());
    })
    .unwrap();
    finish(i32::try_from(EXPECTED_EXIT).unwrap())
}

#[test]
fn terminal_ownership_keys_acknowledge_or_quit_and_restore_terminal_flags() {
    for (key, expected) in [
        (b"a".as_slice(), "acknowledged"),
        (b"\r".as_slice(), "acknowledged"),
        (b"q".as_slice(), "quit"),
    ] {
        let scratch = Scratch::created("o");
        let socket = scratch.join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut terminal = Terminal::fixture(&scratch, &socket, "ownership", KEY);
        let mut connected = None;
        until(|| match listener.accept() {
            Ok((stream, _)) => {
                connected = Some(stream);
                true
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
            Err(error) => panic!("accepting control: {error}"),
        });
        let control = connected.unwrap();
        control.set_nonblocking(false).unwrap();
        control.set_read_timeout(Some(PATIENCE)).unwrap();
        terminal.wait_for(b"Acknowledge");
        terminal.wait_for(b"\"sleep\"");
        terminal.wait_for(b"17.");
        terminal.wait_for(b"\"[!]\"");
        assert!(!terminal.cooked());
        terminal.send(key);
        let mut answer = String::new();
        BufReader::new(control).read_line(&mut answer).unwrap();
        assert_eq!(answer.trim(), expected);
        assert_eq!(terminal.wait(), EXPECTED_EXIT);
        assert_eq!(terminal.flags(), terminal.baseline());
        assert!(!has(terminal.output(), KEY.as_bytes()));
    }
}
