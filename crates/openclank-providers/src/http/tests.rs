use std::cell::Cell;
use std::future::{poll_fn, ready};
use std::task::Poll;

use super::*;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_ready_operation_past_its_deadline_times_out() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        let passed = Instant::now() - Duration::from_millis(1);
        let raced = race(ready(7), &cancel, Duration::from_secs(5), passed).await;
        assert!(matches!(raced, Raced::TimedOut));
        let ahead = Instant::now() + Duration::from_secs(5);
        let raced = race(ready(7), &cancel, Duration::from_secs(5), ahead).await;
        assert!(matches!(raced, Raced::Done(7)));
        cancel.cancel();
        let raced = race(ready(7), &cancel, Duration::from_secs(5), ahead).await;
        assert!(matches!(raced, Raced::Cancelled));
    });
}

#[test]
fn expired_provider_limits_do_not_poll_ready_operations() {
    runtime().block_on(async {
        for (idle, total) in [
            (Duration::ZERO, Duration::from_secs(5)),
            (Duration::from_secs(5), Duration::ZERO),
        ] {
            let cancel = CancellationToken::new();
            let polled = Cell::new(false);
            let operation = poll_fn(|_| {
                polled.set(true);
                Poll::Ready(7)
            });
            let raced = race(operation, &cancel, idle, Instant::now() + total).await;
            assert!(matches!(raced, Raced::TimedOut));
            assert!(!polled.get());
        }
    });
}

#[test]
fn cancellation_precedes_an_expired_provider_limit() {
    runtime().block_on(async {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let raced = race(ready(7), &cancel, Duration::ZERO, Instant::now()).await;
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
