use super::*;

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Self {
        let parent =
            std::env::var_os("OCLANK_TEST_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let path = parent.join(format!("oclank-command-helper-{}", SessionId::generate()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Running {
    pub(super) child: Child,
    stderr: File,
}

impl Running {
    pub(super) fn send(&mut self, input: &[u8]) {
        self.child.stdin.take().unwrap().write_all(input).unwrap();
    }

    pub(super) fn output(mut self) -> (Output, Vec<u8>) {
        let status = self.child.wait().unwrap();
        let mut stdout = Vec::new();
        self.child
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut stdout)
            .unwrap();
        let mut stderr = Vec::new();
        if let Some(mut launch) = self.child.stderr.take() {
            launch.read_to_end(&mut stderr).unwrap();
        }
        let mut command_stderr = Vec::new();
        self.stderr.read_to_end(&mut command_stderr).unwrap();
        (
            Output {
                status,
                stdout,
                stderr,
            },
            command_stderr,
        )
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn start(root: &Path) -> Running {
    start_with_input(root, Stdio::piped())
}

pub(super) fn start_with_input(root: &Path, input: Stdio) -> Running {
    let (read_stderr, write_stderr) = nix::unistd::pipe().unwrap();
    let sentinel = File::create(root.join("inherited-sentinel")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_oclank"));
    command
        .arg("command-exec")
        .arg("--private-dispatch-ignores-clap")
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_CONFIG_DIR", root.join("config"))
        .env("OCLANK_MODEL", "invalid-inherited-model")
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .fd_mappings(vec![
            FdMapping {
                parent_fd: write_stderr,
                child_fd: 3,
            },
            FdMapping {
                parent_fd: sentinel.into(),
                child_fd: 42,
            },
        ])
        .unwrap();
    let child = command.spawn().unwrap();
    drop(command);
    Running {
        child,
        stderr: File::from(read_stderr),
    }
}
