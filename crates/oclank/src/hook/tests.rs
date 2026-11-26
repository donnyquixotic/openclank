use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::*;
use crate::fixture::Scratch;

fn hooks(dir: &Scratch) -> Hooks {
    Hooks::new(dir.to_path_buf(), Vec::new())
}

fn within(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

#[test]
fn a_hook_reads_its_input_and_answers_on_each_stream_apart() {
    let dir = Scratch::created("hook");
    let command = if cfg!(windows) {
        "[Console]::Out.Write([Console]::In.ReadToEnd()); [Console]::Error.Write('why'); exit 2"
    } else {
        "cat; printf why >&2; exit 2"
    };
    let exit = hooks(&dir)
        .run(command, br#"{"tool_name":"Bash"}"#, &within(30))
        .unwrap();
    assert_eq!(exit.code, Some(2));
    assert_eq!(
        String::from_utf8_lossy(&exit.stdout),
        r#"{"tool_name":"Bash"}"#
    );
    assert_eq!(String::from_utf8_lossy(&exit.stderr), "why");
}

#[test]
fn a_hook_past_its_time_is_stopped_and_says_so() {
    let dir = Scratch::created("hook-slow");
    let command = if cfg!(windows) {
        "Start-Sleep -Seconds 30"
    } else {
        "sleep 30"
    };
    let began = Instant::now();
    let stopped = hooks(&dir).run(command, b"", &within(1));
    assert_eq!(stopped, Err("timed out".to_owned()));
    assert!(began.elapsed() < Duration::from_secs(10));
}
