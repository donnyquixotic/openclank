use super::*;

#[test]
fn expired_reporting_never_flushes_a_pending_terminal_to_a_writable_pipe() {
    let (state, frames) = fixture("expired-writable");
    assert_eq!(state["state"]["result"], "lost");
    assert_eq!(state["state"]["cleanup"], "empty");
    assert_eq!(state["command_reaped"], true);
    assert_eq!(state["native_empty"], true);
    assert!(state["elapsed_ms"].as_u64().unwrap() < 500);
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Started(_)))
    );
    assert!(
        !frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
    );
}

#[test]
fn stalled_report_reader_is_bounded_after_exit_and_cancellation() {
    for mode in ["stalled-report", "stalled-report-cancel"] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost");
        assert_eq!(state["state"]["cleanup"], "empty");
        assert_eq!(state["command_reaped"], true);
        assert_eq!(state["native_empty"], true);
        assert_eq!(state["containment_calls"], 1);
        assert!(state["elapsed_ms"].as_u64().unwrap() >= 9900);
        assert!(state["elapsed_ms"].as_u64().unwrap() < 12500);
        assert_eq!(
            state["completion"],
            if mode == "stalled-report" {
                "exited"
            } else {
                "cancelled"
            }
        );
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
        );
    }
}

#[test]
fn started_commands_report_timeout_cancel_and_the_first_stop() {
    for (mode, completion) in [
        ("running-cancel", Completion::Cancelled),
        ("running-timeout", Completion::TimedOut),
        ("cancel-then-timeout", Completion::Cancelled),
        ("timeout-then-cancel", Completion::TimedOut),
    ] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "ok", "{mode}");
        assert_eq!(state["native_empty"], true);
        assert!(state["elapsed_ms"].as_u64().unwrap() >= 4900);
        assert!(state["elapsed_ms"].as_u64().unwrap() < 7500);
        assert!(
            frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Started(_)))
        );
        let Some(ReportFrame::Report(report)) = frames.last() else {
            panic!("missing terminal report: {mode}")
        };
        assert_eq!(report.completion, completion, "{mode}");
        assert_eq!(report.exit, Exit::Signal(libc::SIGKILL));
        assert_eq!(report.ownership, Ownership::Known);
    }
}

#[test]
fn slow_report_reader_allows_both_concurrent_streams_to_progress() {
    let (state, frames) = fixture("slow-streams");
    assert_eq!(state["state"]["result"], "ok");
    let mut stdout = 0;
    let mut stderr = 0;
    let mut concurrent = false;
    for frame in &frames {
        match frame {
            ReportFrame::Stdout(bytes) => stdout += bytes.len(),
            ReportFrame::Stderr(bytes) => stderr += bytes.len(),
            _ => {}
        }
        concurrent |= stderr >= 131_072 && stdout < 262_144;
    }
    assert!(concurrent, "stderr starved until stdout completed");
    assert_eq!((stdout, stderr), (262_144, 262_144));
    let Some(ReportFrame::Report(report)) = frames.last() else {
        panic!("missing terminal report")
    };
    assert_eq!(report.stdout.bytes, 262_144);
    assert_eq!(report.stderr.bytes, 262_144);
    assert_eq!(report.completion, Completion::Exited);
    assert_eq!(report.exit, Exit::Code(0));
    assert_eq!(report.ownership, Ownership::Known);
}

#[test]
fn an_executed_target_reports_a_stop_before_its_launch_status_was_polled() {
    for (mode, completion) in [
        ("executed-before-cancel", Completion::Cancelled),
        ("executed-before-timeout", Completion::TimedOut),
    ] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "ok", "{mode}");
        assert_eq!(state["command_reaped"], true);
        assert_eq!(state["native_empty"], true);
        assert_eq!(state["containment_calls"], 1);
        assert!(state["elapsed_ms"].as_u64().unwrap() >= 4900);
        assert!(state["elapsed_ms"].as_u64().unwrap() < 7500);
        assert_eq!(
            frames
                .iter()
                .filter(|frame| matches!(frame, ReportFrame::Started(_)))
                .count(),
            1
        );
        let Some(ReportFrame::Report(report)) = frames.last() else {
            panic!("missing stopped report: {mode}")
        };
        assert_eq!(report.completion, completion);
        assert_eq!(report.exit, Exit::Signal(libc::SIGKILL));
        assert_eq!(report.ownership, Ownership::Known);
    }
}
