//! Test-only controls and scope snapshots retain evidence from the actual application child.

use super::*;
use oclank_core::frontend::{Command, Event, Submission};
use oclank_core::record::InputSource;
use std::os::unix::fs::MetadataExt as _;

pub(super) fn scope_snapshot(root: &Path, label: &str) {
    let paths = [PathBuf::from("/tmp/.git"), root.join("work/.git")];
    let metadata = paths
        .iter()
        .map(|path| {
            let found = match fs::symlink_metadata(path) {
                Ok(stat) => {
                    json!({"dev":stat.dev(),"ino":stat.ino(),"mode":stat.mode(),"len":stat.len()})
                }
                Err(error) => json!({"error":error.to_string()}),
            };
            json!({"path":path,"metadata":found})
        })
        .collect::<Vec<_>>();
    fs::write(root.join(format!("scope-{label}.json")), serde_json::to_vec_pretty(&json!({
        "pid":std::process::id(),"stage":label,"namespace":fs::read_link("/proc/self/ns/mnt").unwrap(),"paths":metadata
    })).unwrap()).unwrap();
    fs::write(
        root.join(format!("mounts-{label}")),
        fs::read("/proc/self/mountinfo").unwrap(),
    )
    .unwrap();
}

pub(super) fn controls(root: PathBuf, sender: tokio::sync::mpsc::Sender<Command>) {
    std::thread::spawn(move || {
        wait(&root.join("queue-go"));
        sender
            .blocking_send(Command::Submit(Submission {
                text: "queued before crash".into(),
                attachments: vec![],
                images: vec![],
                source: InputSource::Tui,
            }))
            .unwrap();
    });
}

pub(super) fn event(root: &Path, case: &str, event: &Event) {
    let intent = matches!(&event.kind, EventKind::Record(appended)
        if matches!(appended.record.body, RecordBody::ToolIntent(_)));
    match case {
        "script-crash-intent" if intent => crash(root),
        // The command starts once the engine is past this event, so the cut
        // waits for it on its own thread.
        "script-crash-started" if intent => {
            let root = root.to_owned();
            std::thread::spawn(move || {
                wait(&root.join("work/tree.json"));
                crash(&root);
            });
        }
        _ => {}
    }
}

#[expect(
    clippy::exit,
    reason = "The isolated script fixture cuts the actual application at one record event"
)]
fn crash(root: &Path) -> ! {
    scope_snapshot(root, "crash");
    fs::write(root.join("crash-point"), b"ready").unwrap();
    wait(&root.join("crash-go"));
    std::process::exit(86);
}

fn wait(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "script control deadline: {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
