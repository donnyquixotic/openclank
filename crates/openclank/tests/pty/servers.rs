//! `/mcp` changing your MCP servers inside a session, which then opens
//! again with them.

use super::*;

/// A stdio server offering one tool, `echo`.
const SERVER: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    if message["method"] == "server/discover":
        result = {"supportedVersions": ["2026-07-28"]}
    elif message["method"] == "tools/list":
        result = {"tools": [{"name": "echo", "description": "Echoes.", "inputSchema": {"type": "object"}}]}
    else:
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#;

#[test]
fn mcp_adds_a_server_this_session_starts_and_removes_it_again() {
    let dir = scratch("mcp-in-session");
    let script = dir.join("server.py");
    fs::write(&script, SERVER).unwrap();
    let config = dir.join("config/config.toml");
    fs::write(&config, format!("model = \"echo/echo\"\n{SCROLLBACK}")).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    terminal.submit(&format!("/mcp add files -- python3 {}", script.display()));
    terminal.wait_for("Added MCP server `files`: started, 1 tool.");
    assert!(
        !terminal.shown().contains("started again"),
        "no other server"
    );
    assert!(
        fs::read_to_string(&config)
            .unwrap()
            .contains("[mcp_servers.files]")
    );
    terminal.submit("/mcp remove files");
    terminal.wait_for("Removed MCP server `files`.");
    assert!(!fs::read_to_string(&config).unwrap().contains("files"));
    assert_eq!(
        fs::read_dir(dir.join("data/sessions")).unwrap().count(),
        1,
        "the same session opened again each time"
    );
    assert!(terminal.quit(), "the session ends cleanly");
}
