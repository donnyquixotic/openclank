use super::*;
use oclank_core::record::SessionId;
use std::process::{Command, Stdio};

fn recorded(dir: &Path) -> SessionId {
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("OCLANK_CONFIG_DIR", dir.join("config"))
        .env("OCLANK_DATA_DIR", dir.join("data"))
        .env("OCLANK_MODEL", "echo/echo")
        .env("OCLANK_NO_KEYCHAIN", "1")
        .current_dir(dir.join("work"))
        .args(["exec", "fixture"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let sessions: Vec<_> = fs::read_dir(dir.join("data/sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [session] = sessions.as_slice() else {
        panic!("one root session")
    };
    let path = session.join("records-000001.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    let mut initial: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .take_while(|record| {
            matches!(
                record["type"].as_str(),
                Some("header" | "policy" | "bindings")
            )
        })
        .collect();
    assert!(initial.iter().any(|record| record["type"] == "bindings"));
    for record in &mut initial {
        if record["type"] == "bindings" {
            for role in ["planner", "implementer", "reviewer", "session_model"] {
                record[role]["endpoint"] = json!("a");
                record[role]["model"] = json!("old");
            }
        }
    }
    let initial = initial
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(path, initial).unwrap();
    SessionId(
        session
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap(),
    )
}

fn finished(terminal: &mut Terminal) -> bool {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            return status.success();
        }
        assert!(Instant::now() < deadline, "{}", terminal.shown());
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn recovery_routes_before_setup_and_never_admits_the_configured_provider() {
    for configured in [false, true] {
        let dir = scratch("record-recovery");
        let id = recorded(&dir);
        if configured {
            use std::os::unix::fs::PermissionsExt as _;
            fs::write(dir.join("config/config.toml"), "model='b/unlisted'\n[endpoints.b]\nprotocol='anthropic_messages'\nbase_url='unsupported://unused'\nkey='file'\n").unwrap();
            fs::create_dir(dir.join("config/keys")).unwrap();
            let key = dir.join("config/keys/b");
            fs::write(&key, "fixture-key-0123456789").unwrap();
            fs::set_permissions(key, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let id = id.to_string();
        for args in [vec!["--resume", id.as_str()], vec!["--continue"]] {
            let mut terminal = Terminal::arguments(&dir, &args);
            terminal.wait_for("Nothing needs you.");
            assert!(finished(&mut terminal), "{}", terminal.shown());
            assert!(terminal.cooked());
            assert!(!terminal.shown().contains("fixture-key-0123456789"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

fn append_record(records: &mut Vec<Value>, mut body: Value) -> u64 {
    let previous = records.last().unwrap();
    let seq = previous["seq"].as_u64().unwrap() + 1;
    body["seq"] = json!(seq);
    body["at"] = previous["at"].clone();
    if matches!(
        body["type"].as_str(),
        Some("request_reserved" | "tool_call")
    ) {
        body["op"] = json!(seq);
    }
    let record: oclank_core::record::Record = serde_json::from_value(body).unwrap();
    records.push(serde_json::to_value(record).unwrap());
    seq
}

fn halted_records(dir: &Path, started: bool) -> (SessionId, u64, u64) {
    use oclank_core::provider::Disposition;
    use oclank_core::record::{ContentHash, Cost, Usage};
    let id = recorded(dir);
    let path = dir
        .join("data/sessions")
        .join(id.to_string())
        .join("records-000001.jsonl");
    let mut records: Vec<Value> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let policy = records
        .iter()
        .find(|record| record["type"] == "policy")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let bindings = records
        .iter()
        .find(|record| record["type"] == "bindings")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let cwd = records
        .iter()
        .find(|record| record["type"] == "header")
        .unwrap()["worktree"]
        .clone();
    let hash = ContentHash::of(b"fixture prefix");
    let input = append_record(
        &mut records,
        json!({"type":"user_input","text":"first","attachments":[],"images":[],"source":"exec_arg","state":"immediate"}),
    );
    append_record(
        &mut records,
        json!({"type":"turn_started","turn":1,"inputs":[input],"policy":policy,"bindings":bindings,"depth":0,"context":{"prefix_hash":hash,"estimated_tokens":0},"tools":["shell"]}),
    );
    let request = append_record(
        &mut records,
        json!({"type":"request_reserved","attempt":1,"purpose":"turn","role":"implementer","endpoint":"a","model":"old","reservation_usd":"0","budget_remaining_usd":null,"prefix_hash":hash,"output_limit":4096}),
    );
    append_record(
        &mut records,
        json!({"type":"request_outcome","op":request,"attempt":1,"status":"completed","error":null,"usage":Usage::default(),"accounting":"uncertain","cost_usd":Cost::default(),"stop_reason":"tool_use"}),
    );
    let args = json!({"argv":["missing-command"]});
    let content=["first","later"].map(|name|json!({"type":"tool_use","id":name,"name":"shell","args":args,"disposition":Disposition::Executable,"display":null}));
    let output = append_record(
        &mut records,
        json!({"type":"model_output","op":request,"attempt":1,"content":content,"partial":false,"truncated_output":false}),
    );
    let op = append_record(
        &mut records,
        json!({"type":"tool_call","call_id":format!("first@{output}"),"tool":"shell","args_display":"","origin":{"output":output,"index":0}}),
    );
    append_record(
        &mut records,
        json!({"type":"permission_decided","op":op,"decision":"ask","rule":null,"reason":"Command asks.","deny_reason":null,"policy":policy,"live_policy":{"session":id,"seq":policy}}),
    );
    let intent_hash=ContentHash::of(&serde_json::to_vec(&json!({"tool":"shell","args":args,"cwd":cwd,"preimage_hash":null,"observed_absent":[]})).unwrap());
    append_record(
        &mut records,
        json!({"type":"approval_requested","op":op,"intent_hash":intent_hash,"display":"shell: missing-command"}),
    );
    append_record(
        &mut records,
        json!({"type":"approval_answered","op":op,"intent_hash":intent_hash,"answer":"yes","rule":null}),
    );
    append_record(
        &mut records,
        json!({"type":"tool_intent","op":op,"tool":"shell","args":args,"intent_hash":intent_hash,"cwd":cwd,"preimage":null,"observed_absent":[],"sandbox":{"applied":"none","network":true,"signals_scoped":false},"env_policy":hash,"timeout_ms":1000,"policy":policy}),
    );
    if started {
        append_record(
            &mut records,
            json!({"type":"process_started","op":op,"supervisor":{"pid":41,"start_time":9,"boot_id":"fixture boot"},"pgid":42}),
        );
    }
    let queued = append_record(
        &mut records,
        json!({"type":"user_input","text":"queued","attachments":[],"images":[],"source":"stdin","state":"queued"}),
    );
    append_record(
        &mut records,
        json!({"type":"error","class":"supervisor","op":op,"message":format!("OpenClank could not confirm that this command's supervisor stopped: no exit after the kill. The command is not settled and this session stops here. Run oclank --resume {id} to settle it.")}),
    );
    fs::write(
        path,
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    (id, op, queued)
}

fn recovered(dir: &Path, id: SessionId, op: u64, queued: u64) {
    let path = dir
        .join("data/sessions")
        .join(id.to_string())
        .join("records-000001.jsonl");
    let records: Vec<Value> = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let outcomes: Vec<_> = records
        .iter()
        .filter(|record| record["type"] == "tool_outcome")
        .collect();
    assert_eq!(outcomes.len(), 2);
    let first = outcomes.iter().find(|outcome| outcome["op"] == op).unwrap();
    assert_eq!(first["status"], "reconciled");
    for field in ["exit", "capture", "process"] {
        assert_eq!(first.get(field), Some(&Value::Null));
    }
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| outcome["status"] == "not_executed" && outcome["reason"] == "resumed")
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
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "reconciled" && record["op"] == op)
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

#[test]
fn supervisor_halt_reopens_for_verdict_without_rerun_and_settles_once() {
    for (started, verdict) in [(false, "d"), (true, "f")] {
        let dir = scratch("supervisor-recovery");
        let (id, op, queued) = halted_records(&dir, started);
        let text = id.to_string();
        let mut terminal = Terminal::arguments(&dir, &["--resume", &text]);
        terminal.wait_for("Did it take effect?");
        assert!(terminal.cooked());
        if started {
            assert!(terminal.shown().contains("Process group 42"));
        }
        terminal.answer(verdict);
        terminal.wait_for("Nothing needs you.");
        assert!(finished(&mut terminal), "{}", terminal.shown());
        recovered(&dir, id, op, queued);
        let mut again = Terminal::arguments(&dir, &["--resume", &text]);
        again.wait_for("Nothing needs you.");
        assert!(finished(&mut again), "{}", again.shown());
        assert!(!again.shown().contains("Did it take effect?"));
        recovered(&dir, id, op, queued);
        drop(terminal);
        drop(again);
        fs::remove_dir_all(dir).unwrap();
    }
}
