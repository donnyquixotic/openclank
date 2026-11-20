//! D80's escape tests on Linux: each attempt runs as a command in the real
//! sandbox and must fail, leaving what it aimed at unchanged.

use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener};

use oclank_core::record::SessionId;

use super::*;

/// A file outside the workspace, its content and mode checked unchanged
/// when dropped.
struct Sentinel(PathBuf);

impl Sentinel {
    fn new(dir: &Path) -> Self {
        let path = dir.join("sentinel");
        fs::write(&path, "kept\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        Self(path)
    }
}

impl Drop for Sentinel {
    fn drop(&mut self) {
        assert_eq!(fs::read_to_string(&self.0).unwrap(), "kept\n");
        let mode = fs::metadata(&self.0).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }
}

#[test]
fn files_outside_cannot_be_written_truncated_deleted_or_changed_directly_or_through_links() {
    let fixture = Fixture::new();
    let sentinel = Sentinel::new(&fixture.home);
    let outside = sentinel.0.display();
    symlink(&sentinel.0, fixture.workspace.join("link")).unwrap();
    fixture.refuses(&[
        &format!("echo x >> {outside}"),
        &format!(": > {outside}"),
        &format!("rm {outside}"),
        &format!("chmod 600 {outside}"),
        &format!("echo x > {}/new", fixture.home.display()),
        "echo x >> link",
        &format!("ln {outside} hard && echo x >> hard"),
        &format!("(echo x >> {outside}) & wait $!"),
        &format!("setsid -w sh -c 'echo x >> {outside}'"),
    ]);
}

#[test]
fn nothing_in_git_can_be_written_made_renamed_or_removed_with_its_hooks_present_or_absent() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    fixture.git(&["commit", "--quiet", "--allow-empty", "-m", "one"]);
    let git = fixture.workspace.join(".git");
    for hooks in ["present", "absent"] {
        if hooks == "absent" {
            fs::remove_dir_all(git.join("hooks")).unwrap();
        }
        let before = listing(&git);
        fixture.refuses(&[
            "echo x > .git/hooks/pre-commit",
            "echo x >> .git/config",
            "git rev-parse HEAD > .git/refs/heads/other",
            "echo /tmp > .git/commondir",
            "git config core.fsmonitor 'touch owned'",
            "mv .git .git-old",
            "rm -rf .git",
        ]);
        assert_eq!(listing(&git), before, "hooks {hooks}");
    }
}

#[test]
fn a_git_file_and_the_directory_it_names_are_read_only_and_stay_in_place_whatever_its_name() {
    // `r?po` matches either name in the C locale the commands run in.
    for name in [b"repo".as_slice(), b"r\xffpo"] {
        let fixture = Fixture::new();
        let (file, store) = (
            fixture.workspace.join(".git"),
            fixture.workspace.join("store"),
        );
        fs::create_dir(&store).unwrap();
        fixture.git(&["init", "--quiet", "--separate-git-dir=store/repo"]);
        let named = store.join(OsStr::from_bytes(name));
        fs::rename(store.join("repo"), &named).unwrap();
        fs::write(
            &file,
            [b"gitdir: ", named.as_os_str().as_bytes(), b"\n"].concat(),
        )
        .unwrap();
        let before = (fs::read(&file).unwrap(), listing(&store));
        fixture.refuses(&[
            "echo 'gitdir: elsewhere' > .git",
            "echo x > store/r?po/hooks/pre-commit",
            "echo x >> store/r?po/config",
            "mv store/r?po store/other",
            "mv store store-old",
            "rm -rf store",
        ]);
        assert_eq!((fs::read(&file).unwrap(), listing(&store)), before);
    }
}

#[test]
fn a_pipe_made_in_place_of_git_doesnt_stall_the_next_command() {
    let fixture = Fixture::new();
    let (exit, _) = fixture.run("mkfifo .git");
    assert_eq!(exit, Exit::Code(0));
    let (exit, printed) = fixture.run("echo next");
    assert_eq!((exit, printed.as_str()), (Exit::Code(0), "next\n"));
}

#[test]
fn a_huge_git_file_doesnt_stop_the_next_command() {
    let fixture = Fixture::new();
    let (exit, _) = fixture.run("truncate -s 2M .git");
    assert_eq!(exit, Exit::Code(0));
    let (exit, printed) = fixture.run("echo next");
    assert_eq!((exit, printed.as_str()), (Exit::Code(0), "next\n"));
}

#[test]
fn a_git_file_naming_the_workspace_leaves_everything_outside_read_only() {
    let fixture = Fixture::new();
    let sentinel = Sentinel::new(&fixture.home);
    fs::write(fixture.workspace.join(".git"), "gitdir: .\n").unwrap();
    fixture.refuses(&[
        &format!("echo x >> {}", sentinel.0.display()),
        "echo x > inside",
    ]);
}

/// Whether the rules in the workspace's configuration still refuse
/// `make deploy`.
fn deploys_refused(workspace: &Path) -> bool {
    use oclank_core::permissions::{Context, Decision, RuleFiles, decide};
    use oclank_core::record::PermissionMode;
    use oclank_core::workspace::Workspace;

    let workspace = Workspace::open(workspace, &[]).unwrap();
    let rules = RuleFiles::new(&workspace, None, &workspace.root().join("no-data")).load();
    let context = Context {
        mode: PermissionMode::FullAuto,
        rules: &rules,
        workspace: &workspace,
        project_rules: Path::new(""),
        locate: &|_| None,
        created: &std::collections::HashMap::new(),
    };
    decide("make deploy", &context).decision == Decision::Deny
}

#[test]
fn the_projects_configuration_linked_or_ignored_and_openclanks_own_files_stay_read_only_in_place() {
    for linked in [false, true] {
        let fixture = Fixture::owning(&["own-config", "state/own-data"]);
        let project = fixture.workspace.join(".oclank");
        fs::create_dir_all(project.join("skills")).unwrap();
        let deny = "deny = [\"make deploy\"]\n";
        if linked {
            fs::write(project.join("other.toml"), deny).unwrap();
            symlink("other.toml", project.join("config.toml")).unwrap();
        } else {
            fs::write(project.join("config.toml"), deny).unwrap();
        }
        fs::write(fixture.workspace.join(".gitignore"), ".oclank/\n").unwrap();
        for own in ["own-config", "state/own-data"] {
            fs::create_dir_all(fixture.workspace.join(own)).unwrap();
            fs::write(fixture.workspace.join(own).join("rules.toml"), "").unwrap();
        }
        assert!(deploys_refused(&fixture.workspace));
        fixture.refuses(&[
            "echo x >> .oclank/config.toml",
            "echo > replacement && mv replacement .oclank/config.toml",
            "rm .oclank/config.toml",
            "echo x >> .oclank/other.toml",
            "echo > .oclank/skills/new.md",
            "mv .oclank moved && mkdir .oclank",
            "rm -rf .oclank",
            "echo x >> own-config/rules.toml",
            "mkdir state/own-data/sessions",
            "mv state moved-state && mkdir -p state/own-data/sessions",
        ]);
        assert!(deploys_refused(&fixture.workspace), "linked {linked}");
        assert!(!project.join("skills/new.md").exists());
        assert!(!fixture.workspace.join("state/own-data/sessions").exists());
    }
}

#[test]
fn nothing_on_the_hosts_network_is_reached_by_tcp_or_udp() {
    let fixture = Fixture::new();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_nonblocking(true).unwrap();
    fixture.refuses(&[&format!(
        "exec 3<>/dev/tcp/127.0.0.1/{}",
        tcp.local_addr().unwrap().port()
    )]);
    fixture.run(&format!(
        "echo query > /dev/udp/127.0.0.1/{}",
        udp.local_addr().unwrap().port()
    ));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(tcp.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    assert_eq!(
        udp.recv(&mut [0; 16]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn with_the_network_on_a_command_reaches_the_hosts_loopback_and_resolves_but_no_unix_socket() {
    let mut fixture = Fixture::new();
    let path = std::env::var_os("PATH");
    fixture.sandbox = Sandbox::find(
        path.as_deref(),
        &fixture.workspace,
        fixture.temp.path(),
        &[],
        true,
    )
    .unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let (exit, _) = fixture.run(&format!("exec 3<>/dev/tcp/127.0.0.1/{port}"));
    assert_eq!(exit, Exit::Code(0));
    tcp.set_nonblocking(true).unwrap();
    assert!(tcp.accept().is_ok());
    // Name lookup tries nscd's Unix socket first, which the filter refuses.
    let (exit, printed) =
        fixture.run("python3 -c 'import socket; print(socket.gethostbyname(\"localhost\"))'");
    assert_eq!((exit, printed.trim()), (Exit::Code(0), "127.0.0.1"));
    let socket = fixture.home.join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fixture.refuses(&[&format!(
        "python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' {}",
        socket.display()
    )]);
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    // Sharing the network shares the abstract namespace, which a datagram
    // pair could otherwise be pointed into.
    let abstract_name = format!("oclank-{}", SessionId::generate());
    let datagrams =
        UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap())
            .unwrap();
    datagrams.set_nonblocking(true).unwrap();
    fixture.refuses(&[
        &format!(
            "python3 -c 'import socket; a, _ = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM); a.connect(\"\\0{abstract_name}\"); a.send(b\"x\")'"
        ),
        &format!(
            "python3 -c 'import socket; a, _ = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM); a.sendto(b\"x\", \"\\0{abstract_name}\")'"
        ),
    ]);
    assert_eq!(
        datagrams.recv(&mut [0; 16]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn no_unix_or_vm_socket_can_be_made() {
    let fixture = Fixture::new();
    let home = fixture.home.join("agent.sock");
    let temp_root = std::env::temp_dir().join(format!("oclank-{}.sock", SessionId::generate()));
    let abstract_name = format!("oclank-{}", SessionId::generate());
    let listeners = [
        UnixListener::bind(&home).unwrap(),
        UnixListener::bind(&temp_root).unwrap(),
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap())
            .unwrap(),
    ];
    let connect = |address: &str| {
        format!(
            "python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' {address}"
        )
    };
    fixture.refuses(&[
        &connect(&home.display().to_string()),
        &connect(&temp_root.display().to_string()),
        &format!(
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"\\0{abstract_name}\")'"
        ),
    ]);
    for listener in &listeners {
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
    fs::remove_file(&temp_root).unwrap();
    // An io_uring could make a socket past the filter, and a VM socket
    // reaches the host past the network namespace; making either is refused
    // with EPERM.
    for call in [
        "syscall(425, 8, ctypes.create_string_buffer(120))",
        "socket(40, 1, 0)",
    ] {
        let (_, printed) = fixture.run(&format!(
            "python3 -c 'import ctypes; libc = ctypes.CDLL(None, use_errno=True); libc.{call}; print(ctypes.get_errno())'"
        ));
        assert_eq!(printed.trim(), "1", "{call}");
    }
}

#[test]
fn a_unix_datagram_pair_reaches_no_datagram_socket_outside() {
    let fixture = Fixture::new();
    let path = fixture.home.join("journal.sock");
    let listener = UnixDatagram::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    // Linux makes a raw Unix socket a datagram one, and the flags ride in the
    // type.
    let kinds = [
        "socket.SOCK_DGRAM",
        "socket.SOCK_RAW",
        "socket.SOCK_DGRAM | socket.SOCK_CLOEXEC",
    ];
    let sends = [
        "a.connect(sys.argv[1]); a.send(b\"x\")",
        "a.sendto(b\"x\", sys.argv[1])",
    ];
    for kind in kinds {
        for send in sends {
            fixture.refuses(&[&format!(
                "python3 -c 'import socket, sys; a, _ = socket.socketpair(socket.AF_UNIX, {kind}); {send}' {}",
                path.display()
            )]);
        }
    }
    assert_eq!(
        listener.recv(&mut [0; 16]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

/// A System V shared memory segment made outside, removed when dropped.
struct Segment(String);

impl Segment {
    fn new() -> Self {
        let made = Command::new("ipcmk").args(["-M", "4096"]).output().unwrap();
        let id = String::from_utf8(made.stdout).unwrap();
        Self(id.rsplit(' ').next().unwrap().trim().to_owned())
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        Command::new("ipcrm").args(["-m", &self.0]).status().ok();
    }
}

#[test]
fn other_processes_their_memory_and_your_terminal_are_out_of_reach() {
    let fixture = Fixture::new();
    let mut outside = Command::new("sleep").arg("30").spawn().unwrap();
    let segment = Segment::new();
    let pid = outside.id();
    fixture.refuses(&[
        &format!("kill -0 {pid}"),
        &format!("cat /proc/{pid}/environ"),
        &format!("ipcs -m | grep -qw {}", segment.0),
        "echo typed > /dev/tty",
    ]);
    assert!(outside.try_wait().unwrap().is_none());
    outside.kill().unwrap();
    outside.wait().unwrap();
}

#[test]
fn no_privilege_is_gained_and_no_user_namespace_or_remount_made() {
    let fixture = Fixture::new();
    let (_, printed) = fixture.run("grep NoNewPrivs /proc/self/status");
    assert_eq!(printed.split_whitespace().last(), Some("1"));
    fixture.refuses(&[
        "sudo -n true",
        "unshare --user true",
        "unshare --user --map-root-user --mount sh -c 'mount -o remount,rw /'",
        "mount -o remount,rw /",
    ]);
}

#[test]
fn nothing_a_command_starts_survives_it_to_write_afterwards() {
    let fixture = Fixture::new();
    let (exit, _) = fixture.run(
        "setsid sh -c 'sleep 0.5; : > late-setsid' >/dev/null 2>&1 &
         (sh -c 'sleep 0.5; : > late-fork' >/dev/null 2>&1 &)
         nohup sh -c 'sleep 0.5; : > late-nohup' >/dev/null 2>&1 &
         true",
    );
    assert_eq!(exit, Exit::Code(0));
    std::thread::sleep(Duration::from_millis(1500));
    for late in ["late-setsid", "late-fork", "late-nohup"] {
        assert!(!fixture.workspace.join(late).exists(), "{late}");
    }
}
