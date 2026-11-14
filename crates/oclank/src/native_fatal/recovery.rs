use super::*;

fn records(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub(super) fn check(root: &Path, point: &str, failure: &str) {
    let sessions = fs::read_dir(root.join("data/sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    let [session] = sessions.as_slice() else {
        panic!("one native session required")
    };
    let path = session.join("records-000001.jsonl");
    let before = records(&path);
    let (op, queued) = check_halt(&before, point, failure);
    assert_eq!(fs::read_dir(session.join("payloads")).unwrap().count(), 0);
    let id = session.file_name().unwrap().to_str().unwrap();
    let mut resume = Terminal::resume(root, id);
    resume.wait_for("Did it take effect?");
    assert!(resume.cooked());
    if point == "report" {
        assert!(resume.shown().contains("Process group"));
    }
    assert!(!resume.shown().contains(KEY));
    resume.answer(if failure == "echild" { "d" } else { "f" });
    resume.wait_for("Nothing needs you.");
    assert_eq!(resume.wait(), 0, "{}", resume.shown());
    assert!(resume.cooked());
    reconciled(&path, op, queued);
    let first = records(&path);
    let mut again = Terminal::resume(root, id);
    again.wait_for("Nothing needs you.");
    assert_eq!(again.wait(), 0, "{}", again.shown());
    assert!(again.cooked());
    assert!(!again.shown().contains("Did it take effect?"));
    reconciled(&path, op, queued);
    let second = records(&path);
    for kind in ["tool_outcome", "reconciled", "turn_finished"] {
        assert_eq!(
            first.iter().filter(|record| record["type"] == kind).count(),
            second
                .iter()
                .filter(|record| record["type"] == kind)
                .count(),
            "second reopen repeated {kind}"
        );
    }
}

fn reconciled(path: &Path, op: u64, queued: u64) {
    let records = records(path);
    let outcomes = records
        .iter()
        .filter(|record| record["type"] == "tool_outcome")
        .collect::<Vec<_>>();
    assert_eq!(outcomes.len(), 2);
    let command = outcomes.iter().find(|record| record["op"] == op).unwrap();
    assert_eq!(command["status"], "reconciled");
    for field in ["exit", "process", "capture"] {
        assert_eq!(command.get(field), Some(&Value::Null), "{field}");
    }
    assert_eq!(
        outcomes
            .iter()
            .filter(|record| record["status"] == "not_executed" && record["reason"] == "resumed")
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "reconciled" && record["op"] == op)
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "turn_finished" && record["reason"] == "interrupted")
            .count(),
        1
    );
    assert!(!records.iter().any(|record| {
        record["type"] == "turn_started"
            && record["inputs"]
                .as_array()
                .is_some_and(|inputs| inputs.contains(&json!(queued)))
    }));
}

fn check_halt(before: &[Value], point: &str, failure: &str) -> (u64, u64) {
    let error = before.last().unwrap();
    assert_eq!(error["type"], "error");
    assert_eq!(error["class"], "supervisor");
    let cause = if failure == "echild" {
        format!("{:?}", io::Error::from(nix::errno::Errno::ECHILD).kind())
    } else {
        "no exit after the kill".into()
    };
    assert!(error["message"].as_str().unwrap().contains(&cause));
    let op = error["op"].as_u64().unwrap();
    let queued = before
        .iter()
        .find(|record| {
            record["type"] == "user_input" && record["text"] == "queued before native halt"
        })
        .unwrap();
    assert_eq!(queued["state"], "queued");
    let queued = queued["seq"].as_u64().unwrap();
    for kind in [
        "tool_call",
        "permission_decided",
        "approval_requested",
        "approval_answered",
        "tool_intent",
    ] {
        assert_eq!(
            before
                .iter()
                .filter(|record| record["type"] == kind)
                .count(),
            1,
            "{kind}"
        );
    }
    assert!(!before.iter().any(|record| matches!(
        record["type"].as_str(),
        Some("tool_outcome" | "turn_finished" | "shutdown")
    )));
    assert!(
        !before
            .iter()
            .any(|record| record["text"] == "must not be recorded after halt")
    );
    let intent = before
        .iter()
        .position(|record| record["type"] == "tool_intent")
        .unwrap();
    assert!(
        !before[intent + 1..]
            .iter()
            .any(|record| record["type"] == "policy")
    );
    assert_eq!(
        before
            .iter()
            .filter(|record| record["type"] == "process_started")
            .count(),
        usize::from(point == "report")
    );

    (op, queued)
}
