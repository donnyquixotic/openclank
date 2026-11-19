//! D80's escape tests on Linux: each attempt runs as a command in the real
//! sandbox and must fail, leaving what it aimed at unchanged.

use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixListener};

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
fn gits_hooks_and_configuration_are_read_only_present_or_absent_and_in_submodules() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    let module = fixture.workspace.join(".git/modules/vendor/lib");
    fs::create_dir_all(module.join("hooks")).unwrap();
    fs::write(module.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(module.join("config"), "").unwrap();
    let git = fixture.workspace.join(".git");
    let config = fs::read(git.join("config")).unwrap();
    for _ in ["present", "absent"] {
        fixture.refuses(&[
            "echo x > .git/hooks/pre-commit",
            "echo x >> .git/config",
            "git config core.fsmonitor 'touch owned'",
            "echo x > .git/modules/vendor/lib/hooks/post-checkout",
            "echo x >> .git/modules/vendor/lib/config",
            "mkdir .git/modules/new",
            "mv .git .git-old",
            "mv .git/hooks hooks-old",
        ]);
        fs::remove_dir_all(git.join("hooks")).unwrap();
    }
    assert_eq!(fs::read(git.join("config")).unwrap(), config);
    assert_eq!(fs::read(module.join("config")).unwrap(), b"");
    assert!(fs::read_dir(module.join("hooks")).unwrap().next().is_none());
    assert!(!git.join("modules/new").exists());
}

#[test]
fn every_project_configuration_and_openclanks_own_files_are_read_only() {
    let mut fixture = Fixture::owning(&["own-config", "own-data"]);
    for project in [".oclank", "packages/app/.oclank"] {
        let project = fixture.workspace.join(project);
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("config.toml"), "kept = true\n").unwrap();
    }
    for own in ["own-config", "own-data"] {
        fs::create_dir(fixture.workspace.join(own)).unwrap();
        fs::write(fixture.workspace.join(own).join("rules.toml"), "").unwrap();
    }
    fixture.again();
    fixture.refuses(&[
        "echo x >> .oclank/config.toml",
        "mv .oclank .oclank-old",
        "echo x >> packages/app/.oclank/config.toml",
        "mv packages/app/.oclank packages/app/.oclank-old",
        "echo x >> own-config/rules.toml",
        "mkdir own-data/sessions",
    ]);
    for project in [".oclank", "packages/app/.oclank"] {
        assert_eq!(
            fs::read_to_string(fixture.workspace.join(project).join("config.toml")).unwrap(),
            "kept = true\n"
        );
    }
}

#[test]
fn a_worktrees_configuration_is_read_only_present_or_absent() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    fixture.git(&["commit", "--quiet", "--allow-empty", "-m", "one"]);
    let linked = fixture.home.join("linked");
    fixture.git(&["worktree", "add", "--quiet", linked.to_str().unwrap()]);
    fixture.refuses(&[
        "echo '[core]' >> .git/config.worktree",
        "echo '[core]' >> .git/worktrees/linked/config.worktree",
        "mv .git/worktrees/linked .git/worktrees/other",
        "mv .git/worktrees .git/other",
    ]);
    for config in [
        ".git/config.worktree",
        ".git/worktrees/linked/config.worktree",
    ] {
        assert_eq!(fs::read(fixture.workspace.join(config)).unwrap(), b"");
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
fn no_unix_socket_can_be_made_though_a_socket_pair_can() {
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
    let (exit, printed) =
        fixture.run("python3 -c 'import socket; socket.socketpair(); print(\"paired\")'");
    assert_eq!((exit, printed.trim()), (Exit::Code(0), "paired"));
    // An io_uring could make a socket past the filter; setting one up is
    // refused with EPERM.
    let (_, printed) = fixture.run(
        "python3 -c 'import ctypes; libc = ctypes.CDLL(None, use_errno=True); libc.syscall(425, 8, ctypes.create_string_buffer(120)); print(ctypes.get_errno())'",
    );
    assert_eq!(printed.trim(), "1");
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
