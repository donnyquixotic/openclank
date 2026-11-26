//! Servers at an address, played by a loopback server that answers as a
//! server on the earlier protocol does.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use url::Url;

use super::*;
use crate::config::HttpServer;

/// The requests the server took, as they arrived.
type Taken = Arc<Mutex<Vec<String>>>;

/// A loopback server answering every request as `answer` says, at an
/// address with a query.
fn serve(answer: fn(&str) -> String) -> (Url, Taken) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/mcp?project_ref=abc",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let taken = Taken::default();
    let log = Arc::clone(&taken);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = read_request(&mut stream);
            let reply = answer(&request);
            log.lock().unwrap().push(request);
            stream.write_all(reply.as_bytes()).ok();
        }
    });
    (url, taken)
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let read = stream.read(&mut buffer).unwrap();
        request.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&request);
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse::<usize>().unwrap());
            if read == 0 || request.len() >= end + 4 + length {
                return text.into_owned();
            }
        }
    }
}

fn json(status: &str, body: &str, extra: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The earlier protocol: no discovery, a session from the handshake, the
/// tools listed as an event stream.
fn earlier(request: &str) -> String {
    let method = request
        .lines()
        .find_map(|line| line.strip_prefix("mcp-method: "))
        .unwrap_or_default();
    let id = request
        .split("\"id\":")
        .nth(1)
        .and_then(|rest| rest.split([',', '}']).next())
        .unwrap_or("0");
    match method {
        "server/discover" => json(
            "200 OK",
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"no"}}}}"#),
            "",
        ),
        "initialize" => json(
            "200 OK",
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":"2025-11-25"}}}}"#
            ),
            "mcp-session-id: s-7\r\n",
        ),
        "tools/list" => {
            let body = format!(
                "data: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\n\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"echo\",\"inputSchema\":{{\"type\":\"object\"}}}}]}}}}\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
            )
        }
        "tools/call" => json(
            "200 OK",
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"called"}}]}}}}"#
            ),
            "",
        ),
        _ => "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned(),
    }
}

fn at(url: Url) -> McpServer {
    McpServer {
        transport: Transport::Http(HttpServer {
            url,
            bearer_token_env_var: None,
            http_headers: [(
                "X-Gitlab-Enabled-Mcp-Server-Toolsets".to_owned(),
                "issues".to_owned(),
            )]
            .into(),
            env_http_headers: BTreeMap::new(),
        }),
        enabled_tools: None,
        folders: None,
    }
}

#[test]
fn a_server_on_loopback_over_http_takes_the_handshake_and_its_session_and_answers_a_call() {
    let dir = Scratch::created("mcp-http");
    let (url, taken) = serve(earlier);
    let (servers, problems) = started(&dir, &[("remote", at(url))]);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(names(&servers), ["mcp__remote__echo"]);
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(10),
    );
    let called = servers
        .call("mcp__remote__echo", &serde_json::Map::new(), &stop)
        .unwrap();
    assert_eq!(called.text, "called");
    let taken = taken.lock().unwrap();
    let call = taken
        .iter()
        .find(|request| request.contains("mcp-method: tools/call"))
        .unwrap();
    for header in [
        "POST /mcp?project_ref=abc ",
        "mcp-session-id: s-7",
        "mcp-protocol-version: 2025-11-25",
        "mcp-name: echo",
        "x-gitlab-enabled-mcp-server-toolsets: issues",
    ] {
        assert!(call.contains(header), "{header}: {call}");
    }
    assert!(
        taken
            .iter()
            .any(|request| request.contains("notifications/initialized")),
        "{taken:?}"
    );
}

#[test]
fn a_refused_token_says_so_and_names_mcp_remote() {
    let dir = Scratch::created("mcp-http");
    let (url, _) = serve(|_| json("401 Unauthorized", "", "www-authenticate: Bearer\r\n"));
    let (servers, problems) = started(&dir, &[("remote", at(url))]);
    assert_eq!(names(&servers), Vec::<String>::new());
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("refused the token (HTTP 401)"),
        "{problems:?}"
    );
    assert!(
        problems[0].contains("npx -y mcp-remote <url>"),
        "{problems:?}"
    );
}

#[test]
fn the_token_goes_as_bearer_or_a_whole_header_comes_from_its_variable() {
    let read = |variable: &str| match variable {
        "LINEAR_KEY" => Some("lin-key-123".to_owned()),
        "ATLASSIAN_BASIC" => Some("Basic dXNlcjp0b2tlbg==".to_owned()),
        _ => None,
    };
    let server = |bearer: Option<&str>, from_variable: &[(&str, &str)]| HttpServer {
        url: Url::parse("https://mcp.example/mcp").unwrap(),
        bearer_token_env_var: bearer.map(str::to_owned),
        http_headers: BTreeMap::new(),
        env_http_headers: from_variable
            .iter()
            .map(|(header, variable)| ((*header).to_owned(), (*variable).to_owned()))
            .collect(),
    };
    let header = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
    assert_eq!(
        super::super::headers(&server(Some("LINEAR_KEY"), &[]), read).unwrap(),
        header("Authorization", "Bearer lin-key-123")
    );
    // Atlassian's personal token is Basic, so the variable holds it whole.
    assert_eq!(
        super::super::headers(&server(None, &[("Authorization", "ATLASSIAN_BASIC")]), read)
            .unwrap(),
        header("Authorization", "Basic dXNlcjp0b2tlbg==")
    );
    assert_eq!(
        super::super::headers(&server(Some("UNSET"), &[]), read).unwrap_err(),
        "`UNSET` isn't set"
    );
}

#[test]
fn a_stop_closes_a_request_the_server_hasnt_answered() {
    let dir = Scratch::created("mcp-http");
    let (url, _) = serve(|request| {
        if request.contains("mcp-method: tools/call") {
            thread::sleep(Duration::from_secs(30));
        }
        earlier(request)
    });
    let (servers, _) = started(&dir, &[("remote", at(url))]);
    let cancel = CancellationToken::new();
    let stop = Stop::new(cancel.clone(), Instant::now() + Duration::from_secs(60));
    let stopping = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let began = Instant::now();
    let called = servers.call("mcp__remote__echo", &serde_json::Map::new(), &stop);
    assert!(matches!(called, Err(McpError::Stopped(_))), "{called:?}");
    assert!(began.elapsed() < Duration::from_secs(5));
    stopping.join().unwrap();
}
