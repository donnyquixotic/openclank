use super::*;
use crate::provider::PendingUsage;

fn reported() -> UsageSeen {
    UsageSeen {
        final_usage: Some(PendingUsage {
            input: Some(10),
            output: Some(2),
            cache_read: None,
            cache_write: None,
        }),
        progress: None,
    }
}

fn progress_only() -> UsageSeen {
    UsageSeen {
        final_usage: None,
        progress: reported().final_usage,
    }
}

fn status(code: u16, retry_after: Option<Duration>) -> ProviderError {
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: String::new(),
        usage: UsageSeen::default(),
    }
}

#[test]
fn only_a_request_proven_unsent_releases_its_reservation() {
    let released = [
        ProviderError::Refused {
            reason: RefusedReason::RequestTooLarge,
        },
        ProviderError::Unsupported {
            capability: "images".to_owned(),
        },
    ];
    for error in released {
        assert_eq!(error.accounting(), Accounting::Released, "{error:?}");
        assert_eq!(error.usage(), UsageSeen::default());
    }
    let transmitted = |usage: UsageSeen| {
        [
            ProviderError::Status {
                code: 500,
                retry_after: None,
                body_excerpt: String::new(),
                usage,
            },
            ProviderError::Transport {
                reason: "reset".to_owned(),
                usage,
            },
            ProviderError::InvalidDelivery {
                reason: InvalidReason::EofBeforeDone,
                usage,
            },
            ProviderError::Cancelled { usage },
        ]
    };
    for error in transmitted(progress_only()) {
        assert_eq!(error.accounting(), Accounting::Uncertain, "{error:?}");
    }
    for error in transmitted(reported()) {
        assert_eq!(error.accounting(), Accounting::Settled, "{error:?}");
    }
}

#[test]
fn retries_follow_the_table_and_never_after_accepted_content() {
    let refused = |reason| ProviderError::Refused { reason };
    assert!(refused(RefusedReason::ConnectionRefused).retryable(false));
    assert!(refused(RefusedReason::Resolution).retryable(false));
    assert!(!refused(RefusedReason::Destination).retryable(false));
    assert!(!refused(RefusedReason::CredentialInRequest).retryable(false));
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
fn a_retry_after_is_honored_up_to_thirty_seconds_and_otherwise_final() {
    let asked = |secs| status(429, Some(Duration::from_secs(secs)));
    assert_eq!(asked(7).retry_delay(2, 1.0), Some(Duration::from_secs(7)));
    assert_eq!(asked(30).retry_delay(2, 0.0), Some(Duration::from_secs(30)));
    assert_eq!(asked(31).retry_delay(2, 0.0), None);
}

/// One failure of every variant, every refused reason included.
fn every_failure() -> Vec<ProviderError> {
    let usage = UsageSeen::default();
    let mut failures: Vec<ProviderError> = [
        RefusedReason::ConnectionRefused,
        RefusedReason::Resolution,
        RefusedReason::Destination,
        RefusedReason::RequestTooLarge,
        RefusedReason::CredentialInRequest,
    ]
    .into_iter()
    .map(|reason| ProviderError::Refused { reason })
    .collect();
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
            InvalidReason::OversizedStream,
            InvalidReason::OversizedFrame,
            InvalidReason::EofBeforeDone,
            InvalidReason::DataAfterDone,
        ]
        .map(|reason| ProviderError::InvalidDelivery { reason, usage }),
    );
    failures.push(ProviderError::Cancelled { usage });
    failures
}

/// Whether the retry table allows another attempt.
fn table_allows(error: &ProviderError, accepted: bool) -> bool {
    match error {
        ProviderError::Refused { reason } => matches!(
            reason,
            RefusedReason::ConnectionRefused | RefusedReason::Resolution
        ),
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
