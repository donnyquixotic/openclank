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
