//! Delayed public menu events cannot reopen locally answered command consent.

use super::*;
use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
use oclank_core::record::ContentHash;
use std::sync::mpsc;

pub(super) fn child() -> ! {
    let mut control = UnixStream::connect(std::env::var_os(CHILD_SOCKET).unwrap()).unwrap();
    control.set_write_timeout(Some(PATIENCE)).unwrap();
    let mut app = oclank_tui::App::new(Arc::new(Redactor::new()));
    app.paste("retained draft");
    let (sender, events) = mpsc::channel();
    for body in [
        json!({"type":"tool_call","op":7,"call_id":"","tool":"shell","args_display":"","origin":"user"}),
        json!({"type":"approval_requested","op":7,"intent_hash":ContentHash::of(b"fixture"),"display":"shell: safe\nruns: /safe\nin: /work\nNot sandboxed: runs with your access to files and the network."}),
    ] {
        sender.send(event(body)).unwrap();
    }
    let mut observed = control.try_clone().unwrap();
    let ready =
        std::path::PathBuf::from(std::env::var_os(CHILD_SOCKET).unwrap()).with_file_name("ready");
    let mut announced = false;
    let mut pending = false;
    let mut checked = false;
    oclank_tui::test_support::observe(move |point| match point {
        oclank_tui::test_support::Point::Tick if !announced => {
            announced = true;
            fs::write(&ready, b"ready").unwrap();
        }
        oclank_tui::test_support::Point::Enter(_) => pending = true,
        oclank_tui::test_support::Point::Tick if pending && !checked => {
            checked = true;
            writeln!(observed, "input-consumed").unwrap();
        }
        _ => (),
    });
    let mut sender = Some(sender);
    let mut answered = None;
    oclank_tui::run(&mut app, &events, &mut |command| match command {
        Command::AnswerShell { id, answer } => {
            assert_eq!(id, ShellPromptId::initial(Seq(7)));
            assert!(matches!(answer, ShellAnswer::Yes | ShellAnswer::No));
            assert!(answered.replace(answer).is_none());
            let mut metadata = event(json!({"type":"tool_call","op":7,"call_id":"","tool":"shell","args_display":"","origin":"user"}));
            metadata.kind = EventKind::ShellPrompt {
                id,
                menu: ShellMenu::Initial { always: false },
            };
            sender.as_ref().unwrap().send(metadata).unwrap();
            writeln!(control, "answered").unwrap();
        }
        Command::Submit(input) => {
            assert_eq!(input.text, "retained draft");
            assert!(answered.is_some());
            writeln!(control, "submitted").unwrap();
            drop(sender.take());
        }
        other => panic!("unexpected late-menu command: {other:?}"),
    })
    .unwrap();
    oclank_tui::test_support::clear();
    finish(i32::try_from(EXPECTED_EXIT).unwrap())
}

#[test]
fn delayed_initial_menu_cannot_reopen_yes_or_no_before_answer_record() {
    for answer in *b"yn" {
        let scratch = Scratch::created("p");
        let socket = scratch.join("s");
        assert!(
            socket.as_os_str().as_encoded_bytes().len() < 104,
            "fixture socket must fit macOS sun_path"
        );
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut terminal = Terminal::fixture(&scratch, &socket, "approval-late", KEY);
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
        control.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut control = BufReader::new(control);
        terminal.wait_until(|| scratch.join("ready").exists());
        let mut keys = vec![answer];
        keys.extend_from_slice(b"\x1b[13;5u");
        terminal.send(&keys);
        assert_eq!(receipt(&mut control, &mut terminal), "answered\n");
        assert_eq!(
            receipt(&mut control, &mut terminal),
            "input-consumed\n",
            "delayed Initial resurrected answered consent"
        );
        terminal.send(b"\x1b[13;5u");
        assert_eq!(receipt(&mut control, &mut terminal), "submitted\n");
        assert_eq!(terminal.wait(), EXPECTED_EXIT);
        assert_eq!(terminal.flags(), terminal.baseline());
    }
}

fn receipt(control: &mut BufReader<UnixStream>, terminal: &mut Terminal) -> String {
    control.get_mut().set_nonblocking(true).unwrap();
    let mut received = String::new();
    let mut closed = false;
    terminal.wait_until(|| match control.read_line(&mut received) {
        Ok(0) => {
            closed = true;
            true
        }
        Ok(_) => {
            assert!(received.len() < 1024);
            received.ends_with('\n')
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("reading control: {error}"),
    });
    if closed {
        let code = terminal.wait();
        panic!(
            "control closed with exit {code}: {}",
            String::from_utf8_lossy(terminal.output())
        );
    }
    received
}
