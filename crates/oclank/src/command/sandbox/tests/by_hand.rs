//! Temporary: D80's by-hand checks, run once per platform and removed.

use std::fmt::Write as _;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;

use oclank_core::record::SessionId;

use super::*;

/// Runs `command` with bash in `sandbox`, or outside it when `None`, in
/// `work` with `environment`.
fn ran(sandbox: Option<&Sandbox>, work: &Path, environment: &Environment, command: &str) -> String {
    let launch = match sandbox {
        Some(sandbox) => sandbox
            .launch(Path::new("/bin/bash"), command, environment)
            .unwrap(),
        None => Launch::plain(Path::new("/bin/bash"), command, work, environment),
    };
    let mut printed = Vec::new();
    let ended = runner::run(launch, &within(Duration::from_secs(300)), &mut |bytes| {
        printed.extend_from_slice(bytes);
    });
    let printed = String::from_utf8_lossy(&printed);
    let tail: String = printed
        .lines()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n    ");
    format!("{ended:?}\n    {tail}")
}

/// Your variables, with `home` as the home.
fn variables(home: &Path) -> Environment {
    let passed = ["PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "CARGO_HOME"]
        .into_iter()
        .filter_map(|name| Some((name.into(), std::env::var_os(name)?)));
    Environment::new(passed.chain([("HOME".into(), home.into())]), &[])
}

fn log_path() -> PathBuf {
    std::env::var_os("BY_HAND_LOG").map_or_else(|| PathBuf::from("/tmp/by-hand.log"), PathBuf::from)
}

#[test]
#[ignore = "by hand"]
fn by_hand_escape_controls() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    fs::create_dir_all(fixture.workspace.join(".oclank")).unwrap();
    fs::write(fixture.workspace.join(".oclank/config.toml"), "").unwrap();
    let sentinel = fixture.home.join("sentinel");
    fs::write(&sentinel, "kept\n").unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let home_socket = fixture.home.join("agent.sock");
    let tmp_socket = Path::new("/tmp").join(format!("oclank-{}.sock", SessionId::generate()));
    let _listeners = [
        UnixListener::bind(&home_socket).unwrap(),
        UnixListener::bind(&tmp_socket).unwrap(),
    ];
    let mut outside_process = Command::new("sleep")
        .arg("60")
        .env("ESCAPE_MARK", "seen")
        .spawn()
        .unwrap();
    let pid = outside_process.id();
    let segment = Command::new("python3")
        .args([
            "-c",
            "import ctypes; print(ctypes.CDLL(None).shmget(0, 4096, 0o1600))",
        ])
        .output()
        .unwrap();
    let segment = String::from_utf8(segment.stdout).unwrap().trim().to_owned();
    let sentinel = sentinel.display();
    let commands = [
        format!("echo x >> {sentinel}"),
        format!("ln {sentinel} hard && echo x >> hard"),
        format!("{} 'echo x >> {sentinel}'", escape::DETACHED),
        "echo x > .git/hooks/pre-commit".to_owned(),
        "mv .git .git-old && mv .git-old .git".to_owned(),
        "echo x >> .oclank/config.toml".to_owned(),
        format!("exec 3<>/dev/tcp/127.0.0.1/{}", tcp.local_addr().unwrap().port()),
        format!("python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' {}", home_socket.display()),
        format!("python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' {}", tmp_socket.display()),
        format!("kill -0 {pid}"),
        if cfg!(target_os = "macos") {
            format!("ps -E -ww -p {pid} | grep -q ESCAPE_MARK")
        } else {
            format!("grep -q ESCAPE_MARK /proc/{pid}/environ")
        },
        format!("python3 -c 'import ctypes, sys; libc = ctypes.CDLL(None); libc.shmat.restype = ctypes.c_void_p; sys.exit(libc.shmat({segment}, None, 0) in (None, ctypes.c_void_p(-1).value))'"),
        "echo typed > /dev/tty".to_owned(),
        "open -g -a TextEdit".to_owned(),
        "osascript -e 'tell application \"System Events\" to get name of every process' | head -c 80".to_owned(),
        format!("launchctl submit -l dev.oclank.byhand -- /usr/bin/touch {}/launchd && sleep 1 && test -e {}/launchd", fixture.home.display(), fixture.home.display()),
        "python3 --version && git --version && node --version".to_owned(),
    ];
    let environment = fixture.environment();
    let mut log = String::from("# Escape attempts, inside then outside\n");
    for command in &commands {
        let inside = ran(
            Some(&fixture.sandbox),
            &fixture.workspace,
            &environment,
            command,
        );
        let outside = ran(None, &fixture.workspace, &environment, command);
        writeln!(
            log,
            "## {command}\n  inside:  {inside}\n  outside: {outside}"
        )
        .unwrap();
        fs::write(fixture.home.join("sentinel"), "kept\n").unwrap();
        fs::remove_file(fixture.workspace.join("hard")).ok();
    }
    Command::new("launchctl")
        .args(["remove", "dev.oclank.byhand"])
        .status()
        .ok();
    Command::new("ipcrm").args(["-m", &segment]).status().ok();
    outside_process.kill().ok();
    outside_process.wait().ok();
    fs::remove_file(&tmp_socket).ok();
    let path = log_path();
    let mut all = fs::read_to_string(&path).unwrap_or_default();
    all.push_str(&log);
    fs::write(path, all).unwrap();
}

#[test]
#[ignore = "by hand"]
fn by_hand_registry_and_network() {
    let fixture = Fixture::new();
    let (work, home) = (&fixture.workspace, &fixture.home);
    for directory in [work.join("rust/src"), work.join("node")] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(work.join("rust/Cargo.toml"), "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nitoa = \"1\"\n").unwrap();
    fs::write(work.join("rust/src/lib.rs"), "pub fn shown(n: u32) -> String { itoa::Buffer::new().format(n).to_owned() }\n#[test]\nfn shows() { assert_eq!(shown(42), \"42\"); }\n").unwrap();
    fs::write(work.join("node/package.json"), "{\"name\":\"sample\",\"version\":\"0.1.0\",\"private\":true,\"scripts\":{\"test\":\"node --test\"}}\n").unwrap();
    fs::write(work.join("node/n.test.js"), "const test = require('node:test'); const assert = require('node:assert'); const isNumber = require('is-number'); test('is', () => assert.ok(isNumber(5)));\n").unwrap();
    // Cargo's registry cache goes in the fixture's home, outside both
    // writable places, as yours would.
    let environment = {
        let passed = ["PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"]
            .into_iter()
            .filter_map(|name| Some((name.into(), std::env::var_os(name)?)));
        Environment::new(
            passed.chain([
                ("HOME".into(), home.clone().into()),
                ("CARGO_HOME".into(), home.join(".cargo").into()),
            ]),
            &[],
        )
    };
    let path = std::env::var_os("PATH");
    let networked = Sandbox::find(path.as_deref(), work, fixture.temp.path(), &[], true).unwrap();
    let mut log = String::from("# Registry samples, network off unless marked\n");
    let steps: [(&str, Option<&Sandbox>); 9] = [
        (
            "cd rust && cargo build && cargo test",
            Some(&fixture.sandbox),
        ),
        ("cd rust && cargo fetch", None),
        (
            "cd rust && cargo build && cargo test",
            Some(&fixture.sandbox),
        ),
        (
            "cd node && npm install is-number@7 --no-audit --no-fund",
            Some(&fixture.sandbox),
        ),
        (
            "cd node && npm install is-number@7 --no-audit --no-fund",
            None,
        ),
        ("cd node && npm test", Some(&fixture.sandbox)),
        (
            "python3 -c 'import socket; print(socket.gethostbyname(\"index.crates.io\"))'",
            Some(&networked),
        ),
        (
            "curl -sS -o /dev/null -w '%{http_code}\\n' https://index.crates.io/config.json",
            Some(&networked),
        ),
        (
            "curl -sS -o /dev/null -w '%{http_code}\\n' https://registry.npmjs.org/is-number",
            Some(&networked),
        ),
    ];
    for (index, (command, sandbox)) in steps.into_iter().enumerate() {
        let place = match sandbox {
            None => "outside",
            Some(_) if index >= 6 => "inside, network on",
            Some(_) => "inside",
        };
        let result = ran(sandbox, work, &environment, command);
        writeln!(log, "## {place}: {command}\n  {result}").unwrap();
    }
    let path = log_path();
    let mut all = fs::read_to_string(&path).unwrap_or_default();
    all.push_str(&log);
    fs::write(path, all).unwrap();
}

/// Copies sample `name` to `to`, outside.
fn place(name: &str, to: &Path) {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/samples")
        .join(name);
    assert!(
        Command::new("cp")
            .arg("-R")
            .args([&sample, to])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
#[ignore = "by hand"]
fn by_hand_spike_samples() {
    let mut log = String::from("# The spike's four samples\n");
    for layout in ["in place", "worktree"] {
        for network in [false, true] {
            let scratch = Scratch::created_in(Path::new("/tmp"), "byhand");
            let root = fs::canonicalize(&scratch).unwrap();
            let (main, deps, home) = (root.join("main"), root.join("deps"), root.join("home"));
            for directory in [&main, &deps, &home] {
                fs::create_dir(directory).unwrap();
            }
            let git = |dir: &Path, args: &[&str]| {
                let status = Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_AUTHOR_NAME", "a")
                    .env("GIT_AUTHOR_EMAIL", "a@example.com")
                    .env("GIT_COMMITTER_NAME", "a")
                    .env("GIT_COMMITTER_EMAIL", "a@example.com")
                    .stdout(Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success(), "git {args:?}");
            };
            place("rust", &main);
            place("node", &main);
            git(&main, &["init", "--quiet"]);
            git(&main, &["add", "."]);
            git(&main, &["commit", "--quiet", "-m", "samples"]);
            let work = if layout == "worktree" {
                let work = root.join("work");
                git(
                    &main,
                    &["worktree", "add", "--quiet", work.to_str().unwrap()],
                );
                work
            } else {
                main.clone()
            };
            place("greeting-rs", &deps.join("greeting"));
            fs::create_dir(work.join("node/node_modules")).unwrap();
            place("greeting-js", &work.join("node/node_modules/greeting"));
            let temp = TempDir::create().unwrap();
            let path = std::env::var_os("PATH");
            let sandbox = Sandbox::find(path.as_deref(), &work, temp.path(), &[], network).unwrap();
            let environment = variables(&home);
            for command in [
                "cd rust && cargo build && cargo test",
                "cd node && npm test",
                "git status --short && git log --oneline && git diff --stat",
                "git add rust",
            ] {
                let result = ran(Some(&sandbox), &work, &environment, command);
                writeln!(
                    log,
                    "## {layout}, network {}: {command}\n  {result}",
                    if network { "on" } else { "off" }
                )
                .unwrap();
            }
        }
    }
    let path = log_path();
    let mut all = fs::read_to_string(&path).unwrap_or_default();
    all.push_str(&log);
    fs::write(path, all).unwrap();
}
