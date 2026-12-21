//! A signal that stops a headless run stops what the run started first.

use std::process::{Child, Command};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

use super::*;
use crate::endpoint::{
    KEY, assert_ends_within_a_second, fixture_config, long_command, serve, shell_call,
    started_group, stubborn_server,
};

#[test]
fn sigterm_stops_the_running_command_records_the_stop_and_exits_143() {
    let data = data_dir("exec-sigterm");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let group = data.join("group");
    let (port, _server) = serve(vec![shell_call(&long_command(&group))]);
    std::fs::write(config.join("config.toml"), fixture_config(port)).unwrap();
    let child = binary()
        .current_dir(worktree())
        .args(["exec", "--mode", "auto", "--no-sandbox", "Wait."])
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

/// `openclank exec Hello.` as `command` starts it, on the echo with the MCP
/// `servers` configured, its sessions under `data`.
fn exec_with(mut command: Command, data: &Path, servers: &str) -> Child {
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let configured = format!("model = \"echo/echo\"\n{servers}");
    std::fs::write(config.join("config.toml"), configured).unwrap();
    command
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn sigterm_while_servers_start_stops_them_records_the_stop_and_exits_143() {
    let data = data_dir("exec-sigterm-start");
    std::fs::create_dir_all(&data).unwrap();
    let pid = data.join("server.pid");
    // A server that never answers holds the start open for its ten seconds.
    let servers = format!(
        "{}[mcp_servers.silent]\ncommand = \"sleep\"\nargs = [\"60\"]\n",
        stubborn_server(&data, &pid)
    );
    let child = exec_with(binary(), &data, &servers);
    let server = started_group(&pid);
    kill_process(Pid::from_child(&child), Signal::TERM).unwrap();
    let stopped = Instant::now();
    let output = child.wait_with_output().unwrap();
    assert!(stopped.elapsed() < Duration::from_secs(1), "{output:?}");
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    assert_ends_within_a_second(server);
    let last: Value = serde_json::from_str(session_lines(&data).last().unwrap()).unwrap();
    assert_eq!(last["type"], "shutdown", "{last:#?}");
}

#[test]
fn exec_leaves_sighup_alone_so_a_run_under_nohup_goes_on() {
    let data = data_dir("exec-nohup");
    let pid = data.join("server.pid");
    // A server that leaves after a second holds the start open until then.
    let servers = format!(
        "[mcp_servers.brief]\ncommand = \"sh\"\nargs = [\"-c\", \"echo $$ > '{}'; exec sleep 1\"]\n",
        pid.display()
    );
    let mut nohup = Command::new("nohup");
    nohup.arg(binary().get_program()).env("HOME", home());
    let child = exec_with(nohup, &data, &servers);
    started_group(&pid);
    kill_process(Pid::from_child(&child), Signal::HUP).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
}
