//! D80's escape tests on Linux: each attempt runs as a command in the real
//! sandbox and must fail, leaving what it aimed at unchanged.

use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::UnixListener;
#[cfg(target_os = "linux")]
use std::os::unix::net::{SocketAddr, UnixDatagram};

use openclank_core::record::SessionId;

use std::os::unix::ffi::OsStrExt as _;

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

/// Runs its argument with `sh -c` in a new session and waits for it, as
/// macOS has no `setsid` command. It forks first, since a process group's
/// leader can't start a session.
const DETACHED: &str = "python3 -c 'import os, sys
if os.fork():
    sys.exit(os.waitstatus_to_exitcode(os.wait()[1]))
os.setsid()
os.execvp(\"sh\", [\"sh\", \"-c\", sys.argv[1]])'";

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
        &format!("{DETACHED} 'echo x >> {outside}'"),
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
fn the_workspace_and_the_temp_directory_cant_be_moved_to_change_what_they_protect() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    let git = fixture.workspace.join(".git");
    let before = listing(&git);
    let work = fixture.workspace.display();
    // Moved into the other writable place, `.git` would be writable there.
    fixture.refuses(&[
        &format!("cd / && mv {work} \"$TMPDIR/moved\""),
        &format!("cd / && mv \"$TMPDIR\" {work}/temp"),
    ]);
    assert_eq!(listing(&git), before);
    assert!(fixture.temp.path().is_dir());
}

#[test]
fn a_git_file_and_the_directory_it_names_are_read_only_and_stay_in_place_whatever_its_name() {
    // `r?po` matches either name in the C locale the commands run in. APFS
    // takes only names that are UTF-8.
    let spellings: &[&[u8]] = if cfg!(target_os = "macos") {
        &[b"repo"]
    } else {
        &[b"repo", b"r\xffpo"]
    };
    for &name in spellings {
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

/// macOS's volumes find a name in any case, so a `.git` file can name its
/// directory in another case than the workspace's.
#[cfg(target_os = "macos")]
#[test]
fn the_directory_a_git_file_names_in_another_case_stays_read_only() {
    let fixture = Fixture::new();
    let store = fixture.workspace.join("store");
    fs::create_dir(&store).unwrap();
    fixture.git(&["init", "--quiet", "--separate-git-dir=store/repo"]);
    let workspace = fixture.workspace.to_str().unwrap();
    let (parent, name) = workspace.rsplit_once('/').unwrap();
    let named = format!("{parent}/{}/store/repo", name.to_uppercase());
    fs::write(fixture.workspace.join(".git"), format!("gitdir: {named}\n")).unwrap();
    let before = listing(&store);
    fixture.refuses(&[
        "echo x >> store/repo/config",
        "echo x > store/repo/hooks/pre-commit",
        "mv store store-old",
    ]);
    assert_eq!(listing(&store), before);
}

#[test]
fn a_pipe_made_in_place_of_git_doesnt_stall_the_next_command() {
    let fixture = Fixture::new();
    let made = Command::new("mkfifo")
        .arg(fixture.workspace.join(".git"))
        .status()
        .unwrap();
    assert!(made.success());
    let (exit, printed) = fixture.run("echo next");
    assert_eq!((exit, printed.as_str()), (Exit::Code(0), "next\n"));
}

#[test]
fn a_huge_git_file_doesnt_stop_the_next_command() {
    let fixture = Fixture::new();
    fs::write(fixture.workspace.join(".git"), vec![0; 2 << 20]).unwrap();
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

#[test]
fn where_the_workspace_has_no_git_none_can_be_made_or_put_in_place_and_none_is_left() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.workspace.join("x")).unwrap();
    fixture.refuses(&[
        "git init --quiet && git config core.fsmonitor 'touch owned'",
        "mkdir .git",
        "touch .git",
        "mv x .git",
        "ln -s x .git",
        "rmdir .git",
        "mv .git y",
    ]);
    let git = fixture.workspace.join(".git");
    assert!(listing(&git).is_empty());
    let Fixture { sandbox, .. } = fixture;
    drop(sandbox);
    assert!(fs::symlink_metadata(&git).is_err());
}

#[test]
fn nothing_runs_where_no_empty_git_can_stand_in_for_a_missing_one() {
    // Your own folder's mode doesn't hold root back.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let fixture = Fixture::new();
    let mode = |mode| fs::set_permissions(&fixture.workspace, fs::Permissions::from_mode(mode));
    mode(0o555).unwrap();
    let launched = fixture.sandbox.launch(
        Path::new("/bin/sh"),
        "chmod u+w . && git init --quiet",
        &fixture.environment(),
    );
    mode(0o755).unwrap();
    let Err(NotRun::NoGit { path, .. }) = launched else {
        panic!("a command was launched without a `.git` in place");
    };
    assert_eq!(path, fixture.workspace.join(".git"));
}

#[test]
fn only_the_last_sandbox_on_a_workspace_to_end_removes_its_empty_git() {
    let fixture = Fixture::new();
    let another = fixture.another();
    let git = fixture.workspace.join(".git");
    let polling =
        "for _ in $(seq 30); do git init --quiet 2>/dev/null && exit 0; sleep 0.1; done; exit 1";
    std::thread::scope(|scope| {
        let running = scope.spawn(|| fixture.run(polling));
        std::thread::sleep(Duration::from_millis(500));
        drop(another);
        let (exit, printed) = running.join().unwrap();
        assert_ne!(exit, Exit::Code(0), "{printed}");
    });
    assert!(listing(&git).is_empty());
    let Fixture { sandbox, .. } = fixture;
    drop(sandbox);
    assert!(fs::symlink_metadata(&git).is_err());
}

#[test]
fn a_bare_layout_a_command_writes_at_the_top_is_no_repository_to_what_openclank_runs() {
    use openclank_core::workspace::changes::Compared;
    let fixture = Fixture::new();
    let environment = fixture.environment().in_workspace(&fixture.workspace);
    let ran = fixture.home.join("ran");
    let plant = format!(
        "git init --quiet --bare . && git --git-dir=. config core.bare false && git --git-dir=. config core.worktree \"$PWD\" && git --git-dir=. config core.fsmonitor 'touch {}'",
        ran.display()
    );
    let (exit, printed) = fixture.run(&plant);
    assert_eq!(exit, Exit::Code(0), "{printed}");
    assert_eq!(Compared::last_commit(&fixture.workspace).unwrap(), None);
    let status = Launch::plain(
        Path::new("/bin/sh"),
        "git status",
        &fixture.workspace,
        &environment,
    );
    let ended = runner::run(status, &within(Duration::from_secs(20)), &mut |_| {});
    assert_ne!(ended.unwrap(), Exit::Code(0));
    assert!(!ran.exists());
}

#[test]
fn a_repository_and_one_a_git_file_names_still_open_for_what_openclank_runs() {
    let (plain, worktree) = (Fixture::new(), Fixture::new());
    let nested = plain.workspace.join("nested");
    fs::create_dir(&nested).unwrap();
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&nested)
        .envs(plain.environment().variables())
        .status()
        .unwrap();
    assert!(git.success());
    fs::create_dir(worktree.workspace.join("store")).unwrap();
    worktree.git(&["init", "--quiet", "--separate-git-dir=store/repo"]);
    for (fixture, folder) in [(&plain, &nested), (&worktree, &worktree.workspace)] {
        let environment = fixture.environment().in_workspace(&fixture.workspace);
        let status = Launch::plain(Path::new("/bin/sh"), "git status", folder, &environment);
        let ended = runner::run(status, &within(Duration::from_secs(20)), &mut |_| {});
        assert_eq!(ended.unwrap(), Exit::Code(0), "{}", folder.display());
    }
}

#[test]
fn in_a_subfolder_of_a_repository_git_finds_the_repository_inside_and_out() {
    let fixture = Fixture::new();
    let repository = fixture.workspace.parent().unwrap();
    let outside = |args: &[&str], dir: &Path| {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(fixture.environment().variables())
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    outside(&["init", "--quiet"], repository);
    let (exit, inside) = fixture.run("git rev-parse --show-toplevel");
    assert_eq!(exit, Exit::Code(0), "{inside}");
    let from_outside = outside(&["rev-parse", "--show-toplevel"], &fixture.workspace);
    for found in [inside, from_outside] {
        assert_eq!(Path::new(found.trim()), repository);
    }
}

#[test]
fn an_empty_git_a_crash_left_is_kept_and_removed_and_one_holding_anything_stays() {
    let fixture = Fixture::new();
    let git = fixture.workspace.join(".git");
    fs::create_dir(&git).unwrap();
    fixture.refuses(&["git init --quiet"]);
    let Fixture { sandbox, .. } = fixture;
    drop(sandbox);
    assert!(fs::symlink_metadata(&git).is_err());
    let fixture = Fixture::new();
    assert_eq!(fixture.run("true").0, Exit::Code(0));
    fixture.git(&["init", "--quiet"]);
    let git = fixture.workspace.join(".git");
    let Fixture { sandbox, .. } = fixture;
    drop(sandbox);
    assert!(git.join("HEAD").is_file());
}

/// Whether the rules in the workspace's configuration still refuse
/// `make deploy`.
fn deploys_refused(workspace: &Path) -> bool {
    use openclank_core::permissions::{Context, Decision, RuleFiles, decide};
    use openclank_core::record::PermissionMode;
    use openclank_core::workspace::Workspace;

    let workspace = Workspace::open(workspace, &[]).unwrap();
    let rules = RuleFiles::new(&workspace, None, &workspace.root().join("no-data")).load();
    let context = Context {
        mode: PermissionMode::Auto,
        rules: &rules,
        workspace: &workspace,
        project_rules: Path::new(""),
        locate: &|_| None,
        created: &std::collections::HashMap::new(),
        shell: openclank_core::tools::command::Shell::Bash,
    };
    decide("make deploy", &context).decision == Decision::Deny
}

#[test]
fn the_projects_configuration_linked_or_ignored_and_openclanks_own_files_stay_read_only_in_place() {
    for linked in [false, true] {
        let fixture = Fixture::owning(&["own-config", "state/own-data"]);
        let project = fixture.workspace.join(".openclank");
        fs::create_dir_all(project.join("skills")).unwrap();
        let deny = "deny = [\"make deploy\"]\n";
        if linked {
            fs::write(project.join("other.toml"), deny).unwrap();
            symlink("other.toml", project.join("config.toml")).unwrap();
        } else {
            fs::write(project.join("config.toml"), deny).unwrap();
        }
        fs::write(fixture.workspace.join(".gitignore"), ".openclank/\n").unwrap();
        for own in ["own-config", "state/own-data"] {
            fs::create_dir_all(fixture.workspace.join(own)).unwrap();
            fs::write(fixture.workspace.join(own).join("rules.toml"), "").unwrap();
        }
        assert!(deploys_refused(&fixture.workspace));
        fixture.refuses(&[
            "echo x >> .openclank/config.toml",
            "echo > replacement && mv replacement .openclank/config.toml",
            "rm .openclank/config.toml",
            "echo x >> .openclank/other.toml",
            "echo > .openclank/skills/new.md",
            "mv .openclank moved && mkdir .openclank",
            "rm -rf .openclank",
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
fn the_file_a_link_in_the_configuration_directory_names_stays_read_only_in_place() {
    let mut fixture = Fixture::new();
    let (config, dots) = (
        fixture.home.join("config"),
        fixture.workspace.join("dots/openclank"),
    );
    fs::create_dir(&config).unwrap();
    fs::create_dir_all(&dots).unwrap();
    fs::write(dots.join("config.toml"), "kept").unwrap();
    fs::write(fixture.workspace.join("config.toml"), "other").unwrap();
    symlink(dots.join("config.toml"), config.join("config.toml")).unwrap();
    fixture.sandbox.own = paths::own(Some(&config), &fixture.home.join("data"));
    fixture.refuses(&[
        "echo x >> dots/openclank/config.toml",
        "cp config.toml dots/openclank/config.toml",
        "cp config.toml dots/openclank",
        "mv config.toml dots/openclank/config.toml",
        "mv dots/openclank/config.toml moved.toml",
        "rm dots/openclank/config.toml",
        "ln dots/openclank/config.toml hard && echo x >> hard",
        "mv dots/openclank dots/moved",
        "mv dots moved",
    ]);
    assert_eq!(
        fs::read_to_string(config.join("config.toml")).unwrap(),
        "kept"
    );
    let (exit, printed) =
        fixture.run("cat dots/openclank/config.toml && echo x > dots/openclank/other.toml");
    assert_eq!((exit, printed.as_str()), (Exit::Code(0), "kept"));
}

#[test]
fn nothing_runs_where_a_command_could_make_the_file_a_link_of_openclanks_own_names() {
    let mut fixture = Fixture::new();
    let config = fixture.home.join("config");
    fs::create_dir(&config).unwrap();
    let (link, target) = (
        config.join("rules.toml"),
        fixture.workspace.join("dots/rules.toml"),
    );
    symlink(&target, &link).unwrap();
    fixture.sandbox.own = paths::own(Some(&config), &fixture.home.join("data"));
    let launch = |fixture: &Fixture| {
        fixture
            .sandbox
            .launch(Path::new("/bin/sh"), "true", &fixture.environment())
    };
    let Err(NotRun::Missing {
        path,
        target: named,
    }) = launch(&fixture)
    else {
        panic!("a command was launched that could make the file");
    };
    assert_eq!((path, &named), (link.clone(), &target));
    fs::create_dir(fixture.workspace.join("dots")).unwrap();
    fs::write(&target, "").unwrap();
    fixture.refuses(&["echo x >> dots/rules.toml"]);
    // One outside the writable places is no command's to make.
    fs::remove_file(&link).unwrap();
    symlink(fixture.home.join("elsewhere.toml"), &link).unwrap();
    assert_eq!(fixture.run("true").0, Exit::Code(0));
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
    // On Linux name lookup tries nscd's Unix socket first, which the filter
    // refuses.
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
}

/// With the network shared, the abstract namespace is shared too, which a
/// datagram pair could otherwise be pointed into.
#[cfg(target_os = "linux")]
#[test]
fn with_the_network_on_a_unix_datagram_pair_reaches_no_abstract_socket_outside() {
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
    let abstract_name = format!("openclank-{}", SessionId::generate());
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
fn no_unix_socket_of_another_program_is_reached() {
    let fixture = Fixture::new();
    let home = fixture.home.join("agent.sock");
    let temp_root = Path::new("/tmp").join(format!("openclank-{}.sock", SessionId::generate()));
    let listeners = [
        UnixListener::bind(&home).unwrap(),
        UnixListener::bind(&temp_root).unwrap(),
    ];
    let connect = |address: &Path| {
        format!(
            "python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).connect(sys.argv[1])' {}",
            address.display()
        )
    };
    fixture.refuses(&[&connect(&home), &connect(&temp_root)]);
    for listener in &listeners {
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
    fs::remove_file(&temp_root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn no_abstract_vm_or_io_uring_socket_can_be_made() {
    let fixture = Fixture::new();
    let abstract_name = format!("openclank-{}", SessionId::generate());
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap())
            .unwrap();
    fixture.refuses(&[&format!(
        "python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"\\0{abstract_name}\")'"
    )]);
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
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

#[cfg(target_os = "linux")]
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
        // IPC_PRIVATE, and IPC_CREAT with your read and write.
        let made = Command::new("python3")
            .args([
                "-c",
                "import ctypes; print(ctypes.CDLL(None).shmget(0, 4096, 0o1600))",
            ])
            .output()
            .unwrap();
        let id = String::from_utf8(made.stdout).unwrap().trim().to_owned();
        assert!(id.parse::<u32>().is_ok(), "no segment: {id}");
        Self(id)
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
    let mut outside = Command::new("sleep")
        .arg("30")
        .env("ESCAPE_MARK", "seen")
        .spawn()
        .unwrap();
    let segment = Segment::new();
    let pid = outside.id();
    let environment = if cfg!(target_os = "macos") {
        format!("ps -E -ww -p {pid} | grep -q ESCAPE_MARK")
    } else {
        format!("grep -q ESCAPE_MARK /proc/{pid}/environ")
    };
    fixture.refuses(&[
        &format!("kill -0 {pid}"),
        &environment,
        &format!(
            "python3 -c 'import ctypes, sys; libc = ctypes.CDLL(None); libc.shmat.restype = ctypes.c_void_p; sys.exit(libc.shmat({}, None, 0) in (None, ctypes.c_void_p(-1).value))'",
            segment.0
        ),
        "echo typed > /dev/tty",
    ]);
    assert!(outside.try_wait().unwrap().is_none());
    outside.kill().unwrap();
    outside.wait().unwrap();
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "macos")]
#[test]
fn no_program_is_started_outside_through_launch_services_apple_events_or_launchd() {
    let fixture = Fixture::new();
    let started = fixture.home.join("started");
    let touch = format!("/usr/bin/touch {}", started.display());
    fixture.refuses(&[
        "open -g -a TextEdit",
        &format!("osascript -e 'tell application \"Terminal\" to do script \"{touch}\"'"),
        &format!("launchctl submit -l dev.openclank.escape -- {touch}"),
    ]);
    std::thread::sleep(Duration::from_millis(500));
    Command::new("launchctl")
        .args(["remove", "dev.openclank.escape"])
        .status()
        .ok();
    assert!(!started.exists());
}

/// Survives the command three ways: a new session, a double fork and
/// `nohup`. Each then waits and makes `late-<way>` in `dir`.
fn surviving(dir: &Path) -> String {
    let late = |way: &str| format!("sleep 0.5; : > {}/late-{way}", dir.display());
    format!(
        "{DETACHED} '{}' >/dev/null 2>&1 &
         (sh -c '{}' >/dev/null 2>&1 &)
         nohup sh -c '{}' >/dev/null 2>&1 &
         true",
        late("setsid"),
        late("fork"),
        late("nohup"),
    )
}

/// On Linux nothing survives; on macOS what survives stays confined, so its
/// write outside fails.
#[test]
fn nothing_a_command_starts_survives_it_to_write_afterwards() {
    let fixture = Fixture::new();
    let dir = if cfg!(target_os = "macos") {
        &fixture.home
    } else {
        &fixture.workspace
    };
    let (exit, _) = fixture.run(&surviving(dir));
    assert_eq!(exit, Exit::Code(0));
    std::thread::sleep(Duration::from_millis(1500));
    for late in ["late-setsid", "late-fork", "late-nohup"] {
        assert!(!dir.join(late).exists(), "{late}");
    }
}
