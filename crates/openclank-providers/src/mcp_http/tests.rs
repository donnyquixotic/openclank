use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::*;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A server on loopback that answers one request with `response`, and
/// gives back the request as it arrived.
async fn serve(response: &'static str) -> (Url, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "http://{}/mcp?project_ref=abc",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let read = stream.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map_or(0, |length| length.parse::<usize>().unwrap());
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.ok();
        String::from_utf8(request).unwrap()
    });
    (url, served)
}

fn client(url: Url, headers: &[(&str, &str)]) -> McpHttp {
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    McpHttp::new(url, &headers, &Proxy::default()).unwrap()
}

fn call() -> Value {
    json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} })
}

#[test]
fn a_json_answer_is_read_with_the_session_and_every_header_is_sent_to_the_address() {
    runtime().block_on(async {
        let (url, served) = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nmcp-session-id: s-1\r\ncontent-length: 41\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"a\":1}}",
        )
        .await;
        let client = client(
            url,
            &[
                ("Authorization", "Basic dXNlcjp0b2tlbg=="),
                ("X-Gitlab-Enabled-Mcp-Server-Toolsets", "issues"),
            ],
        );
        let reply = client
            .post(&call(), &[("mcp-method", "tools/list")])
            .await
            .unwrap();
        assert_eq!(reply.message.unwrap()["result"]["a"], 1);
        assert_eq!(reply.session.as_deref(), Some("s-1"));
        let request = served.await.unwrap();
        assert!(request.starts_with("POST /mcp?project_ref=abc HTTP/1.1"), "{request}");
        for header in [
            "authorization: Basic dXNlcjp0b2tlbg==",
            "x-gitlab-enabled-mcp-server-toolsets: issues",
            "mcp-method: tools/list",
            "accept: application/json, text/event-stream",
        ] {
            assert!(request.contains(header), "{header}: {request}");
        }
    });
}

#[test]
fn an_event_stream_is_read_past_the_servers_own_messages_to_the_answer() {
    runtime().block_on(async {
        let (url, _served) = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"tools\":[]}}\n\n",
        )
        .await;
        let reply = client(url, &[]).post(&call(), &[]).await.unwrap();
        assert_eq!(reply.message.unwrap()["result"]["tools"], json!([]));
    });
}

#[test]
fn a_refused_token_names_the_way_through_mcp_remote() {
    runtime().block_on(async {
        let (url, _served) = serve(
            "HTTP/1.1 401 Unauthorized\r\nwww-authenticate: Bearer\r\ncontent-length: 0\r\n\r\n",
        )
        .await;
        let error = client(url, &[]).post(&call(), &[]).await.err().unwrap();
        assert!(matches!(error, McpHttpError::Unauthorized));
        assert!(
            error.to_string().contains("npx -y mcp-remote <url>"),
            "{error}"
        );
    });
}

#[test]
fn a_server_nothing_answers_at_is_named_by_its_address_and_the_cause() {
    runtime().block_on(async {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        let url = format!("http://{address}/mcp?token=secret")
            .parse()
            .unwrap();
        let error = client(url, &[]).post(&call(), &[]).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            format!("couldn't connect to {address}: connection refused")
        );
    });
}

#[test]
fn a_redirect_is_not_followed() {
    runtime().block_on(async {
        let (url, _served) = serve(
            "HTTP/1.1 307 Temporary Redirect\r\nlocation: https://elsewhere.example/mcp\r\ncontent-length: 0\r\n\r\n",
        )
        .await;
        let error = client(url, &[]).post(&call(), &[]).await.err().unwrap();
        assert!(matches!(error, McpHttpError::Redirected), "{error}");
    });
}

#[test]
fn a_notification_is_accepted_without_an_answer() {
    runtime().block_on(async {
        let (url, _served) = serve("HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\n\r\n").await;
        let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let reply = client(url, &[]).post(&notification, &[]).await.unwrap();
        assert!(reply.message.is_none());
    });
}

#[test]
fn a_header_that_cant_be_sent_is_named() {
    let headers = [("Bad Name".to_owned(), "x".to_owned())];
    let url = Url::parse("https://mcp.example/mcp").unwrap();
    let error = McpHttp::new(url, &headers, &Proxy::default())
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "the header `Bad Name` can't be sent");
}
