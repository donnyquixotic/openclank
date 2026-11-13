//! The native four-descriptor supervisor is exercised inside isolated subreaper fixtures.
#![cfg(test)]
#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;

#[path = "command_supervisor/cases.rs"]
mod cases;
#[path = "command_supervisor/fixture.rs"]
mod fixture;
#[path = "command_supervisor/target.rs"]
mod target;
#[path = "command_supervisor/tree.rs"]
mod tree;
use fixture::{Cleanup, Running, run_driver};

#[test]
fn supervisor_driver_fixture() {
    let Ok(case) = std::env::var("OCLANK_DRIVER_CASE") else {
        return;
    };
    let root = std::env::var_os("OCLANK_DRIVER_ROOT").unwrap();
    let root = Path::new(&root);
    if case == "parent-engine" {
        tree::engine(root);
        return;
    }
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = Cleanup;
    match case.as_str() {
        "basic" => basic(root),
        "failure" => cases::failure(root),
        "flood" => cases::flood(root),
        "facts" => cases::facts(root),
        "cancel" | "eof" | "timeout" => cases::stopping(root, &case),
        "malformed" => cases::malformed(root),
        "detached" | "detached-cancel" | "detached-timeout" => tree::detached(root, &case),
        "parentdeath" => tree::parent_death(root),
        "parentmismatch" => tree::parent_mismatch(root),
        _ => panic!("unknown fixture case"),
    }
}

fn basic(root: &Path) {
    let mut supervisor = Running::start(root);
    let id = supervisor.child.id();
    supervisor.wait_until(|_| !Path::new(&format!("/proc/{id}/fd/42")).exists());
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap();
    let start_ticks = stat
        .split_ascii_whitespace()
        .nth(21)
        .unwrap()
        .parse::<u64>()
        .unwrap();
    supervisor.send(
        "/bin/sh",
        &[
            "original argv",
            "-c",
            "printf 'out'; printf 'err' >&2; exit 7",
        ],
        10_000,
        root,
    );
    let frames = supervisor.finish();
    assert_eq!(frames.first().unwrap().0, 1);
    let identity: serde_json::Value = serde_json::from_slice(&frames[0].1).unwrap();
    assert_eq!(identity["pid"], id);
    assert_eq!(identity["start_time"], start_ticks);
    assert_eq!(
        identity["boot_id"],
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim()
    );
    let started: serde_json::Value = serde_json::from_slice(&frames[1].1).unwrap();
    assert_eq!(frames[1].0, 2);
    assert_eq!(started["pid"], started["pgid"]);
    assert_ne!(started["pid"], id);
    let stdout: Vec<_> = frames
        .iter()
        .filter(|(tag, _)| *tag == 3)
        .flat_map(|(_, bytes)| bytes.iter().copied())
        .collect();
    let stderr: Vec<_> = frames
        .iter()
        .filter(|(tag, _)| *tag == 4)
        .flat_map(|(_, bytes)| bytes.iter().copied())
        .collect();
    assert_eq!(stdout, b"out");
    assert_eq!(stderr, b"err");
    assert_eq!(frames.last().unwrap().0, 6);
    let report: serde_json::Value = serde_json::from_slice(&frames.last().unwrap().1).unwrap();
    assert_eq!(
        report,
        serde_json::json!({
            "exit":{"code":7},"completion":"exited","ownership":"known",
            "stdout":{"bytes":3,"input_failed":false},"stderr":{"bytes":3,"input_failed":false}
        })
    );
    assert_eq!(
        frames
            .iter()
            .filter(|(tag, _)| *tag == 5 || *tag == 6)
            .count(),
        1
    );
}

#[test]
fn native_supervisor_preserves_entry_identity_streams_exit_and_open_control_completion() {
    run_driver("basic");
}

#[test]
fn supervisor_command_fixture() {
    let Ok(role) = std::env::var("OCLANK_COMMAND_ROLE") else {
        return;
    };
    let root = std::env::var_os("OCLANK_COMMAND_ROOT").unwrap();
    // The watchdog owns this process identity even if the outer fixture dies.
    let pid = rustix::process::getpid();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(20));
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    });
    target::run(&role, Path::new(&root));
}

#[test]
fn native_supervisor_launch_failures_and_kernel_scripts() {
    run_driver("failure");
}
#[test]
fn native_supervisor_preserves_target_inputs_and_descriptors() {
    run_driver("facts");
}
#[test]
fn native_supervisor_drains_simultaneous_binary_stream_floods() {
    run_driver("flood");
}
#[test]
fn native_supervisor_cancel_handles_report_backpressure_and_preserves_first_grace() {
    run_driver("cancel");
}
#[test]
fn native_supervisor_control_eof_kills_term_resistant_target() {
    run_driver("eof");
}
#[test]
fn native_supervisor_deadline_handles_report_backpressure() {
    run_driver("timeout");
}
#[test]
fn native_supervisor_malformed_control_cleans_and_takes_lost_route() {
    run_driver("malformed");
}
#[test]
fn native_supervisor_reaps_adopted_double_fork_session_leader() {
    run_driver("detached");
}
#[test]
fn native_supervisor_cancel_reaps_adopted_double_fork_session_leader() {
    run_driver("detached-cancel");
}
#[test]
fn native_supervisor_timeout_reaps_adopted_double_fork_session_leader() {
    run_driver("detached-timeout");
}
#[test]
fn native_supervisor_parent_death_signal_is_actual_kernel_kill() {
    run_driver("parentdeath");
}
#[test]
fn native_supervisor_parent_mismatch_spawns_nothing() {
    run_driver("parentmismatch");
}
