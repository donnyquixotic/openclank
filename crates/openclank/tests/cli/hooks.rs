//! A hook's refusal holds whatever the hook leaves running.

use std::time::{Duration, Instant};

use super::*;
use crate::endpoint::{KEY, fixture_config, serve, shell_call};

#[test]
fn a_refusing_hook_that_leaves_a_process_holding_its_output_refuses_at_once() {
    let data = data_dir("hooks-detached");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let ran = data.join("ran");
    let reply = serde_json::json!({"choices": [{
        "index": 0,
        "delta": {"content": "Understood."},
        "finish_reason": "stop",
    }]});
    let (port, _server) = serve(vec![
        shell_call(&format!("touch '{}'", ran.display())),
        format!("data: {reply}\n\ndata: [DONE]\n\n"),
    ]);
    let hook = "[[hooks.PreToolUse]]\nmatcher = \"Bash\"\n[[hooks.PreToolUse.hooks]]\ntype = \"command\"\ncommand = \"setsid sleep 60 & printf no >&2; exit 2\"\ntimeout = 30\n";
    std::fs::write(
        config.join("config.toml"),
        format!("{}\n{hook}", fixture_config(port)),
    )
    .unwrap();
    let began = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_openclank"))
        .current_dir(worktree())
        .args(["exec", "--mode", "full-auto", "--no-sandbox", "Touch it."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!ran.exists(), "the refused call ran");
    let refused = session_lines(&data).iter().any(|line| {
        let record: Value = serde_json::from_str(line).unwrap();
        record["type"] == "tool_outcome" && record["status"] == "denied"
    });
    assert!(refused, "{:?}", session_lines(&data));
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
}
