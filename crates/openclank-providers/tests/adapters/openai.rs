//! The `openai_compatible` adapter against the offline fixture server: what
//! it sends, and what each kind of response comes to.

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Duration;

use super::fixture::{Fixture, Piece, Reply};
use openclank_core::provider::{
    Cache, Capabilities, ContentBlock, EndpointId, InvalidReason, Limits, Message, MessageRole,
    ModelId, ModelRef, ModelRequest, Provider, ProviderError, Reasoning, StopReason, StreamEvent,
    Tags, ToolChoice,
};
use openclank_core::record::{Seq, SessionId};
use openclank_core::redact::Redactor;
use openclank_providers::Proxy;
use openclank_providers::http::{Credential, EndpointError};
use openclank_providers::openai::{Dialect, Endpoint, OpenAiCompatible};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// The endpoint's key, which the redactor holds.
const KEY: &str = "fixture-key-0123456789";

const OK_STREAM: &str = concat!(
    "data: {\"id\":\"r1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Héllo\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" thére\"},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}\n\n",
    "data: [DONE]\n\n",
);

fn capabilities() -> Capabilities {
    Capabilities {
        tools: true,
        images: false,
        reasoning: Reasoning::None,
        cache: Cache::Automatic,
        max_context: 32_000,
        max_output: 4_096,
    }
}

fn adapter_for(base_url: String) -> Result<OpenAiCompatible, EndpointError> {
    adapter_through(base_url, Proxy::default())
}

fn adapter_through(base_url: String, proxy: Proxy) -> Result<OpenAiCompatible, EndpointError> {
    let mut redactor = Redactor::new();
    redactor.add_key(KEY).unwrap();
    OpenAiCompatible::new(
        Endpoint {
            id: "fixture".parse::<EndpointId>().unwrap(),
            base_url,
            credential: Some(Credential::new(KEY.to_owned())),
            dialect: Dialect {
                usage_include: true,
                ..Dialect::default()
            },
        },
        capabilities(),
        Arc::new(redactor),
        proxy,
    )
}

/// The proxy the variables `set` name.
fn proxy(set: &[(&str, String)]) -> Proxy {
    Proxy::from_variables(|name| {
        set.iter()
            .find(|(variable, _)| *variable == name)
            .map(|(_, value)| value.into())
    })
    .unwrap()
}

fn adapter(fixture: &Fixture) -> OpenAiCompatible {
    adapter_for(fixture.base_url()).unwrap()
}

fn request(text: &str, idle: Duration) -> ModelRequest {
    ModelRequest {
        model: ModelRef {
            endpoint: "fixture".parse::<EndpointId>().unwrap(),
            model: "fixture-model".parse::<ModelId>().unwrap(),
        },
        system: Vec::new(),
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        effort: None,
        limits: Limits {
            max_output_tokens: 256,
            idle_timeout: idle,
        },
        tags: Tags {
            session: SessionId::generate(),
            op: Seq(1),
            attempt: 1,
        },
    }
}

type Item = Result<StreamEvent, ProviderError>;

/// Everything the adapter yields for `request`, cancelling once `cancel_after`
/// items have arrived.
fn run(
    adapter: &OpenAiCompatible,
    request: ModelRequest,
    cancel_after: Option<usize>,
) -> Vec<Item> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cancel = CancellationToken::new();
    runtime.block_on(async {
        let mut stream = adapter.stream(request, cancel.clone());
        let mut items = Vec::new();
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            items.push(item);
            if cancel_after == Some(items.len()) {
                cancel.cancel();
            }
        }
        items
    })
}

fn last_error(items: &[Item]) -> &ProviderError {
    match items.last() {
        Some(Err(error)) => error,
        other => panic!("expected a failure last, got {other:?}"),
    }
}

fn texts(items: &[Item]) -> String {
    items
        .iter()
        .filter_map(|item| match item {
            Ok(StreamEvent::TextDelta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_ordinary_stream_is_sent_once_and_decoded() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(5)),
        None,
    );
    assert_eq!(texts(&items), "Héllo thére");
    assert!(items.iter().all(Result::is_ok), "{items:?}");
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done))));
    assert!(items.contains(&Ok(StreamEvent::Stop(StopReason::End))));

    let [received] = &fixture.received()[..] else {
        panic!("expected one request");
    };
    assert!(
        received
            .head
            .starts_with("POST /v1/chat/completions HTTP/1.1\r\n")
    );
    let lines: Vec<String> = received.head.lines().map(str::to_ascii_lowercase).collect();
    assert!(lines.contains(&format!(
        "authorization: bearer {}",
        KEY.to_ascii_lowercase()
    )));
    let body: Value = serde_json::from_slice(&received.body).unwrap();
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert!(!String::from_utf8_lossy(&received.body).contains(KEY));
}

#[test]
fn a_set_proxy_carries_the_request() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    let through = proxy(&[("HTTPS_PROXY", format!("http://{}", fixture.address))]);
    let adapter = adapter_through("http://api.example.invalid/v1".to_owned(), through).unwrap();
    let items = run(&adapter, request("Hi.", Duration::from_secs(5)), None);
    assert_eq!(texts(&items), "Héllo thére");
    let [received] = &fixture.received()[..] else {
        panic!("expected one request");
    };
    assert!(
        received
            .head
            .starts_with("POST http://api.example.invalid/v1/chat/completions HTTP/1.1\r\n"),
        "{}",
        received.head
    );
}

#[test]
fn a_host_no_proxy_lists_is_reached_directly() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    // Nothing listens at the proxy, so only a direct request succeeds.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let unused = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let bypassing = proxy(&[
        ("http_proxy", unused),
        ("NO_PROXY", "example.org localhost,127.0.0.1".to_owned()),
    ]);
    let adapter = adapter_through(fixture.base_url(), bypassing).unwrap();
    let items = run(&adapter, request("Hi.", Duration::from_secs(5)), None);
    assert_eq!(texts(&items), "Héllo thére");
    assert_eq!(fixture.received().len(), 1);
}

#[test]
fn no_proxy_star_reaches_a_server_named_by_its_address_directly() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let unused = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let bypassing = proxy(&[("HTTPS_PROXY", unused), ("NO_PROXY", "*".to_owned())]);
    let adapter = adapter_through(fixture.base_url(), bypassing).unwrap();
    let items = run(&adapter, request("Hi.", Duration::from_secs(5)), None);
    assert_eq!(texts(&items), "Héllo thére");
}

#[test]
fn frames_and_characters_split_across_reads_decode_the_same() {
    let bytes = OK_STREAM.as_bytes();
    // Inside the first `é`, between two frames, and inside the second `é`.
    let first = OK_STREAM.find('é').unwrap() + 1;
    let second = OK_STREAM.rfind('é').unwrap() + 1;
    assert!(!OK_STREAM.is_char_boundary(first) && !OK_STREAM.is_char_boundary(second));
    let cuts = [7, first, 90, second, 160];
    let pieces = cuts
        .windows(2)
        .map(|cut| Piece::Bytes(bytes[cut[0]..cut[1]].to_vec()))
        .flat_map(|piece| [piece, Piece::Pause(Duration::from_millis(20))]);
    let mut body = vec![Piece::Bytes(bytes[..7].to_vec())];
    body.extend(pieces);
    body.push(Piece::Bytes(bytes[160..].to_vec()));
    let fixture = Fixture::serve(Reply::stream_pieces(body));
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(5)),
        None,
    );
    assert_eq!(texts(&items), "Héllo thére");
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done))));
}

#[test]
fn a_status_is_reported_with_its_wait_and_an_excerpt() {
    let fixture = Fixture::serve(Reply {
        status: 429,
        headers: vec![("retry-after", "7".to_owned())],
        body: vec![Piece::Bytes(b"{\"error\":\"slow down\"}".to_vec())],
    });
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(5)),
        None,
    );
    let [
        Err(ProviderError::Status {
            code,
            retry_after,
            body_excerpt,
            ..
        }),
    ] = &items[..]
    else {
        panic!("expected one status failure, got {items:?}");
    };
    assert_eq!(*code, 429);
    assert_eq!(*retry_after, Some(Duration::from_secs(7)));
    assert!(body_excerpt.contains("slow down"));
}

#[test]
fn the_wait_an_endpoint_asks_for_is_the_wait_before_the_next_attempt() {
    for (name, value, delay) in [
        ("retry-after-ms", "1500", Some(Duration::from_millis(1500))),
        ("retry-after-ms", "30001", None),
        ("x-should-retry", "false", None),
        // Long past, so the engine's own backoff stands.
        (
            "retry-after",
            "Sun, 06 Nov 1994 08:49:37 GMT",
            Some(Duration::from_secs(1)),
        ),
    ] {
        let fixture = Fixture::serve(Reply {
            status: 429,
            headers: vec![(name, value.to_owned())],
            body: Vec::new(),
        });
        let items = run(
            &adapter(&fixture),
            request("Hi.", Duration::from_secs(5)),
            None,
        );
        let error = last_error(&items);
        assert!(error.retryable(false));
        assert_eq!(error.retry_delay(2, 0.0), delay, "{name}: {value}");
    }
}

/// The excerpt of a 401 whose body is sent as `pieces`, read with an idle
/// limit of `idle`.
fn excerpt_of(pieces: Vec<Piece>, idle: Duration) -> String {
    let fixture = Fixture::serve(Reply {
        status: 401,
        headers: Vec::new(),
        body: pieces,
    });
    let items = run(&adapter(&fixture), request("Hi.", idle), None);
    let [Err(ProviderError::Status { body_excerpt, .. })] = &items[..] else {
        panic!("expected one status failure, got {items:?}");
    };
    body_excerpt.clone()
}

fn whole(body: String) -> String {
    excerpt_of(
        vec![Piece::Bytes(body.into_bytes())],
        Duration::from_secs(5),
    )
}

const NOT_READ_WHOLE: &str = "[excerpt withheld: the body was not read whole]";

#[test]
fn an_excerpt_is_redacted_before_it_is_cut() {
    // The key starts six bytes before the 4 KiB cut, so the cut alone would
    // keep a part of it that redaction no longer recognizes.
    let pad = ".".repeat(4090);
    assert_eq!(
        whole(format!("{pad}{KEY} is not a valid key")),
        format!("{pad}[REDAC")
    );
    assert_eq!(
        whole(format!("{} then more", ".".repeat(5000))),
        ".".repeat(4096)
    );
    let short = format!("bad key {}", "!".repeat(10));
    assert_eq!(whole(short.clone()), short);
    assert_eq!(whole(".".repeat(64 * 1024 + 1)), NOT_READ_WHOLE);
}

#[test]
fn a_body_that_stops_inside_a_key_gives_no_excerpt() {
    let stalled = vec![
        Piece::Bytes(format!("invalid key {}", &KEY[..7]).into_bytes()),
        Piece::Hold,
    ];
    assert_eq!(
        excerpt_of(stalled, Duration::from_millis(300)),
        NOT_READ_WHOLE
    );
}

#[test]
fn a_redirect_is_a_status_and_never_followed() {
    let fixture = Fixture::serve(Reply {
        status: 302,
        headers: vec![("location", "http://127.0.0.1:9/elsewhere".to_owned())],
        body: Vec::new(),
    });
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(5)),
        None,
    );
    assert!(matches!(
        last_error(&items),
        ProviderError::Status { code: 302, .. }
    ));
    assert_eq!(fixture.connections(), 1);
}

#[test]
fn a_refused_connection_proves_nothing_was_sent() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    let adapter = adapter_for(format!("http://{address}/v1")).unwrap();
    let items = run(&adapter, request("Hi.", Duration::from_secs(5)), None);
    assert_eq!(
        last_error(&items),
        &ProviderError::Unreachable {
            address: address.to_string(),
            cause: "nothing is listening there; start the server, or pick another model".to_owned()
        }
    );
    assert_eq!(
        last_error(&items).to_string(),
        format!(
            "couldn't connect to {address}: nothing is listening there; start the server, or pick another model"
        )
    );
}

#[test]
fn a_base_url_that_is_not_http_or_https_is_refused() {
    assert!(matches!(
        adapter_for("ftp://files.example/v1".to_owned()),
        Err(EndpointError::Scheme(scheme)) if scheme == "ftp"
    ));
}

#[test]
fn a_key_in_a_request_is_sent_as_the_marker() {
    let fixture = Fixture::serve(Reply::stream(OK_STREAM));
    let items = run(
        &adapter(&fixture),
        request(&format!("say {KEY}"), Duration::from_secs(5)),
        None,
    );
    assert!(items.iter().all(Result::is_ok), "{items:?}");
    let [received] = &fixture.received()[..] else {
        panic!("expected one request");
    };
    let body: Value = serde_json::from_slice(&received.body).unwrap();
    assert_eq!(body["messages"][0]["content"], "say [REDACTED:credential]");
}

#[test]
fn a_silent_response_times_out_after_its_idle_limit() {
    let first = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Good\"}}]}\n\n";
    let fixture = Fixture::serve(Reply::stream_pieces(vec![
        Piece::Bytes(first.as_bytes().to_vec()),
        Piece::Hold,
    ]));
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_millis(300)),
        None,
    );
    assert_eq!(texts(&items), "Good");
    assert!(matches!(
        last_error(&items),
        ProviderError::Transport { .. }
    ));
}

#[test]
fn a_cancel_mid_stream_ends_it_as_cancelled() {
    let first = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Good\"}}]}\n\n";
    let fixture = Fixture::serve(Reply::stream_pieces(vec![
        Piece::Bytes(first.as_bytes().to_vec()),
        Piece::Hold,
    ]));
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(30)),
        Some(2),
    );
    assert!(matches!(
        last_error(&items),
        ProviderError::Cancelled { .. }
    ));
}

#[test]
fn a_broken_or_short_stream_is_an_invalid_delivery() {
    let short = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Good\"}}]}\n\n";
    let in_stream_error = "data: {\"error\":{\"message\":\"overloaded\"}}\n\n";
    for (body, reason) in [
        (short, InvalidReason::EofBeforeDone),
        (in_stream_error, InvalidReason::Protocol),
    ] {
        let fixture = Fixture::serve(Reply::stream(body));
        let items = run(
            &adapter(&fixture),
            request("Hi.", Duration::from_secs(5)),
            None,
        );
        assert!(
            matches!(last_error(&items), ProviderError::InvalidDelivery { reason: got, .. } if *got == reason),
            "{items:?}"
        );
    }
}

#[test]
fn reading_stops_at_done_whatever_follows() {
    let fixture = Fixture::serve(Reply::stream_pieces(vec![
        Piece::Bytes(OK_STREAM.as_bytes().to_vec()),
        Piece::Hold,
    ]));
    let started = std::time::Instant::now();
    let items = run(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(30)),
        None,
    );
    assert!(matches!(items.last(), Some(Ok(StreamEvent::Done))));
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// Runs `request`, cancelling after `delay` from a task of its own.
fn run_cancelled_after(
    adapter: &OpenAiCompatible,
    request: ModelRequest,
    delay: Duration,
) -> Vec<Item> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cancel = CancellationToken::new();
    runtime.block_on(async {
        let timer = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            timer.cancel();
        });
        let mut stream = adapter.stream(request, cancel.clone());
        let mut items = Vec::new();
        while let Some(item) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            items.push(item);
        }
        items
    })
}

#[test]
fn a_cancel_while_an_error_body_streams_is_a_cancel() {
    let fixture = Fixture::serve(Reply {
        status: 503,
        headers: Vec::new(),
        body: vec![Piece::Bytes(b"overloaded".to_vec()), Piece::Hold],
    });
    let items = run_cancelled_after(
        &adapter(&fixture),
        request("Hi.", Duration::from_secs(30)),
        Duration::from_millis(300),
    );
    assert!(
        matches!(last_error(&items), ProviderError::Cancelled { .. }),
        "{items:?}"
    );
}

#[test]
fn nothing_after_done_is_a_failure_however_the_reads_fall() {
    let mut bytes = OK_STREAM.as_bytes().to_vec();
    bytes.extend_from_slice(b"data: \xff\n\n");
    let at = OK_STREAM.len();
    for body in [
        vec![Piece::Bytes(bytes.clone())],
        vec![
            Piece::Bytes(bytes[..at].to_vec()),
            Piece::Pause(Duration::from_millis(30)),
            Piece::Bytes(bytes[at..].to_vec()),
        ],
    ] {
        let fixture = Fixture::serve(Reply::stream_pieces(body));
        let items = run(
            &adapter(&fixture),
            request("Hi.", Duration::from_secs(5)),
            None,
        );
        assert!(
            matches!(items.last(), Some(Ok(StreamEvent::Done))),
            "{items:?}"
        );
    }
}

#[test]
fn a_servers_models_are_its_listing_and_none_when_it_cannot_list_them() {
    let served = |reply: Reply, key: Option<&str>| {
        let fixture = Fixture::serve(reply);
        let credential = key.map(|key| Credential::new(key.to_owned()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let names = runtime.block_on(openclank_providers::openai::served(
            &fixture.base_url(),
            credential.as_ref(),
            &Proxy::default(),
        ));
        (names, fixture.received())
    };
    let json = |status: u16, body: &str| Reply {
        status,
        headers: vec![("content-type", "application/json".to_owned())],
        body: vec![Piece::Bytes(body.as_bytes().to_vec())],
    };
    let (names, received) = served(
        json(
            200,
            r#"{"object":"list","data":[{"id":"qwen3-coder"},{"id":"gemma-4"}]}"#,
        ),
        Some(KEY),
    );
    assert_eq!(names.unwrap(), ["qwen3-coder", "gemma-4"]);
    assert!(
        received[0].head.starts_with("GET /v1/models "),
        "{}",
        received[0].head
    );
    assert!(received[0].head.to_ascii_lowercase().contains(&format!(
        "authorization: bearer {}",
        KEY.to_ascii_lowercase()
    )));
    assert_eq!(
        served(json(200, r#"{"data":[]}"#), None).0,
        Some(Vec::new())
    );
    assert_eq!(served(json(404, "Not found"), None).0, None);
    assert_eq!(served(json(200, "<html>"), None).0, None);
}
