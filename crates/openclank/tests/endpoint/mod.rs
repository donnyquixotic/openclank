//! A model endpoint a test owns: a loopback server that answers each chat
//! completion with the stream it is given, the configuration that points
//! a session at it, and on Unix a stream that asks for a long command and
//! an MCP server that outlives its input.

use std::io::Write;

#[cfg(unix)]
pub(crate) mod command;
#[cfg(unix)]
pub(crate) use command::{assert_ends_within_a_second, long_command, shell_call, started_group};
#[cfg(unix)]
mod mcp;
#[cfg(unix)]
pub(crate) use mcp::stubborn_server;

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
key = {{ env = "OPENCLANK_TEST_KEY" }}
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
