//! Retained authentication projection uses owned homes and helpers without network or keychain access.

use std::ffi::OsString;
use std::process::Stdio;

use super::*;
use crate::command::SearchPath;
use crate::command::environment::BuiltEnvironment;
use crate::git::environment::{RemoteEnvironment, RemoteEnvironmentError};

#[test]
fn git_environment_is_bound_and_noninteractive() {
    let fixture = Fixture::new(true);
    let mut snapshot = snapshot(&fixture);
    let authentication = [
        "SSH_AUTH_SOCK",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ];
    for name in authentication {
        snapshot.push((name.into(), format!("retained-{name}").into()));
    }
    for name in [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_PROXY_COMMAND",
        "GIT_SSL_NO_VERIFY",
        "GIT_ASKPASS",
        "GIT_TERMINAL_PROMPT",
        "SSH_ASKPASS",
        "SSH_ASKPASS_REQUIRE",
        "OPENAI_API_KEY",
    ] {
        snapshot.push((name.into(), "ambient-override".into()));
    }
    let search = SearchPath::new(&fixture.work, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    let environment = RemoteEnvironment::new(&fixture.bound, &snapshot, &search).unwrap();
    let variables = environment.variables();
    assert_eq!(variables["GIT_DIR"], fixture.private.to_str().unwrap());
    assert_eq!(variables["GIT_WORK_TREE"], fixture.work.to_str().unwrap());
    assert_eq!(variables["GIT_TERMINAL_PROMPT"], "0");
    assert_eq!(variables["GIT_ASKPASS"], "");
    assert_eq!(variables["SSH_ASKPASS_REQUIRE"], "never");
    assert!(!variables.contains_key("SSH_ASKPASS"));
    assert!(variables.values().all(|value| value != "ambient-override"));
    for name in authentication {
        assert_eq!(variables[name], format!("retained-{name}"));
    }
    assert_eq!(variables.len(), authentication.len() + 11);
    assert_eq!(
        environment.hash(),
        &oclank_core::record::ContentHash::of(&serde_json::to_vec(variables).unwrap())
    );
    let shell =
        BuiltEnvironment::new(&snapshot, Some(&fixture.root.join("home")), &search, &[]).unwrap();
    assert!(!shell.variables().contains_key("SSH_AUTH_SOCK"));
    assert!(!shell.variables().contains_key("GIT_ASKPASS"));
}

#[test]
fn git_environment_preserves_absence_and_refuses_ambiguous_inputs() {
    let fixture = Fixture::new(false);
    let search = SearchPath::new(&fixture.work, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    let mut retained = snapshot(&fixture);
    let environment = RemoteEnvironment::new(&fixture.bound, &retained, &search).unwrap();
    assert!(!environment.variables().contains_key("SSH_AUTH_SOCK"));
    assert!(!environment.variables().contains_key("DISPLAY"));
    retained.extend([
        ("SSH_AUTH_SOCK".into(), "first".into()),
        ("SSH_AUTH_SOCK".into(), "second".into()),
    ]);
    assert!(RemoteEnvironment::new(&fixture.bound, &retained, &search).is_err());
    let other = SearchPath::new(&fixture.root, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    assert!(matches!(
        RemoteEnvironment::new(&fixture.bound, &snapshot(&fixture), &other),
        Err(RemoteEnvironmentError::Scope)
    ));
}

#[test]
fn git_native_askpass_is_masked_and_saved_helper_still_works() {
    let fixture = Fixture::new(false);
    let askpass = fixture.root.join("askpass");
    script(
        &askpass,
        "#!/bin/sh\n: > \"$HOME/askpass-ran\"\nprintf prompted\n",
    );
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, "core.askPass", askpass.to_str().unwrap());
    let search = SearchPath::new(&fixture.work, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    let mut retained = snapshot(&fixture);
    retained.push(("GIT_ASKPASS".into(), askpass.as_os_str().to_owned()));
    let environment = RemoteEnvironment::new(&fixture.bound, &retained, &search).unwrap();
    let output = credential_fill(&fixture, &environment);
    assert!(!output.status.success());
    assert!(!fixture.root.join("home/askpass-ran").exists());
    let helper = fixture.root.join("saved-helper");
    script(
        &helper,
        "#!/bin/sh\nprintf 'username=owned-user\\npassword=owned-saved-value\\n'\n",
    );
    fixture.set(&global, "credential.helper", helper.to_str().unwrap());
    let output = credential_fill(&fixture, &environment);
    assert!(output.status.success(), "{output:?}");
    assert!(
        output
            .stdout
            .windows(b"password=owned-saved-value".len())
            .any(|part| part == b"password=owned-saved-value")
    );
    assert!(!fixture.root.join("home/askpass-ran").exists());
}

#[test]
fn git_preserves_global_ssh_command_and_agent_inputs_without_ambient_overrides() {
    let fixture = Fixture::new(false);
    let ssh = fixture.root.join("owned-ssh");
    script(
        &ssh,
        "#!/bin/sh\nprintf '%s\\n' \"$SSH_AUTH_SOCK\" \"$SSH_ASKPASS_REQUIRE\" \"${GIT_PROXY_COMMAND-unset}\" \"$@\" > \"$HOME/ssh-inputs\"\nexit 13\n",
    );
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(
        &global,
        "core.sshCommand",
        &format!("{} --owned-command", ssh.display()),
    );
    fixture.set(&global, "ssh.variant", "ssh");
    let mut retained = snapshot(&fixture);
    retained.extend([
        ("SSH_AUTH_SOCK".into(), "owned-agent-socket".into()),
        ("GIT_SSH_COMMAND".into(), "/ambient-ssh-override".into()),
        ("GIT_PROXY_COMMAND".into(), "/ambient-proxy".into()),
    ]);
    let search = SearchPath::new(&fixture.work, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    let environment = RemoteEnvironment::new(&fixture.bound, &retained, &search).unwrap();
    let output = native(
        &fixture,
        &environment,
        &[
            "ls-remote",
            "ssh://git@unconfigured.example.invalid/owned.git",
        ],
        None,
    );
    assert!(!output.status.success());
    let observed = fs::read_to_string(fixture.root.join("home/ssh-inputs")).unwrap();
    assert!(observed.starts_with("owned-agent-socket\nnever\nunset\n--owned-command\n"));
    assert!(observed.contains("git-upload-pack"));
    assert!(!environment.variables().contains_key("GIT_SSH_COMMAND"));
}

fn snapshot(fixture: &Fixture) -> Vec<(OsString, OsString)> {
    vec![
        ("HOME".into(), fixture.root.join("home").into_os_string()),
        ("PATH".into(), "/usr/bin:/bin".into()),
    ]
}

fn credential_fill(fixture: &Fixture, environment: &RemoteEnvironment) -> Output {
    let result = native(
        fixture,
        environment,
        &["credential", "fill"],
        Some(b"protocol=https\nhost=owned.example.invalid\n\n"),
    );
    assert!(!fixture.root.join("marker").exists());
    result
}

fn native(
    fixture: &Fixture,
    environment: &RemoteEnvironment,
    arguments: &[&str],
    input: Option<&[u8]>,
) -> Output {
    let stdout = fixture.root.join("auth-stdout");
    let stderr = fixture.root.join("auth-stderr");
    let input = input.map_or_else(Stdio::null, |bytes| {
        let path = fixture.root.join("auth-input");
        fs::write(&path, bytes).unwrap();
        Stdio::from(fs::File::open(path).unwrap())
    });
    let mut child = Command::new("/usr/bin/git")
        .args(arguments)
        .env_clear()
        .envs(environment.variables())
        .env("GIT_CONFIG_SYSTEM", fixture.root.join("system"))
        .stdin(input)
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("owned Git auth fixture exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    }
}

fn script(path: &Path, bytes: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
