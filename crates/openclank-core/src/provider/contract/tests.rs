use super::*;

fn status(code: u16, retry_after: Option<Duration>) -> ProviderError {
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    }
}

#[test]
fn retries_follow_the_table_and_never_after_accepted_content() {
    assert!(unreachable().retryable(false));
    for code in [408, 429, 500, 502, 503, 504, 529] {
        assert!(status(code, None).retryable(false), "{code}");
        assert!(!status(code, None).retryable(true), "{code} after content");
    }
    for code in [400, 401, 403, 404, 422, 501] {
        assert!(!status(code, None).retryable(false), "{code}");
    }
    let transport = ProviderError::Transport {
        reason: "timeout".to_owned(),
        usage: UsageSeen::default(),
    };
    assert!(transport.retryable(false));
    assert!(!transport.retryable(true));
    let never = [
        ProviderError::InvalidDelivery {
            reason: InvalidReason::Protocol,
            usage: UsageSeen::default(),
        },
        ProviderError::Cancelled {
            usage: UsageSeen::default(),
        },
    ];
    for error in never {
        assert!(!error.retryable(false), "{error:?}");
    }
}

#[test]
fn backoff_doubles_with_thirty_percent_jitter_and_stops_after_three_attempts() {
    let error = status(503, None);
    assert_eq!(error.retry_delay(2, 0.0), Some(Duration::from_secs(1)));
    assert_eq!(error.retry_delay(3, 0.0), Some(Duration::from_secs(2)));
    assert_eq!(error.retry_delay(3, 1.0), Some(Duration::from_millis(2600)));
    assert_eq!(
        error.retry_delay(3, -1.0),
        Some(Duration::from_millis(1400))
    );
    assert_eq!(
        error.retry_delay(2, 9.0),
        Some(Duration::from_millis(1300)),
        "clamped"
    );
    assert_eq!(error.retry_delay(4, 0.0), None);
    assert_eq!(error.retry_delay(1, 0.0), None);
}

#[test]
fn a_failure_in_brief_names_its_cause_without_the_endpoints_words() {
    let unavailable = |code| ProviderError::Status {
        code,
        retry_after: None,
        body_excerpt: "said by the endpoint".to_owned(),
        usage: UsageSeen::default(),
    };
    for (code, brief) in [
        (408, "the endpoint timed out (408)"),
        (429, "the endpoint is busy (429)"),
        (500, "the endpoint had an error (500)"),
        (502, "the endpoint had an error (502)"),
        (503, "the endpoint had an error (503)"),
        (504, "the endpoint had an error (504)"),
        (529, "the endpoint is busy (529)"),
    ] {
        assert_eq!(unavailable(code).in_brief(), brief);
    }
    assert_eq!(unreachable().in_brief(), "couldn't connect");
    let silent = ProviderError::Transport {
        reason: "no response in time".to_owned(),
        usage: UsageSeen::default(),
    };
    assert_eq!(silent.in_brief(), "no response in time");
}

#[test]
fn a_retry_after_is_honored_up_to_thirty_seconds_and_otherwise_final() {
    let asked = |secs| status(429, Some(Duration::from_secs(secs)));
    assert_eq!(asked(7).retry_delay(2, 1.0), Some(Duration::from_secs(7)));
    assert_eq!(asked(30).retry_delay(2, 0.0), Some(Duration::from_secs(30)));
    assert_eq!(asked(31).retry_delay(2, 0.0), None);
}

fn unreachable() -> ProviderError {
    ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    }
}

/// One failure of every variant.
fn every_failure() -> Vec<ProviderError> {
    let usage = UsageSeen::default();
    let mut failures = vec![unreachable()];
    failures.push(ProviderError::Unsupported {
        capability: "images".to_owned(),
    });
    failures
        .extend([408, 429, 500, 502, 503, 504, 529, 400, 401, 404].map(|code| status(code, None)));
    failures.push(ProviderError::Transport {
        reason: "reset".to_owned(),
        usage,
    });
    failures.extend(
        [
            InvalidReason::Protocol,
            InvalidReason::Oversized,
            InvalidReason::EofBeforeDone,
        ]
        .map(|reason| ProviderError::InvalidDelivery { reason, usage }),
    );
    failures.push(ProviderError::Cancelled { usage });
    failures
}

/// Whether the retry table allows another attempt.
fn table_allows(error: &ProviderError, accepted: bool) -> bool {
    match error {
        ProviderError::Unreachable { .. } => true,
        ProviderError::Status { code, .. } => {
            !accepted && [408, 429, 500, 502, 503, 504, 529].contains(code)
        }
        ProviderError::Transport { .. } => !accepted,
        ProviderError::Unsupported { .. }
        | ProviderError::InvalidDelivery { .. }
        | ProviderError::Cancelled { .. } => false,
    }
}

#[test]
fn the_whole_retry_table_over_every_failure_acceptance_and_attempt() {
    for error in every_failure() {
        for accepted in [false, true] {
            let allowed = table_allows(&error, accepted);
            assert_eq!(
                error.retryable(accepted),
                allowed,
                "{error:?} accepted {accepted}"
            );
            for next in 0..=5 {
                let retried = error.retryable(accepted) && error.retry_delay(next, 0.0).is_some();
                let expected = allowed && (2..=MAX_ATTEMPTS).contains(&next);
                assert_eq!(
                    retried, expected,
                    "{error:?} accepted {accepted} attempt {next}"
                );
            }
        }
    }
}

#[test]
fn a_refused_request_says_what_the_endpoint_said() {
    let said = |excerpt: &str| {
        ProviderError::Status {
            code: 400,
            retry_after: None,
            body_excerpt: excerpt.to_owned(),
            usage: UsageSeen::default(),
        }
        .to_string()
    };
    assert_eq!(
        said(r#"{"error":{"message":"model not found"}}"#),
        r#"the endpoint answered 400: {"error":{"message":"model not found"}}"#
    );
    assert_eq!(said(" \n"), "the endpoint answered 400");
    let long = said(&"é".repeat(400));
    assert_eq!(
        long,
        format!("the endpoint answered 400: {}…", "é".repeat(300))
    );
}
