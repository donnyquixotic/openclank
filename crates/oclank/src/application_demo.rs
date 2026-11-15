//! Isolated application exercises use production startup and native tools with an in-process model.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use oclank_core::frontend::EventKind;
use oclank_core::record::{PermissionMode, RecordBody};
use oclank_core::redact::Redactor;
use oclank_core::session::Ending;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

mod driver;
mod provider;
mod script_support;

const ROOT: &str = "OCLANK_M1_ROOT";
const CASE: &str = "OCLANK_M1_CASE";
const DRIVER_CASE: &str = "OCLANK_M1_DRIVER_CASE";

#[expect(
    clippy::exit,
    reason = "Isolated application fixtures expose real completion and abrupt process exit"
)]
#[test]
fn child() {
    if let Ok(case) = std::env::var(DRIVER_CASE) {
        driver::exercise(&case);
        return;
    }
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    let mut connection =
        crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    let redactor = Arc::clone(&connection.redactor);
    connection.provider = Arc::new(provider::Model {
        inner: Arc::clone(&connection.provider),
        root: root.clone(),
        case: case.clone(),
        step: std::sync::atomic::AtomicUsize::new(0),
    });
    let (sink, events) = mpsc::channel();
    let event_root = root.clone();
    let event_case = case.clone();
    let mut identified = false;
    if case.starts_with("script-") {
        script_support::scope_snapshot(&root, "before-startup");
    }
    let started = crate::launch::start(connection,
        if matches!(case.as_str(), "fix-auto-edit" | "script-auto-edit") {PermissionMode::AutoEdit} else {PermissionMode::Ask},
        Box::new(move |event| {
            if !identified {
                fs::write(event_root.join("id.next"), event.session.to_string()).unwrap();
                fs::rename(event_root.join("id.next"), event_root.join("id")).unwrap();
                identified = true;
            }
            if matches!(&event.kind,EventKind::Record(appended) if matches!(appended.record.body,RecordBody::TurnFinished(_))) {
                fs::write(event_root.join("finished"), b"finished").unwrap();
            }
            if event_case.starts_with("script-") {script_support::event(&event_root,&event_case,&event);}
            sink.send(event).ok();
        }),crate::launch::Interaction::Headless).unwrap();
    let (sender, commands) = tokio::sync::mpsc::channel(64);
    if case.starts_with("script-") {
        script_support::scope_snapshot(&root, "after-startup");
    }
    if case.ends_with("-refresh") || case.starts_with("script-crash-") {
        script_support::controls(root.clone(), case.clone(), sender.clone());
    }
    let runtime = crate::launch::runtime().unwrap();
    let engine = std::thread::spawn(move || {
        runtime.block_on(started.session.run(
            commands,
            Ending::Interactive,
            CancellationToken::new(),
        ))
    });
    let frame_root = root.clone();
    let mut frame = 0;
    oclank_tui::test_support::observe(move |point| {
        if let oclank_tui::test_support::Point::Displayed(op) = point {
            frame += 1;
            fs::write(
                frame_root.join("frame.next"),
                json!({"frame":frame,"op":op}).to_string(),
            )
            .unwrap();
            fs::rename(frame_root.join("frame.next"), frame_root.join("frame")).unwrap();
        }
    });
    if case == "crash" {
        let crash_root = root;
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !crash_root.join("crash-go").exists() {
                assert!(Instant::now() < deadline, "crash fixture gate");
                std::thread::sleep(Duration::from_millis(1));
            }
            std::process::exit(86);
        });
    }
    let mut app = oclank_tui::App::new(Arc::clone(&redactor)).with_mode_cap(started.max_mode);
    let shown = oclank_tui::run(&mut app, &events, &mut |command| {
        sender.blocking_send(command).ok();
    });
    oclank_tui::test_support::clear();
    drop(sender);
    let ended = engine.join().unwrap();
    let code = crate::interactive::finish_native_fixture(ended, shown, &redactor);
    std::process::exit(i32::from(code));
}
