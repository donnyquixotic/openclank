//! A signal that stops a headless run stops what the run started first.

use rustix::process::{Pid, Signal, kill_process};

use super::*;
use crate::endpoint::{
    KEY, assert_ends_within_a_second, fixture_config, long_command, serve, shell_call,
    started_group,
};

#[test]
fn sigterm_stops_the_running_command_records_the_stop_and_exits_143() {
    let data = data_dir("exec-sigterm");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let group = data.join("group");
    let (port, _server) = serve(vec![shell_call(&long_command(&group))]);
    std::fs::write(config.join("config.toml"), fixture_config(port)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_openclank"))
        .current_dir(worktree())
        .args(["exec", "--mode", "full-auto", "--no-sandbox", "Wait."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let group = started_group(&group);
    kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
    assert_ends_within_a_second(group);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    let records: Vec<Value> = session_lines(&data)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let stopped = records
        .iter()
        .any(|record| record["type"] == "tool_outcome" && record["status"] == "cancelled");
    assert!(stopped, "{records:#?}");
    let cancelled = records
        .iter()
        .any(|record| record["type"] == "turn_finished" && record["reason"] == "cancelled");
    assert!(cancelled, "{records:#?}");
    let last = records.last().unwrap();
    assert_eq!(last["type"], "shutdown", "{records:#?}");
}
