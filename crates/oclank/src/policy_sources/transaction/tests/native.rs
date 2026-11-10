//! Real processes share the repository lock without reading or rewriting its body.

use std::fs;
use std::process::{Child, Command, Stdio};

use crate::fixture::Scratch;
use crate::policy_sources::native::Native;

use super::*;

struct Fixture {
    _root: Scratch,
    data: PathBuf,
    repository: String,
    worktree: String,
}

impl Fixture {
    fn new() -> Self {
        let root = Scratch::created("source-transaction");
        let canonical = fs::canonicalize(&root).unwrap();
        let data = canonical.join("data");
        let repository = canonical.join("repository");
        let worktree = canonical.join("worktree");
        fs::create_dir(&repository).unwrap();
        fs::create_dir(&worktree).unwrap();
        Self {
            _root: root,
            data,
            repository: repository.to_str().unwrap().to_owned(),
            worktree: worktree.to_str().unwrap().to_owned(),
        }
    }
    fn scope(&self) -> Scope<'_> {
        Scope {
            repository: &self.repository,
            worktree: &self.worktree,
        }
    }
    fn target(&self) -> PathBuf {
        self.data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(self.repository.as_bytes()).as_str()
        ))
    }
    fn lock(&self) -> PathBuf {
        self.target().with_extension("lock")
    }
}

#[test]
fn native_publication_and_reuse_preserve_lock_bytes_and_create_private_names() {
    let fixture = Fixture::new();
    let tx =
        Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Repository).unwrap();
    assert!(tx.original().is_none());
    tx.replace(OLD).unwrap();
    fs::write(fixture.lock(), "never read or truncate this lock").unwrap();
    let tx =
        Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Repository).unwrap();
    assert_eq!(tx.original(), Some(OLD));
    tx.replace(NEW).unwrap();
    Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Repository)
        .unwrap()
        .reuse()
        .unwrap();
    assert_eq!(fs::read(fixture.target()).unwrap(), NEW);
    assert_eq!(
        fs::read_to_string(fixture.lock()).unwrap(),
        "never read or truncate this lock"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(fixture.data.join("rules"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(fixture.target()).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let baseline =
        Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Baseline).unwrap();
    assert!(baseline.original().is_none());
    baseline.replace(b"version=1\nmax_mode='ask'\n").unwrap();
    assert_eq!(
        fs::read(fixture.target().with_extension("project.toml")).unwrap(),
        b"version=1\nmax_mode='ask'\n"
    );
}

struct Running(Child);

#[cfg(unix)]
#[test]
fn rules_linked_into_the_worktree_refuse_before_creating_a_lock() {
    use crate::policy_sources::ReadProblem;
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    fs::create_dir(&fixture.data).unwrap();
    symlink(&fixture.worktree, fixture.data.join("rules")).unwrap();
    assert!(matches!(
        Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Repository),
        Err(TransactionError::Read(ReadError {
            problem: ReadProblem::InsideWorktree,
            ..
        }))
    ));
    assert_eq!(fs::read_dir(&fixture.worktree).unwrap().count(), 0);
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn two_processes_keep_both_serialized_updates() {
    let fixture = Fixture::new();
    Transaction::open(&Native, &fixture.data, &fixture.scope(), Target::Repository)
        .unwrap()
        .replace(b"version=1\n")
        .unwrap();
    fs::write(fixture.lock(), "lock sentinel").unwrap();
    let gate = fixture.data.join("go");
    let mut children = Vec::new();
    for token in ["first", "second"] {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "policy_sources::transaction::tests::native::transaction_child",
            ])
            .env("OPENCLANK_SOURCE_TX_DATA", &fixture.data)
            .env("OPENCLANK_SOURCE_TX_REPOSITORY", &fixture.repository)
            .env("OPENCLANK_SOURCE_TX_WORKTREE", &fixture.worktree)
            .env("OPENCLANK_SOURCE_TX_TOKEN", token)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        children.push(Running(child));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while !["first", "second"]
        .iter()
        .all(|token| fixture.data.join(token).exists())
    {
        assert!(Instant::now() < deadline, "child readiness timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::write(&gate, "").unwrap();
    for child in &mut children {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(status.success(), "child update failed");
                break;
            }
            assert!(Instant::now() < deadline, "child publication timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let content = fs::read_to_string(fixture.target()).unwrap();
    assert!(content.contains("# first\n"));
    assert!(content.contains("# second\n"));
    assert_eq!(fs::read_to_string(fixture.lock()).unwrap(), "lock sentinel");
}

#[test]
fn transaction_child() {
    let Some(data) = std::env::var_os("OPENCLANK_SOURCE_TX_DATA") else {
        return;
    };
    let data = PathBuf::from(data);
    let repository = std::env::var("OPENCLANK_SOURCE_TX_REPOSITORY").unwrap();
    let worktree = std::env::var("OPENCLANK_SOURCE_TX_WORKTREE").unwrap();
    let token = std::env::var("OPENCLANK_SOURCE_TX_TOKEN").unwrap();
    fs::write(data.join(&token), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !data.join("go").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let tx = Transaction::open(
        &Native,
        &data,
        &Scope {
            repository: &repository,
            worktree: &worktree,
        },
        Target::Repository,
    )
    .unwrap();
    let mut bytes = tx.original().unwrap().to_vec();
    std::thread::sleep(Duration::from_millis(100));
    bytes.extend_from_slice(format!("# {token}\n").as_bytes());
    tx.replace(&bytes).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn nonregular_lock_acquisition_is_bounded_and_leaves_the_object_untouched() {
    use std::os::unix::fs::FileTypeExt;
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.data.join("rules")).unwrap();
    nix::unistd::mkfifo(
        &fixture.lock(),
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let mut child = Running(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "policy_sources::transaction::tests::native::nonregular_lock_child",
            ])
            .env("OPENCLANK_SOURCE_LOCK_PATH", fixture.lock())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "nonregular lock acquisition blocked"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        fs::symlink_metadata(fixture.lock())
            .unwrap()
            .file_type()
            .is_fifo()
    );
    fs::remove_file(fixture.lock()).unwrap();
    fs::create_dir(fixture.lock()).unwrap();
    assert!(WriteEffects::try_lock(&Native, &fixture.lock()).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn nonregular_lock_child() {
    let Some(path) = std::env::var_os("OPENCLANK_SOURCE_LOCK_PATH") else {
        return;
    };
    assert_eq!(
        WriteEffects::try_lock(&Native, Path::new(&path))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}
