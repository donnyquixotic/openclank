//! A long command for the model to ask for, and what it started.

use std::path::Path;
use std::time::{Duration, Instant};

use rustix::process::{Pid, test_kill_process_group};
use serde_json::{Value, json};

/// A stream whose one call runs `command` in the shell.
pub(crate) fn shell_call(command: &str) -> String {
    tool_call("shell", &json!({ "command": command }))
}

/// A stream whose one call is to the tool `name` with `arguments`.
pub(crate) fn tool_call(name: &str, arguments: &Value) -> String {
    let call = json!({"choices": [{
        "index": 0,
        "delta": {"tool_calls": [{
            "index": 0,
            "id": "call-1",
            "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()},
        }]},
        "finish_reason": "tool_calls",
    }]});
    format!("data: {call}\n\ndata: [DONE]\n\n")
}

/// A command that writes its process group to `group` and then sleeps for
/// five minutes.
pub(crate) fn long_command(group: &Path) -> String {
    format!("echo $$ > '{}' && sleep 300", group.display())
}

/// The process group [`long_command`] wrote to `group`, once it has.
pub(crate) fn started_group(group: &Path) -> Pid {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(group)
            && let Ok(id) = text.trim().parse()
        {
            return Pid::from_raw(id).unwrap();
        }
        assert!(Instant::now() < deadline, "the command never started");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Asserts that every process in `group` ends within a second.
pub(crate) fn assert_ends_within_a_second(group: Pid) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while test_kill_process_group(group).is_ok() {
        assert!(
            Instant::now() < deadline,
            "the command's process group {group:?} is still running"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
