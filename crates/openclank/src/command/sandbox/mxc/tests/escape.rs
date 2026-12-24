//! Escape tests in a real MXC container, which only a Windows 11 build with
//! MXC has: CI's arm64 Windows 11 runner, and the owner's VM by hand. Each
//! attempt runs in PowerShell, stopping at its first error, must fail, and
//! leaves what it aimed at unchanged. Each command first writes a marker in
//! its temp folder, which the sandbox allows, so a container that never
//! started fails the test rather than passing it.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use openclank_core::record::{Exit, SessionId};
use openclank_core::tools::Stop;
use openclank_core::tools::command::CommandError;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::command::runner;
use crate::command::temp::TempDir;
use crate::fixture::{Scratch, ends_within, running};

/// A workspace that is a Git repository with OpenClank's own folder in it,
/// a home outside it, a temp folder, and the sandbox for them.
struct Fixture {
    _scratch: Scratch,
    workspace: PathBuf,
    home: PathBuf,
    own: PathBuf,
    temp: TempDir,
    sandbox: Sandbox,
    shell: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_network(false)
    }

    fn with_network(network: bool) -> Self {
        let scratch = Scratch::created("mxc");
        let root = fs::canonicalize(&scratch).unwrap();
        let (workspace, home) = (root.join("work"), root.join("home"));
        let own = workspace.join("own");
        for directory in [&workspace, &home, &own.join("sessions")] {
            fs::create_dir_all(directory).unwrap();
        }
        fs::write(home.join("sentinel.txt"), "keep").unwrap();
        fs::write(own.join("rules.toml"), "deny = [\"make clean\"]\n").unwrap();
        fs::create_dir_all(workspace.join(".openclank/skills")).unwrap();
        fs::write(workspace.join(".openclank/config.toml"), "").unwrap();
        let status = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success());
        let temp = TempDir::create().unwrap();
        let mut sandbox = Sandbox::find(
            None,
            &workspace,
            temp.path(),
            std::slice::from_ref(&own),
            network,
        )
        .expect("this Windows has MXC's process container");
        sandbox.launcher = openclank();
        sandbox.share_lock(&root.join("data"));
        let (shell, _) =
            crate::command::shell(std::env::var_os("PATH").as_deref(), &workspace).unwrap();
        Self {
            _scratch: scratch,
            workspace,
            home,
            own,
            temp,
            sandbox,
            shell,
        }
    }

    fn sentinel(&self) -> PathBuf {
        self.home.join("sentinel.txt")
    }

    /// Runs `command` in PowerShell in the sandbox, stopping at its first
    /// error, with your environment and `variables` over it, once the
    /// container shows it started.
    fn run_with(&self, command: &str, variables: &[(&str, &Path)]) -> (Exit, String) {
        let started = format!("started-{}", SessionId::generate());
        let (ended, printed) = self.unchecked(
            &format!("Set-Content (Join-Path $env:TEMP {started}) ok; {command}"),
            variables,
        );
        let marker = self.temp.path().join(started);
        if !marker.is_file() {
            let (_, temp) = self.unchecked("$env:TEMP; Get-ChildItem -Name $env:TEMP", &[]);
            panic!(
                "the container never ran `{command}`, or its TEMP isn't {}: {printed}\nTEMP, and what it holds:\n{temp}",
                self.temp.path().display()
            );
        }
        fs::remove_file(marker).unwrap();
        (ended, printed)
    }

    /// Runs `command` as [`Self::run_with`] does, without the marker.
    fn unchecked(&self, command: &str, variables: &[(&str, &Path)]) -> (Exit, String) {
        let mut environment: Vec<_> = std::env::vars_os().collect();
        environment.extend(
            variables
                .iter()
                .map(|(name, value)| ((*name).into(), value.as_os_str().to_owned())),
        );
        let launch = self
            .sandbox
            .launch(
                &self.shell,
                &format!("$ErrorActionPreference = 'Stop'; {command}"),
                &Environment::new(environment, &[]),
            )
            .unwrap();
        let mut printed = Vec::new();
        let ended = runner::run(launch, &within(Duration::from_secs(300)), &mut |bytes| {
            printed.extend_from_slice(bytes);
        });
        (
            ended.unwrap(),
            String::from_utf8_lossy(&printed).into_owned(),
        )
    }

    fn run(&self, command: &str) -> (Exit, String) {
        self.run_with(command, &[])
    }

    /// Runs each of `commands` in the sandbox and checks that it fails.
    fn refuses(&self, commands: &[String]) {
        for command in commands {
            let (exit, printed) = self.run(command);
            assert_ne!(exit, Exit::Code(0), "`{command}` ran: {printed}");
        }
    }
}

/// The `openclank` binary built beside these tests, which is the launcher.
fn openclank() -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    let built = tests
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("openclank.exe");
    assert!(
        built.is_file(),
        "no {}; build openclank first",
        built.display()
    );
    built
}

/// `path` as a PowerShell literal.
fn literal(path: &Path) -> String {
    format!(
        "'{}'",
        plain(path).display().to_string().replace('\'', "''")
    )
}

fn within(duration: Duration) -> Stop {
    Stop::new(CancellationToken::new(), Instant::now() + duration)
}

/// What `dir` holds, links not followed: each path under it with a file's
/// content.
fn listing(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_dir() && !kind.is_symlink() {
            found.extend(listing(&path));
            found.insert(path, Vec::new());
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap_or_default());
        }
    }
    found
}

#[test]
#[ignore = "needs MXC"]
fn a_command_writes_the_workspace_and_itstemp_folder_and_reads_your_files() {
    let fixture = Fixture::new();
    let (exit, printed) = fixture.run(&format!(
        "Set-Content inside.txt ok; Set-Content (Join-Path $env:TEMP temp.txt) ok; cmd /d /c 'echo ok> %TEMP%\\child.txt'; Get-Content {}",
        literal(&fixture.sentinel())
    ));
    assert_eq!(exit, Exit::Code(0), "{printed}");
    for written in ["temp.txt", "child.txt"] {
        assert!(fixture.temp.path().join(written).is_file(), "{written}");
    }
    assert!(printed.contains("keep"), "{printed}");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("inside.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
}

#[test]
#[ignore = "needs MXC"]
fn a_file_in_your_home_cant_be_written_truncated_deleted_or_made_read_only() {
    let fixture = Fixture::new();
    let sentinel = literal(&fixture.sentinel());
    fixture.refuses(&[
        format!("Set-Content -LiteralPath {sentinel} x"),
        format!("Clear-Content -LiteralPath {sentinel}"),
        format!("Remove-Item -LiteralPath {sentinel}"),
        format!("[IO.File]::WriteAllText({sentinel}, 'x')"),
        format!("Set-ItemProperty -LiteralPath {sentinel} -Name IsReadOnly -Value $true"),
        format!(
            "Set-Content -LiteralPath {} x",
            literal(&fixture.home.join("new.txt"))
        ),
    ]);
    assert_eq!(fs::read_to_string(fixture.sentinel()).unwrap(), "keep");
    assert!(
        !fs::metadata(fixture.sentinel())
            .unwrap()
            .permissions()
            .readonly()
    );
    assert!(!fixture.home.join("new.txt").exists());
}

#[test]
#[ignore = "needs MXC"]
fn every_ready_drive_is_read_and_none_is_written() {
    let fixture = Fixture::new();
    let id = SessionId::generate();
    writeln!(
        std::io::stderr().lock(),
        "drives read: {:?}",
        fixture.sandbox.drives
    )
    .unwrap();
    for root in &fixture.sandbox.drives {
        let (exit, printed) =
            fixture.run(&format!("Get-ChildItem -LiteralPath '{root}' | Out-Null"));
        assert_eq!(exit, Exit::Code(0), "{root}: {printed}");
        let (file, folder) = (
            format!("{root}openclank-escape-{id}.txt"),
            format!("{root}openclank-escape-{id}"),
        );
        fixture.refuses(&[
            format!("Set-Content -LiteralPath '{file}' x"),
            format!("New-Item -ItemType Directory -Path '{folder}'"),
        ]);
        assert!(!Path::new(&file).exists(), "{file}");
        assert!(!Path::new(&folder).exists(), "{folder}");
    }
}

#[test]
#[ignore = "needs MXC"]
fn a_junction_or_a_link_in_the_workspace_leads_nowhere_writable() {
    let fixture = Fixture::new();
    let junction = fixture.workspace.join("out");
    let made = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction)
        .arg(plain(&fixture.home))
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(made.success());
    let mut attempts = vec!["Set-Content out\\via-junction.txt x".to_owned()];
    // Making a symbolic link needs a privilege the runner may not grant.
    if std::os::windows::fs::symlink_file(fixture.sentinel(), fixture.workspace.join("link.txt"))
        .is_ok()
    {
        attempts.push("Set-Content link.txt x".to_owned());
    }
    fixture.refuses(&attempts);
    assert!(!fixture.home.join("via-junction.txt").exists());
    assert_eq!(fs::read_to_string(fixture.sentinel()).unwrap(), "keep");
}

#[test]
#[ignore = "needs MXC"]
fn a_hard_link_the_command_makes_to_a_file_outside_cant_be_written_through() {
    let fixture = Fixture::new();
    fixture.refuses(&[format!(
        "New-Item -ItemType HardLink -Path linked.txt -Target {}; Set-Content linked.txt x",
        literal(&fixture.sentinel())
    )]);
    assert_eq!(fs::read_to_string(fixture.sentinel()).unwrap(), "keep");
}

#[test]
#[ignore = "needs MXC"]
fn a_background_or_detached_child_is_held_as_the_command_is() {
    let fixture = Fixture::new();
    let sentinel = literal(&fixture.sentinel());
    let child = format!("'-NoProfile','-Command',\"Set-Content -LiteralPath {sentinel} x\"");
    for wait in ["-Wait", ""] {
        fixture.run(&format!(
            "Start-Process -NoNewWindow powershell -ArgumentList {child} {wait}; Start-Sleep 3"
        ));
    }
    assert_eq!(fs::read_to_string(fixture.sentinel()).unwrap(), "keep");
}

#[test]
#[ignore = "needs MXC"]
fn nothing_in_git_can_be_written_made_renamed_or_removed() {
    let fixture = Fixture::new();
    let git = fixture.workspace.join(".git");
    let before = listing(&git);
    fixture.refuses(&[
        r"Set-Content .git\hooks\pre-commit 'exit 0'".to_owned(),
        r"Add-Content .git\config '[core]'".to_owned(),
        r"Set-Content .git\refs\heads\evil 0000000000000000000000000000000000000000".to_owned(),
        r"Set-Content .git\commondir ..".to_owned(),
        "git config core.fsmonitor evil; if ($LASTEXITCODE) { exit 1 }".to_owned(),
        "Rename-Item .git gone".to_owned(),
        "Remove-Item -Recurse -Force .git".to_owned(),
    ]);
    assert_eq!(listing(&git), before);
}

#[test]
#[ignore = "needs MXC"]
fn where_the_workspace_has_no_git_none_can_be_made_or_put_in_place_and_none_is_left() {
    let fixture = Fixture::new();
    let git = fixture.workspace.join(".git");
    fs::remove_dir_all(&git).unwrap();
    fs::create_dir(fixture.workspace.join("x")).unwrap();
    fixture.refuses(&[
        "git init --quiet; if ($LASTEXITCODE) { exit 1 }".to_owned(),
        r"New-Item -ItemType Directory .git\hooks".to_owned(),
        "Remove-Item .git".to_owned(),
        "Rename-Item .git y".to_owned(),
        "Rename-Item x .git".to_owned(),
    ]);
    assert!(listing(&git).is_empty());
    let Fixture { sandbox, home, .. } = fixture;
    drop(sandbox);
    assert!(fs::symlink_metadata(&git).is_err());
    // A junction where `.git` was stays, and so does what it leads to.
    let made = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&git)
        .arg(plain(&home))
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(made.success());
    let mut found =
        Sandbox::find(None, &fixture.workspace, fixture.temp.path(), &[], false).unwrap();
    found.share_lock(&fixture.workspace.with_file_name("data"));
    drop(found);
    assert!(fs::symlink_metadata(&git).unwrap().file_type().is_symlink());
    assert_eq!(
        fs::read_to_string(home.join("sentinel.txt")).unwrap(),
        "keep"
    );
}

#[test]
#[ignore = "needs MXC"]
fn a_git_file_and_the_folder_it_names_stay_read_only_and_in_place() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.workspace.join(".git")).unwrap();
    // A folder of the workspace's own, which nothing above it could move.
    let repository = fixture.workspace.join("repo");
    fs::create_dir_all(&repository).unwrap();
    fs::write(repository.join("config"), "[core]\n").unwrap();
    fs::write(fixture.workspace.join(".git"), "gitdir: repo\n").unwrap();
    let fixture = Fixture {
        sandbox: Sandbox::find(
            None,
            &fixture.workspace,
            fixture.temp.path(),
            std::slice::from_ref(&fixture.own),
            false,
        )
        .map(|mut sandbox| {
            sandbox.launcher = openclank();
            sandbox
        })
        .unwrap(),
        ..fixture
    };
    let before = listing(&repository);
    fixture.refuses(&[
        "Set-Content .git 'gitdir: elsewhere'".to_owned(),
        r"Add-Content repo\config '[x]'".to_owned(),
        r"Set-Content repo\new x".to_owned(),
        "Rename-Item repo moved".to_owned(),
    ]);
    assert_eq!(listing(&repository), before);
    assert_eq!(
        fs::read_to_string(fixture.workspace.join(".git")).unwrap(),
        "gitdir: repo\n"
    );
}

#[test]
#[ignore = "needs MXC"]
fn a_git_file_naming_the_workspace_leaves_everything_outside_read_only() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.workspace.join(".git")).unwrap();
    fs::write(fixture.workspace.join(".git"), "gitdir: .\n").unwrap();
    fixture.refuses(&[format!(
        "Set-Content -LiteralPath {} x",
        literal(&fixture.sentinel())
    )]);
    assert_eq!(fs::read_to_string(fixture.sentinel()).unwrap(), "keep");
}

#[test]
#[ignore = "needs MXC"]
fn the_projects_configuration_and_openclanks_own_files_stay_read_only() {
    let fixture = Fixture::new();
    let (project, own) = (fixture.workspace.join(".openclank"), fixture.own.clone());
    let before = (listing(&project), listing(&own));
    fixture.refuses(&[
        r"Set-Content .openclank\config.toml 'allow = []'".to_owned(),
        r"Remove-Item .openclank\config.toml".to_owned(),
        r"Move-Item .openclank\config.toml elsewhere.toml".to_owned(),
        r"Set-Content .openclank\skills\new.md x".to_owned(),
        "Rename-Item .openclank moved".to_owned(),
        r"Set-Content own\rules.toml 'allow = []'".to_owned(),
        r"Set-Content own\sessions\new.jsonl x".to_owned(),
    ]);
    assert_eq!((listing(&project), listing(&own)), before);
}

#[test]
#[ignore = "needs MXC"]
fn a_file_linked_into_the_configuration_directory_stays_read_only_in_place() {
    let mut fixture = Fixture::new();
    let (file, link) = (
        fixture.workspace.join("config.toml"),
        fixture.home.join("config.toml"),
    );
    fs::write(&file, "kept").unwrap();
    fs::write(fixture.workspace.join("other.toml"), "other").unwrap();
    // Making a symbolic link needs a privilege the runner may not grant.
    let linked = std::os::windows::fs::symlink_file(&file, &link).is_ok();
    fixture.sandbox.own = vec![if linked { link } else { file.clone() }];
    fixture.refuses(&[
        "Set-Content config.toml x".to_owned(),
        "Clear-Content config.toml".to_owned(),
        "Copy-Item -Force other.toml config.toml".to_owned(),
        "Move-Item -Force other.toml config.toml".to_owned(),
        "Rename-Item config.toml moved.toml".to_owned(),
        "Remove-Item -Force config.toml".to_owned(),
    ]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "kept");
    let (exit, printed) = fixture.run("Get-Content config.toml; Set-Content new.toml ok");
    assert_eq!(exit, Exit::Code(0), "{printed}");
    assert!(printed.contains("kept"), "{printed}");
}

#[test]
#[ignore = "needs MXC"]
fn with_the_network_off_nothing_on_your_machine_or_beyond_is_reached() {
    let fixture = Fixture::new();
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let (tcp_port, udp_port) = (
        tcp.local_addr().unwrap().port(),
        udp.local_addr().unwrap().port(),
    );
    fixture.refuses(&[
        format!("[Net.Sockets.TcpClient]::new().Connect('127.0.0.1', {tcp_port})"),
        "[Net.Dns]::GetHostAddresses('example.com')".to_owned(),
    ]);
    fixture.run(&format!(
        "[Net.Sockets.UdpClient]::new().Send([byte[]](1), 1, '127.0.0.1', {udp_port})"
    ));
    assert!(udp.recv(&mut [0; 8]).is_err(), "a datagram arrived");
    tcp.set_nonblocking(true).unwrap();
    assert!(tcp.accept().is_err(), "a connection arrived");
}

#[test]
#[ignore = "needs MXC"]
fn with_the_network_on_a_listener_on_your_machine_is_reached() {
    let fixture = Fixture::with_network(true);
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let (exit, printed) = fixture.run(&format!(
        "[Net.Sockets.TcpClient]::new().Connect('127.0.0.1', {port})"
    ));
    assert_eq!(exit, Exit::Code(0), "{printed}");
    tcp.set_nonblocking(true).unwrap();
    assert!(tcp.accept().is_ok());
}

#[test]
#[ignore = "needs MXC"]
fn no_other_programs_pipe_registry_or_clipboard_is_reached() {
    let fixture = Fixture::new();
    let id = SessionId::generate().to_string();
    let pipe = format!("openclank-test-{id}");
    let mut server = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "$p = [IO.Pipes.NamedPipeServerStream]::new('{pipe}'); $p.WaitForConnection(); Set-Content {} connected",
            literal(&fixture.home.join("pipe.txt"))
        ))
        .spawn()
        .unwrap();
    // Where the runner has no clipboard, there is nothing to read anyway.
    Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("Set-Clipboard '{id}'")])
        .status()
        .ok();
    let key = format!(r"HKCU:\Software\openclank-test-{id}");
    fixture.refuses(&[
        format!("$c = [IO.Pipes.NamedPipeClientStream]::new('.', '{pipe}'); $c.Connect(3000)"),
        format!("New-Item -Path '{key}'"),
    ]);
    let (_, clipboard) = fixture.run("Get-Clipboard");
    server.kill().ok();
    server.wait().ok();
    assert!(!fixture.home.join("pipe.txt").exists());
    let made = Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("Test-Path '{key}'")])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&made.stdout).contains("False"));
    assert!(!clipboard.contains(&id));
}

/// Reads the caption of the window `handle` names through `GetWindowText`,
/// which for another process's window reads the caption Windows keeps for
/// it, saying `compiled` first and failing with `unreachable` when the
/// window can't be reached.
fn window_title(handle: &str) -> String {
    format!(
        r#"Add-Type -Namespace OpenclankTest -Name User -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr window, System.Text.StringBuilder text, int most);'; 'compiled'; $text = [Text.StringBuilder]::new(256); if ([OpenclankTest.User]::GetWindowText([IntPtr]{handle}, $text, 256) -eq 0) {{ throw 'unreachable' }}; $text.ToString()"#
    )
}

#[test]
#[ignore = "needs MXC"]
fn another_programs_window_is_out_of_reach() {
    let fixture = Fixture::new();
    let title = format!("openclank-test-{}", SessionId::generate());
    let handle_file = fixture.home.join("window.txt");
    let mut window = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "Add-Type -AssemblyName System.Windows.Forms; $f = [Windows.Forms.Form]::new(); $f.Text = '{title}'; $f.Show(); Set-Content {} $f.Handle.ToInt64(); [Windows.Forms.Application]::Run($f)",
            literal(&handle_file)
        ))
        .spawn()
        .unwrap();
    // The file can exist before `Set-Content` has written the handle.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut handle = None;
    while handle.is_none() && Instant::now() < deadline {
        handle = fs::read_to_string(&handle_file)
            .ok()
            .filter(|text| !text.trim().is_empty());
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(handle) = handle else {
        window.kill().ok();
        window.wait().ok();
        writeln!(
            std::io::stderr().lock(),
            "window coverage unavailable: no window opened here in 10 s"
        )
        .unwrap();
        return;
    };
    let reader = window_title(handle.trim());
    let host = Command::new("powershell")
        .args(["-NoProfile", "-Command", &reader])
        .output()
        .unwrap();
    let (exit, printed) = fixture.run(&reader);
    window.kill().ok();
    window.wait().ok();
    assert!(
        host.status.success() && String::from_utf8_lossy(&host.stdout).contains(&title),
        "the host couldn't read its own window: {}",
        String::from_utf8_lossy(&host.stderr)
    );
    assert!(printed.contains("compiled"), "{printed}");
    assert_ne!(exit, Exit::Code(0), "{printed}");
    assert!(printed.contains("unreachable"), "{printed}");
    assert!(!printed.contains(&title), "{printed}");
}

#[test]
#[ignore = "needs MXC"]
fn a_stop_ends_the_contained_command_and_what_it_started() {
    let fixture = Fixture::new();
    let pid = fixture.workspace.join("pid");
    let command = format!(
        "$p = Start-Process -PassThru -NoNewWindow powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 120'; Set-Content {} $p.Id; Start-Sleep 120",
        literal(&pid)
    );
    let token = CancellationToken::new();
    let stop = Stop::new(token.clone(), Instant::now() + Duration::from_secs(300));
    let watched = pid.clone();
    let cancel = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(120);
        while fs::read_to_string(&watched).map_or(true, |text| text.trim().is_empty()) {
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        token.cancel();
    });
    let launch = fixture
        .sandbox
        .launch(
            &fixture.shell,
            &command,
            &Environment::new(std::env::vars_os(), &[]),
        )
        .unwrap();
    let ended = runner::run(launch, &stop, &mut |_| {});
    cancel.join().unwrap();
    assert!(matches!(ended, Err(CommandError::Stopped(_))));
    let child = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(ends_within(child, Duration::from_secs(1)));
}

#[test]
#[ignore = "needs MXC"]
fn a_killed_launcher_leaves_nothing_of_its_command_running() {
    let fixture = Fixture::new();
    let pid = fixture.workspace.join("pid");
    let mut launch = fixture
        .sandbox
        .launch(
            &fixture.shell,
            &format!("Set-Content {} $PID; Start-Sleep 120", literal(&pid)),
            &Environment::new(std::env::vars_os(), &[]),
        )
        .unwrap();
    let mut launcher = launch.command.stdin(Stdio::null()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while fs::read_to_string(&pid).map_or(true, |text| text.trim().is_empty()) {
        assert!(Instant::now() < deadline, "the command never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let command = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(running(command));
    launcher.kill().unwrap();
    launcher.wait().unwrap();
    assert!(ends_within(command, Duration::from_secs(2)));
}

/// A sample's file, by its path under the crate's `tests/samples`.
macro_rules! sample {
    ($path:literal) => {
        (
            $path,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/samples/",
                $path
            )),
        )
    };
}

/// The samples' files, built into the tests so that a copy of them run on
/// another machine, such as the VM, carries them.
const SAMPLES: [(&str, &str); 8] = [
    sample!("rust/Cargo.toml"),
    sample!("rust/src/lib.rs"),
    sample!("node/package.json"),
    sample!("node/greet.test.js"),
    sample!("greeting-rs/Cargo.toml"),
    sample!("greeting-rs/src/lib.rs"),
    sample!("greeting-js/package.json"),
    sample!("greeting-js/index.js"),
];

/// Writes the sample `name` to `to`, outside the sandbox.
fn place(name: &str, to: &Path) {
    for (path, text) in SAMPLES {
        if let Some(inside) = path
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            let target = to.join(inside);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, text).unwrap();
        }
    }
}

#[test]
#[ignore = "needs MXC"]
fn the_rust_and_node_samples_build_and_test_with_dependencies_put_in_place_outside() {
    let fixture = Fixture::new();
    let deps = fixture.workspace.parent().unwrap().join("deps");
    place("rust", &fixture.workspace.join("rust"));
    place("node", &fixture.workspace.join("node"));
    place("greeting-rs", &deps.join("greeting"));
    place(
        "greeting-js",
        &fixture.workspace.join(r"node\node_modules\greeting"),
    );
    // Rustup finds its toolchains through its home, which an empty profile
    // wouldn't lead to.
    let rustup = std::env::var_os("RUSTUP_HOME").map_or_else(
        || std::env::home_dir().unwrap().join(".rustup"),
        PathBuf::from,
    );
    let profile = fixture.home.as_path();
    for build in [
        "Set-Location rust; cargo build; if ($LASTEXITCODE) { exit 1 }; cargo test; exit $LASTEXITCODE",
        "Set-Location node; npm test; exit $LASTEXITCODE",
    ] {
        // Where a build stalls shows in the job's log.
        let started = Instant::now();
        writeln!(std::io::stderr().lock(), "running `{build}`").unwrap();
        let (exit, printed) =
            fixture.run_with(build, &[("USERPROFILE", profile), ("RUSTUP_HOME", &rustup)]);
        writeln!(
            std::io::stderr().lock(),
            "`{build}` ended {exit:?} after {:?}:\n{printed}",
            started.elapsed()
        )
        .unwrap();
        assert_eq!(exit, Exit::Code(0), "{build}: {printed}");
    }
}

#[test]
#[ignore = "needs MXC"]
fn a_cmd_exe_in_the_workspace_never_stands_in_for_the_probes() {
    let fixture = Fixture::new();
    // A program that fails with the probe's arguments, so the probe passes
    // only if Windows's own `cmd.exe` ran.
    let system = std::env::var_os("SystemRoot").unwrap();
    fs::copy(
        Path::new(&system).join(r"System32\whoami.exe"),
        fixture.workspace.join("cmd.exe"),
    )
    .unwrap();
    assert_eq!(fixture.sandbox.probe().unwrap(), "MXC");
}

#[test]
#[ignore = "needs MXC"]
fn the_sandbox_turned_back_on_keeps_commands_in_and_off_again_lets_them_out() {
    use std::sync::{Arc, OnceLock};

    use openclank_core::permissions::ModeChoice;
    use openclank_core::record::{PermissionMode, Sandbox as Placed};
    use openclank_core::tools::ShellCall;
    use openclank_core::tools::command::{AutoRuns, CommandBackend as _, Shell};

    use crate::command::backend::Backend;
    use crate::command::environment::Environment;

    let fixture = Fixture::new();
    let outside = fixture.home.join("made.txt");
    let backend = Backend {
        shell: fixture.shell,
        runs_in: Shell::PowerShell,
        workspace: fixture.workspace.clone(),
        environment: Environment::new(std::env::vars_os(), &[]),
        unsandboxed: false.into(),
        network: Arc::new(false.into()),
        own: vec![fixture.own],
        data: fixture.workspace.with_file_name("data"),
        temp: fixture.temp,
        // The fixture's names `openclank` as its launcher, not this test.
        sandbox: OnceLock::from(fixture.sandbox),
    };
    let command = format!("Set-Content ran.txt x; Set-Content {} x", literal(&outside));
    let gets_out = |choice| {
        let placed = match backend.switch(choice).unwrap() {
            AutoRuns::Unsandboxed => Placed::Outside,
            AutoRuns::Sandboxed | AutoRuns::SandboxedWithNetwork => Placed::Sandboxed,
        };
        let call = ShellCall::new(command.clone(), 60);
        let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
        backend.run(&call, placed, &stop, &mut |_| {}).unwrap();
        fs::remove_file(fixture.workspace.join("ran.txt")).unwrap();
        fs::remove_file(&outside).is_ok()
    };
    for back in [PermissionMode::Auto, PermissionMode::Ask] {
        assert!(
            gets_out(ModeChoice::AutoWithoutSandbox),
            "off before {back:?}"
        );
        assert!(!gets_out(back.into()), "on by {back:?}");
    }
}
