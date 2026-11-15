//! Owned SSH and auxiliary HTTP programs expose protocol-v2 URI opt-in without opening a socket.

use std::os::unix::fs::PermissionsExt;

use super::*;

/// A real upload-pack peer advertises an offloaded blob; both transport entry points remain owned.
struct Peer {
    server: Fixture,
}

impl Peer {
    fn new() -> Self {
        let server = Fixture::new(false);
        prepare_commit(&server);
        fs::write(server.work.join("payload"), b"offloaded fixture blob\n").unwrap();
        run(
            &server.root,
            ["-C", server.work.to_str().unwrap(), "add", "payload"],
        );
        run(
            &server.root,
            [
                "-C",
                server.work.to_str().unwrap(),
                "commit",
                "--quiet",
                "-m",
                "payload",
            ],
        );
        let blob = run(
            &server.root,
            [
                "-C",
                server.work.to_str().unwrap(),
                "rev-parse",
                "HEAD:payload",
            ],
        )
        .stdout;
        let blob = std::str::from_utf8(&blob).unwrap().trim();
        server.set(
            &server.common.join("config"),
            "uploadpack.allowSidebandAll",
            "true",
        );
        server.set(
            &server.common.join("config"),
            "uploadpack.blobPackfileUri",
            &format!(
                "{blob} {} https://secondary.invalid/objects.pack",
                "1".repeat(blob.len())
            ),
        );
        Self { server }
    }

    fn receiver(&self) -> Fixture {
        let fixture = Fixture::new(false);
        let config = fixture.common.join("config");
        fixture.set(
            &config,
            "remote.origin.url",
            "ssh://user@primary.invalid/repo",
        );
        fixture.set(
            &config,
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        );
        fixture.set(&config, "protocol.version", "2");
        fs::create_dir(fixture.root.join("bin")).unwrap();
        executable(
            &fixture.root.join("ssh"),
            &format!(
                "#!/bin/sh\nprintf ran > {}\nunset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE\nexec git --git-dir={} --work-tree={} upload-pack {}\n",
                shell_word(&fixture.root.join("primary-ran")),
                shell_word(&self.server.common),
                shell_word(&self.server.work),
                shell_word(&self.server.common),
            ),
        );
        executable(
            &fixture.root.join("bin/git-http-fetch"),
            &format!(
                "#!/bin/sh\nprintf '%s\\0' \"$@\" > {}\nexit 1\n",
                shell_word(&fixture.root.join("secondary-ran")),
            ),
        );
        fixture
    }
}

/// Quotes generated native paths as one POSIX shell word for fixed fixture programs.
fn shell_word(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn invoke(fixture: &Fixture, arguments: Vec<OsString>) -> Output {
    invoke_with_exec_path(
        &fixture.root,
        arguments,
        cfg!(target_os = "macos"),
        Some(&fixture.root.join("ssh")),
        Some(&fixture.root.join("bin")),
    )
}

#[test]
fn configured_packfile_uri_transports_refuse_before_fetch_or_pull() {
    let peer = Peer::new();
    let remote = RemoteName::new("origin").unwrap();
    let branch = BranchRef::new("refs/heads/main").unwrap();
    for operation in [
        Operation::Fetch(&remote),
        Operation::Pull {
            remote: &remote,
            branch: &branch,
        },
    ] {
        let control = peer.receiver();
        let hooks = hooks(&control);
        let config = control.output();
        let output = invoke(
            &control,
            plan::arguments(
                &control.bound,
                &config,
                &operation,
                &hooks,
                FileRemotes::Forbidden,
            )
            .unwrap(),
        );
        assert!(output.status.success(), "{output:?}");
        assert!(control.root.join("primary-ran").is_file());
        assert!(!control.root.join("secondary-ran").exists());
        let fixture = peer.receiver();
        let hooks = super::hooks(&fixture);
        fixture.set(
            &fixture.common.join("config"),
            "fetch.uriProtocols",
            "https",
        );
        let config = fixture.output();
        match UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config) {
            Ok(query) => {
                let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
                assert_eq!(
                    query
                        .parse(&urls, FileRemotes::Forbidden)
                        .unwrap()
                        .as_slice(),
                    ["ssh://user@primary.invalid/repo"]
                );
            }
            Err(error) => assert!(
                matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "fetch.uriprotocols")
            ),
        }
        match plan::arguments(
            &fixture.bound,
            &config,
            &operation,
            &hooks,
            FileRemotes::Forbidden,
        ) {
            Ok(arguments) => {
                let output = invoke(&fixture, arguments);
                assert!(!output.status.success(), "{output:?}");
                let arguments = fs::read(fixture.root.join("secondary-ran")).unwrap();
                assert!(
                    arguments
                        .split(|byte| *byte == 0)
                        .any(|word| word == b"https://secondary.invalid/objects.pack")
                );
            }
            Err(error) => assert!(
                matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "fetch.uriprotocols")
            ),
        }
        assert!(
            !fixture.root.join("secondary-ran").exists(),
            "unlisted secondary transport started: {:?}",
            String::from_utf8_lossy(&fs::read(fixture.root.join("secondary-ran")).unwrap())
        );
        assert!(!fixture.root.join("primary-ran").exists());
        assert!(!fixture.common.join("refs/remotes/origin/main").exists());
    }
}
