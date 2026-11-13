use super::*;

mod checks;
mod fixture;
use fixture::fixture;

#[test]
fn source_read_failure_preserves_execution_status_and_other_stream() {
    let (state, frames) = fixture("source-failure");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(state["native_empty"], true);
    let Some(ReportFrame::Report(report)) = frames.last() else {
        panic!("missing report");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.ownership, Ownership::Known);
    let stderr: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            ReportFrame::Stderr(bytes) => Some(bytes.as_ref()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    assert_eq!(stderr, b"err");
    assert!(
        !frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Stdout(_)))
    );
    assert_eq!(
        report.stdout,
        transport::StreamReport {
            bytes: 0,
            input_failed: true
        }
    );
    assert_eq!(
        report.stderr,
        transport::StreamReport {
            bytes: 3,
            input_failed: false
        }
    );
}

#[test]
fn early_helper_failure_survives_spec_delivery_broken_pipe() {
    let (state, frames) = fixture("early-launch-error");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(frames.len(), 2);
    assert!(matches!(frames[0], ReportFrame::Identity(_)));
    assert!(matches!(
        frames[1],
        ReportFrame::LaunchError(LaunchError { step: 9, errno: 2 })
    ));
    assert_eq!(state["native_empty"], true);
}

#[test]
fn native_postspawn_io_failures_cleanup_before_lost_return() {
    for mode in [
        "spec-failure",
        "launch-failure",
        "launch-malformed",
        "control-failure",
        "report-failure",
    ] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost", "{mode}");
        assert_eq!(state["state"]["cleanup"], "empty", "{mode}");
        assert_eq!(state["command_reaped"], true, "{mode}");
        assert_eq!(state["pid_gone"], true, "{mode}");
        assert_eq!(state["native_empty"], true, "{mode}");
        if mode == "report-failure" {
            assert_eq!(state["report_produced"], true);
        }
        if mode == "launch-malformed" {
            assert!(
                !frames
                    .iter()
                    .any(|frame| matches!(frame, ReportFrame::Started(_)))
            );
        }
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
        );
    }
}

#[test]
fn cancellation_and_timeout_service_partial_helper_spec_delivery() {
    for mode in ["delivery-cancel", "delivery-timeout"] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost");
        assert_eq!(state["state"]["cleanup"], "empty");
        assert_eq!(state["native_empty"], true);
        assert!(state["elapsed_ms"].as_u64().unwrap() >= 4900);
        assert!(state["elapsed_ms"].as_u64().unwrap() < 7500);
        assert!(!frames.iter().any(|frame| matches!(
            frame,
            ReportFrame::Started(_) | ReportFrame::Report(_) | ReportFrame::LaunchError(_)
        )));
    }
}

#[test]
fn uncertain_containment_is_reported_and_never_becomes_known_launch_error() {
    let (state, frames) = fixture("report-unknown");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(state["containment_calls"], 1);
    assert!(state["elapsed_ms"].as_u64().unwrap() < 1000);
    let Some(ReportFrame::Report(report)) = frames.last() else {
        panic!("missing report");
    };
    assert_eq!(report.ownership, Ownership::Unknown);
    assert_eq!(report.exit, Exit::Code(7));
    for mode in ["launch-unknown", "early-launch-unknown"] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost", "{mode}");
        assert_eq!(state["containment_calls"], 1, "{mode}");
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
        );
    }
}

#[test]
fn killed_command_reap_deadline_is_not_restarted_during_failure_cleanup() {
    let (state, frames) = fixture("reap-expired");
    assert_eq!(state["state"]["result"], "lost");
    assert!(
        state["state"]["cleanup"]
            .as_str()
            .unwrap()
            .starts_with("unknown")
    );
    assert!(state["elapsed_ms"].as_u64().unwrap() < 500);
    assert!(
        state["state"]["cleanup"]
            .as_str()
            .unwrap()
            .contains("Wait (TimedOut)")
    );
    if state["command_reaped"] == true {
        assert_eq!(state["native_empty"], true);
        assert_eq!(state["containment_calls"], 1);
    } else {
        assert_eq!(state["containment_calls"], 0);
    }
    assert!(
        !frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
    );
}
