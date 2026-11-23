//! A model endpoint a test owns: a loopback server that answers each chat
//! completion with the stream it is given, the configuration that points
//! a session at it, and a stream that asks for a long command.

use std::io::Write;
use std::path::Path;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::process::{Pid, test_kill_process_group};
use serde_json::json;

/// The fixture endpoint's key.
pub(crate) const KEY: &str = "fixture-key-0123456789";

/// Serves each chat completion of `streams` in turn on a loopback port and
/// hands back the requests it was sent, headers and body.
pub(crate) fn serve<S: AsRef<str> + Send + 'static>(
    streams: Vec<S>,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for stream in streams {
            let (connection, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(connection);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            request.push_str(&String::from_utf8(body).unwrap());
            let mut connection = reader.into_inner();
            write!(
                connection,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}",
                stream.as_ref()
            )
            .unwrap();
            requests.push(request);
        }
        requests
    });
    (port, server)
}

/// A `config.toml` whose model is the fixture endpoint's on `port`.
pub(crate) fn fixture_config(port: u16) -> String {
    format!(
        r#"model = "fixture/small"

[endpoints.fixture]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:{port}/v1"
key = {{ env = "OCLANK_TEST_KEY" }}
dialect = {{ usage_include = true }}

[[models]]
endpoint = "fixture"
model = "small"
name = "Small"
context = 8192
max_output = 1024
prices = {{ input = "1", output = "2" }}
images = false
tools = true
reasoning = "none"
"#
    )
}

/// A stream whose one call runs `command` in the shell.
pub(crate) fn shell_call(command: &str) -> String {
    let arguments = json!({ "command": command }).to_string();
    let call = json!({"choices": [{
        "index": 0,
        "delta": {"tool_calls": [{
            "index": 0,
            "id": "call-1",
            "type": "function",
            "function": {"name": "shell", "arguments": arguments},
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
#[cfg(unix)]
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
#[cfg(unix)]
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
