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
            let log = Arc::clone(&log);
            // One thread a request, so one left unanswered holds up no other.
            thread::spawn(move || {
                let request = read_request(&mut stream);
                log.lock().unwrap().push(request.clone());
                stream.write_all(answer(&request).as_bytes()).ok();
            });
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

/// The earlier protocol at 2025-06-18: no discovery, a session from the
/// handshake, the tools listed as an event stream.
fn earlier(request: &str) -> String {
    answer_at("2025-06-18", request)
}

/// As [`earlier`], with the handshake choosing `version`.
fn answer_at(version: &str, request: &str) -> String {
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
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":"{version}"}}}}"#),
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
        // The version the server chose, not the one asked for.
        "mcp-protocol-version: 2025-06-18",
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
        "SHORT" => Some("abc".to_owned()),
        "LONG" => Some("x".repeat(5000)),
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
    let servers: BTreeMap<String, McpServer> = [
        ("linear", server(Some("LINEAR_KEY"), &[])),
        // Atlassian's personal token is Basic, so the variable holds it whole.
        (
            "atlassian",
            server(None, &[("Authorization", "ATLASSIAN_BASIC")]),
        ),
        ("short", server(Some("SHORT"), &[])),
        ("long", server(Some("LONG"), &[])),
        ("unset", server(Some("UNSET"), &[])),
    ]
    .into_iter()
    .map(|(name, http)| {
        let server = McpServer {
            transport: Transport::Http(http),
            enabled_tools: None,
            folders: None,
        };
        (name.to_owned(), server)
    })
    .collect();
    let mut redactor = Redactor::new();
    super::super::register_tokens(&servers, read, &mut redactor);
    assert_eq!(
        redactor.redact("Bearer lin-key-123"),
        "Bearer [REDACTED:credential]"
    );
    let headers = |name: &str| {
        let Transport::Http(http) = &servers[name].transport else {
            unreachable!()
        };
        super::super::headers(http, read, &redactor)
    };
    let header = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
    assert_eq!(
        headers("linear").unwrap(),
        header("Authorization", "Bearer lin-key-123")
    );
    assert_eq!(
        headers("atlassian").unwrap(),
        header("Authorization", "Basic dXNlcjp0b2tlbg==")
    );
    assert_eq!(
        headers("short").unwrap_err().to_string(),
        "the value of `SHORT` is too short to keep out of the transcript"
    );
    assert_eq!(
        headers("long").unwrap_err().to_string(),
        "the value of `LONG` is too long to keep out of the transcript"
    );
    assert_eq!(
        headers("unset").unwrap_err().to_string(),
        "`UNSET` isn't set"
    );
}

#[test]
fn a_stop_or_the_calls_deadline_ends_a_request_and_tells_the_server() {
    let dir = Scratch::created("mcp-http");
    let (url, taken) = serve(|request| {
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
    let deadline = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(200),
    );
    let timed_out = servers.call("mcp__remote__echo", &serde_json::Map::new(), &deadline);
    assert!(
        matches!(timed_out, Err(McpError::Stopped(_))),
        "{timed_out:?}"
    );
    let told = Instant::now() + Duration::from_secs(5);
    let cancelled = || {
        taken
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.contains("notifications/cancelled"))
            .count()
    };
    while cancelled() < 2 {
        assert!(Instant::now() < told, "the server wasn't told");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_server_choosing_a_version_openclank_doesnt_speak_is_named() {
    let dir = Scratch::created("mcp-http");
    let (url, _) = serve(|request| answer_at("1999-01-01", request));
    let (servers, problems) = started(&dir, &[("remote", at(url))]);
    assert_eq!(names(&servers), Vec::<String>::new());
    assert!(
        problems[0].contains("the server speaks protocol version `1999-01-01`"),
        "{problems:?}"
    );
}

#[test]
fn a_failure_quoting_the_token_is_redacted_where_it_is_said_and_kept_for_mcp() {
    let dir = Scratch::created("mcp-http");
    let (url, _) = serve(|request| {
        let quoted = request
            .lines()
            .find_map(|line| line.strip_prefix("authorization: "))
            .unwrap_or_default()
            .to_owned();
        json(
            "200 OK",
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32600,"message":"rejected {quoted}"}}}}"#
            ),
            "",
        )
    });
    let token = "leak-token-0123456789";
    let mut server = at(url);
    if let Transport::Http(http) = &mut server.transport {
        http.http_headers
            .insert("Authorization".to_owned(), format!("Bearer {token}"));
    }
    let mut redactor = Redactor::new();
    redactor.add_key(token).unwrap();
    let servers = BTreeMap::from([("leaky".to_owned(), server)]);
    let (servers, problems) = start(
        &servers,
        &dir,
        &[],
        &Proxy::default(),
        &redactor,
        &CancellationToken::new(),
    );
    let said = format!("{problems:?} {:?}", servers.found());
    assert!(said.contains("rejected Bearer [REDACTED"), "{said}");
    assert!(!said.contains(token), "{said}");
}
