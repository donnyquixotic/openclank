use std::cell::Cell;
use std::future::{poll_fn, ready};
use std::task::Poll;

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

#[test]
fn a_ready_operation_past_its_limit_times_out() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        let passed = Instant::now() - Duration::from_millis(1);
        let raced = race(ready(7), &cancel, passed).await;
        assert!(matches!(raced, Raced::TimedOut));
        let ahead = Instant::now() + Duration::from_secs(5);
        let raced = race(ready(7), &cancel, ahead).await;
        assert!(matches!(raced, Raced::Done(7)));
        cancel.cancel();
        let raced = race(ready(7), &cancel, ahead).await;
        assert!(matches!(raced, Raced::Cancelled));
    });
}

#[test]
fn an_expired_limit_does_not_poll_a_ready_operation() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        let polled = Cell::new(false);
        let operation = poll_fn(|_| {
            polled.set(true);
            Poll::Ready(7)
        });
        let raced = race(operation, &cancel, Instant::now()).await;
        assert!(matches!(raced, Raced::TimedOut));
        assert!(!polled.get());
    });
}

#[test]
fn cancellation_precedes_an_expired_limit() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let raced = race(ready(7), &cancel, Instant::now()).await;
        assert!(matches!(raced, Raced::Cancelled));
    });
}

#[test]
fn a_target_is_any_http_or_https_url_with_a_host() {
    let target = Target::new("https://api.example/v1/", "chat/completions").unwrap();
    assert_eq!(
        target.url.as_str(),
        "https://api.example/v1/chat/completions"
    );
    assert!(Target::new("http://127.0.0.1:8080/v1", "p").is_ok());
    assert!(matches!(
        Target::new("ftp://files.example", "p"),
        Err(EndpointError::Scheme(scheme)) if scheme == "ftp"
    ));
    assert!(matches!(
        Target::new("not a url", "p"),
        Err(EndpointError::Url(_))
    ));
}

#[test]
fn only_this_computers_own_addresses_are_loopback() {
    let parsed = |url: &str| Url::parse(url).unwrap();
    for url in [
        "http://127.0.0.1:11434/v1",
        "http://127.1.2.3",
        "http://LocalHost:8080",
        "http://[::1]:8080/v1",
    ] {
        assert!(loopback(&parsed(url)), "{url}");
    }
    for url in [
        "https://api.example/v1",
        "http://192.168.1.20:11434",
        "http://0.0.0.0:8080",
        "http://[::2]",
        "http://localhost.example",
    ] {
        assert!(!loopback(&parsed(url)), "{url}");
    }
}

const DEADLINE: Duration = Duration::from_secs(5);

/// A server on loopback that answers one request with `status` and no
/// body, and gives back the request's head as it arrived.
async fn answering(status: &'static str) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut buffer = [0; 4096];
        while !head.ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "the request ended early");
            head.extend_from_slice(&buffer[..read]);
        }
        let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n");
        stream.write_all(answer.as_bytes()).await.unwrap();
        String::from_utf8(head).unwrap()
    });
    (address, served)
}

/// The head of the request `served` took.
async fn asked(served: JoinHandle<String>) -> String {
    tokio::time::timeout(DEADLINE, served)
        .await
        .expect("the endpoint was asked")
        .unwrap()
}

#[test]
fn a_refusal_on_loopback_says_nothing_is_listening_at_the_address() {
    runtime().block_on(async {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap().to_string();
        drop(closed);
        let base_url = format!("http://{address}/secret-path/v1");
        let error = reach(
            Protocol::OpenAiCompatible,
            &base_url,
            &Proxy::default(),
            DEADLINE,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("nothing is listening at {address}; start the server there")
        );
    });
}

#[test]
fn any_answer_is_reachable_and_the_request_carries_no_key() {
    runtime().block_on(async {
        let (address, served) = answering("401 Unauthorized").await;
        let base_url = format!("http://user:secret-0123456789@{address}/v1");
        reach(
            Protocol::OpenAiCompatible,
            &base_url,
            &Proxy::default(),
            DEADLINE,
        )
        .await
        .unwrap();
        let head = asked(served).await.to_ascii_lowercase();
        assert!(head.starts_with("get /v1/models "), "{head}");
        for header in ["authorization", "x-api-key", "api-key", "cookie"] {
            assert!(!head.contains(&format!("\n{header}:")), "{head}");
        }
        assert!(!head.contains("secret-0123456789"), "{head}");
    });
}

#[test]
fn an_anthropic_endpoint_is_asked_for_its_models_under_v1() {
    runtime().block_on(async {
        let (address, served) = answering("404 Not Found").await;
        let base_url = format!("http://{address}");
        reach(
            Protocol::AnthropicMessages,
            &base_url,
            &Proxy::default(),
            DEADLINE,
        )
        .await
        .unwrap();
        let head = asked(served).await;
        assert!(head.starts_with("GET /v1/models "), "{head}");
    });
}

#[test]
fn a_server_that_never_answers_fails_inside_the_deadline() {
    runtime().block_on(async {
        // The connection is accepted from the backlog and then left alone.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let deadline = Duration::from_millis(200);
        let (base_url, proxy) = (format!("http://{address}/v1"), Proxy::default());
        let asked = reach(Protocol::OpenAiCompatible, &base_url, &proxy, deadline);
        let error = tokio::time::timeout(deadline * 5, asked)
            .await
            .expect("the deadline holds")
            .unwrap_err();
        assert!(
            matches!(&error, Unreached::NoAnswer(named, _) if *named == address),
            "{error:?}"
        );
        drop(listener);
    });
}

#[test]
fn a_server_that_hangs_up_without_answering_gave_no_answer() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let hung_up = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
        let error = reach(
            Protocol::OpenAiCompatible,
            &format!("http://{address}/v1"),
            &Proxy::default(),
            DEADLINE,
        )
        .await
        .unwrap_err();
        hung_up.await.unwrap();
        assert!(
            matches!(&error, Unreached::BrokenOff(named, _) if *named == address),
            "{error:?}"
        );
    });
}

#[test]
fn a_refusal_by_a_proxy_for_another_host_is_not_called_nothing_listening() {
    runtime().block_on(async {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let proxy =
            Proxy::from_variables(|name| (name == "http_proxy").then(|| proxy_url.clone().into()))
                .unwrap();
        let error = reach(
            Protocol::OpenAiCompatible,
            "http://endpoint.invalid/v1",
            &proxy,
            DEADLINE,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error,
            Unreached::Unreachable(
                "endpoint.invalid:80".to_owned(),
                "connection refused".to_owned()
            )
        );
    });
}
