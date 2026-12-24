use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use openclank_core::redact::Redactor;
use openclank_core::tools::mcp::{McpError, McpServers};
use openclank_core::tools::{Stop, Stopped};
use openclank_providers::Proxy;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{McpStart, Servers, plain, start};
use crate::config::{McpServer, Transport};
use crate::fixture::{Scratch, ends_within, running};

/// A stdio server for the tests. Its first argument picks the protocol:
/// `current` answers `server/discover`, `legacy` refuses it and needs
/// `initialize` first, `stall` is `current` but stops reading its input
/// once `slow` is called, and `clash` is `current` with two more tools,
/// `s.low` and `s_low`. Its tools are `echo`, which returns its arguments,
/// on one page and `slow`, which never answers, on a second; with `exit`
/// it exits before answering anything. It writes the methods it was sent,
/// with whether each carried the protocol version, to the file its second
/// argument names, and the process ID of a child it leaves running, which
/// ignores an interrupt.
const SERVER: &str = r#"
import json, subprocess, sys, time
mode, log = sys.argv[1], sys.argv[2]
child = subprocess.Popen([sys.executable, "-c", "import signal, time; signal.signal(signal.SIGINT, signal.SIG_IGN); time.sleep(30)"])
with open(log + ".child", "w") as f:
    f.write(str(child.pid))
if mode == "exit":
    sys.exit(1)
current = mode in ("current", "stall", "clash")
ready = current
def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    message = json.loads(line)
    method, id = message.get("method"), message.get("id")
    meta = "io.modelcontextprotocol/protocolVersion" in message.get("params", {}).get("_meta", {})
    with open(log, "a") as f:
        f.write(f"{method} {meta}\n")
    if id is None:
        if method == "notifications/initialized":
            ready = True
        continue
    if method == "server/discover":
        if current:
            send({"jsonrpc": "2.0", "id": id, "result": {"supportedVersions": ["2026-07-28"]}})
        else:
            send({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such method"}})
    elif method == "initialize":
        send({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}})
    elif not ready:
        send({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "not initialized"}})
    elif method == "tools/list":
        schema = {"type": "object"}
        if message["params"].get("cursor") == "two":
            names = ["slow"] + (["s.low", "s_low"] if mode == "clash" else [])
            tools = [{"name": name, "description": "Never answers.", "inputSchema": schema} for name in names]
            send({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}})
        else:
            send({"jsonrpc": "2.0", "id": id, "result": {"tools": [{"name": "echo", "description": "Echoes.", "inputSchema": schema}], "nextCursor": "two"}})
    elif method == "tools/call" and message["params"]["name"] == "slow" and mode == "stall":
        time.sleep(3600)
    elif method == "tools/call" and message["params"]["name"] == "echo":
        text = json.dumps(message["params"]["arguments"])
        send({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": text}]}})
"#;

/// A test server in `mode`, logging to `log` in `dir`.
fn server(dir: &Path, mode: &str) -> McpServer {
    let script = dir.join("server.py");
    fs::write(&script, SERVER).unwrap();
    McpServer {
        transport: Transport::Stdio {
            // Windows's Python installs as `python`.
            command: if cfg!(windows) { "python" } else { "python3" }.to_owned(),
            args: vec![
                script.display().to_string(),
                mode.to_owned(),
                dir.join(format!("{mode}.log")).display().to_string(),
            ],
            env: BTreeMap::new(),
            cwd: None,
        },
        enabled_tools: None,
        folders: None,
    }
}

fn started(dir: &Path, servers: &[(&str, McpServer)]) -> (Servers, Vec<String>) {
    let servers = servers
        .iter()
        .map(|(name, server)| ((*name).to_owned(), server.clone()))
        .collect();
    let quit = CancellationToken::new();
    start(
        &servers,
        dir,
        &[],
        &Proxy::default(),
        &Redactor::new(),
        &quit,
    )
}

fn names(servers: &Servers) -> Vec<String> {
    servers.tools().into_iter().map(|tool| tool.name).collect()
}

fn within(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

#[test]
fn a_server_of_either_protocol_offers_its_tools_from_every_page_under_mcp_names() {
    for mode in ["current", "legacy"] {
        let dir = Scratch::created("mcp");
        let (servers, problems) = started(&dir, &[("test-srv", server(&dir, mode))]);
        assert_eq!(problems, Vec::<String>::new(), "{mode}");
        assert_eq!(
            names(&servers),
            ["mcp__test-srv__echo", "mcp__test-srv__slow"]
        );
        let args = json!({ "query": "bug" }).as_object().unwrap().clone();
        let result = servers
            .call("mcp__test-srv__echo", &args, &within(10))
            .unwrap();
        assert_eq!(result.text, r#"{"query": "bug"}"#);
        let log = fs::read_to_string(dir.join(format!("{mode}.log"))).unwrap();
        let carried = mode == "current";
        assert!(
            log.contains(&format!(
                "tools/call {}",
                if carried { "True" } else { "False" }
            )),
            "{log}"
        );
    }
}

#[test]
fn enabled_tools_keeps_only_the_tools_it_names() {
    let dir = Scratch::created("mcp");
    let mut only_echo = server(&dir, "current");
    only_echo.enabled_tools = Some(vec!["echo".to_owned()]);
    let (servers, _) = started(&dir, &[("srv", only_echo)]);
    assert_eq!(names(&servers), ["mcp__srv__echo"]);
}

#[test]
fn a_server_that_cant_start_or_exits_is_named_and_the_others_run() {
    let dir = Scratch::created("mcp");
    let missing = McpServer {
        transport: Transport::Stdio {
            command: "openclank-no-such-server".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
        },
        ..server(&dir, "current")
    };
    let (servers, problems) = started(
        &dir,
        &[
            ("gone", missing),
            ("quits", server(&dir, "exit")),
            ("works", server(&dir, "current")),
        ],
    );
    assert_eq!(problems, Vec::<String>::new(), "`found` says it");
    let found = servers.found();
    let [
        (gone, McpStart::Failed(why)),
        (quits, McpStart::Failed(_)),
        (works, started),
    ] = found.as_slice()
    else {
        panic!("{found:?}")
    };
    assert_eq!([gone, quits, works], ["gone", "quits", "works"]);
    assert!(why.starts_with("`openclank-no-such-server`"), "{why}");
    assert_eq!(*started, McpStart::Started(2));
    assert_eq!(names(&servers), ["mcp__works__echo", "mcp__works__slow"]);
}

#[test]
fn tools_whose_names_come_out_the_same_are_both_left_out() {
    let dir = Scratch::created("mcp");
    let (servers, problems) = started(&dir, &[("srv", server(&dir, "clash"))]);
    assert_eq!(names(&servers), ["mcp__srv__echo", "mcp__srv__slow"]);
    assert_eq!(
        problems,
        ["MCP tools left out: more than one is named `mcp__srv__s_low`"]
    );
    assert_eq!(plain("gh.search v2"), "gh_search_v2");
}

#[test]
fn a_call_past_its_deadline_is_stopped_and_cancelled_and_the_server_runs_on() {
    let dir = Scratch::created("mcp");
    let (servers, _) = started(&dir, &[("srv", server(&dir, "current"))]);
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(200),
    );
    let stopped = servers.call("mcp__srv__slow", &serde_json::Map::new(), &stop);
    assert!(matches!(stopped, Err(McpError::Stopped(Stopped::TimedOut))));
    let echoed = servers.call("mcp__srv__echo", &serde_json::Map::new(), &within(10));
    assert_eq!(echoed.unwrap().text, "{}");
    let log = fs::read_to_string(dir.join("current.log")).unwrap();
    assert!(log.contains("notifications/cancelled"), "{log}");
}

#[test]
fn a_server_starts_only_in_a_folder_it_lists_or_one_inside_it() {
    let dir = Scratch::created("mcp");
    let (inside, sibling) = (dir.join("shop/web"), dir.join("shop2"));
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    let mut listed = server(&dir, "current");
    listed.folders = Some(vec![dir.join("shop").display().to_string()]);
    let servers = BTreeMap::from([("srv".to_owned(), listed)]);
    let quit = CancellationToken::new();
    let (here, _) = start(
        &servers,
        &inside,
        &[],
        &Proxy::default(),
        &Redactor::new(),
        &quit,
    );
    assert_eq!(names(&here).len(), 2);
    let (elsewhere, problems) = start(
        &servers,
        &sibling,
        &[],
        &Proxy::default(),
        &Redactor::new(),
        &quit,
    );
    assert_eq!(names(&elsewhere), Vec::<String>::new());
    assert_eq!(problems, Vec::<String>::new());
    #[cfg(unix)]
    {
        let link = dir.join("link");
        std::os::unix::fs::symlink(dir.join("shop"), &link).unwrap();
        let (through, _) = start(
            &servers,
            &link,
            &[],
            &Proxy::default(),
            &Redactor::new(),
            &quit,
        );
        assert_eq!(names(&through).len(), 2);
    }
}

#[test]
fn ending_the_session_leaves_no_process_in_a_servers_group() {
    let dir = Scratch::created("mcp");
    let (servers, _) = started(&dir, &[("srv", server(&dir, "current"))]);
    let child: u32 = fs::read_to_string(dir.join("current.log.child"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(running(child));
    drop(servers);
    // The child is reaped by its own parent's exit, which may take a moment.
    assert!(
        ends_within(child, Duration::from_secs(5)),
        "the server's child still runs"
    );
}

#[test]
fn a_server_that_stops_reading_its_input_still_lets_a_call_stop_on_time() {
    let dir = Scratch::created("mcp");
    let (servers, _) = started(&dir, &[("srv", server(&dir, "stall"))]);
    let soon = || {
        Stop::new(
            CancellationToken::new(),
            Instant::now() + Duration::from_millis(300),
        )
    };
    let stalled = servers.call("mcp__srv__slow", &serde_json::Map::new(), &soon());
    assert!(matches!(stalled, Err(McpError::Stopped(Stopped::TimedOut))));
    // More than a pipe holds, which the stalled server never reads.
    let large = json!({ "text": "x".repeat(1 << 20) })
        .as_object()
        .unwrap()
        .clone();
    let began = Instant::now();
    let stopped = servers.call("mcp__srv__echo", &large, &soon());
    assert!(matches!(stopped, Err(McpError::Stopped(Stopped::TimedOut))));
    assert!(began.elapsed() < Duration::from_secs(5));
    let ending = Instant::now();
    drop(servers);
    assert!(ending.elapsed() < Duration::from_secs(5));
}

mod http;

// Runs the program the shell finds by its full path, so `PATH`, which this
// test's own environment always has, can be left out of the one given.
#[cfg(unix)]
#[test]
fn a_program_gets_what_a_command_gets_and_its_own_variables() {
    use super::program;
    use crate::command::environment::Environment;

    let given = [
        ("OPENCLANK_DATA_DIR", "/data"),
        ("OPENROUTER_API_KEY", "a key"),
        ("HOME", "/home/you"),
        ("ROOT", "yours"),
    ]
    .map(|(name, value)| (name.into(), value.into()));
    let environment = Environment::new(given, &["OPENROUTER_API_KEY".to_owned()]);
    let env = BTreeMap::from([("ROOT".to_owned(), "the server's".to_owned())]);
    let args = ["-c".to_owned(), "env".to_owned()];
    let output = program("/bin/sh", &args, Path::new("/"), &environment, &env)
        .output()
        .unwrap();
    let mut seen: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| {
            !line.starts_with("PWD=") && !line.starts_with("SHLVL=") && !line.starts_with("_=")
        })
        .map(str::to_owned)
        .collect();
    seen.sort();
    assert_eq!(seen, ["HOME=/home/you", "ROOT=the server's"]);
}

#[cfg(unix)]
#[test]
fn a_server_gets_the_git_setting_only_where_the_workspace_has_no_repository_of_its_own() {
    for own in [false, true] {
        let dir = Scratch::created("mcp");
        if own {
            fs::create_dir(dir.join(".git")).unwrap();
            fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        let seen = dir.join("env");
        let dump = McpServer {
            transport: Transport::Stdio {
                command: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), format!("env > {}", seen.display())],
                env: BTreeMap::new(),
                cwd: None,
            },
            ..server(&dir, "current")
        };
        started(&dir, &[("dump", dump)]);
        let env = fs::read_to_string(&seen).unwrap();
        assert_eq!(env.contains("=safe.bareRepository\n"), !own, "{env}");
    }
}
