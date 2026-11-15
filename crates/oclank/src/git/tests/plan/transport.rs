//! Effective URL checks retain trusted rewriting and every destination without starting transport.

use super::*;

#[test]
fn ssh_authorities_cannot_be_options_or_ambiguous_encoded_hosts() {
    let fixture = Fixture::new(false);
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "https://example.invalid/repo",
    );
    let remote = RemoteName::new("origin").unwrap();
    let query = UrlQuery::new(&fixture.bound, &remote, Direction::Push, &fixture.output()).unwrap();
    let mut accepted = Vec::new();
    for value in [
        "ssh://-oProxyCommand=fixture/repo",
        "ssh://user@-host/repo",
        "-oProxyCommand=fixture:repo",
        "user@-host:repo",
        "ssh://user@%2dhost/repo",
        "ssh://-user@host/repo",
        "ssh://user@@host/repo",
        "ssh://host:option/repo",
        "ssh://host:/repo",
        "-user@host:repo",
    ] {
        if query
            .parse(format!("{value}\n").as_bytes(), FileRemotes::Forbidden)
            .is_ok()
        {
            accepted.push(value);
        }
    }
    assert!(
        accepted.is_empty(),
        "SSH authorities accepted: {accepted:?}"
    );
}

#[test]
fn native_ssh_arguments_are_observed_only_by_an_owned_nonnetwork_helper() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(false);
    let helper = fixture.root.join("ssh-fixture");
    let captured = fixture.root.join("ssh-arguments");
    fs::write(
        &helper,
        format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{}'\nexit 1\n",
            captured.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    for url in [
        "ssh://user@host.invalid:2222/repo",
        "ssh://-oProxyCommand=fixture/repo",
        "ssh://user@-host/repo",
        "user@host.invalid:repo",
        "-oProxyCommand=fixture:repo",
        "user@-host:repo",
    ] {
        if captured.exists() {
            fs::remove_file(&captured).unwrap();
        }
        let mut arguments = fixture.bound.bound_arguments().unwrap();
        arguments.extend(
            [
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.ssh.allow=always",
                "ls-remote",
                "--",
                url,
            ]
            .map(OsString::from),
        );
        let output = invoke_environment(
            &fixture.root,
            arguments,
            cfg!(target_os = "macos"),
            Some(&helper),
        );
        assert!(!output.status.success());
        let arguments = match fs::read(&captured) {
            Ok(arguments) => arguments,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("SSH fixture output: {error}"),
        };
        writeln!(
            io::stderr().lock(),
            "SSH fixture URL={url:?} argv={:?} stderr={:?}",
            String::from_utf8_lossy(&arguments),
            String::from_utf8_lossy(&output.stderr)
        )
        .unwrap();
        let words = arguments.split(|byte| *byte == 0).collect::<Vec<_>>();
        if url == "ssh://user@host.invalid:2222/repo" {
            for word in [
                b"-p".as_slice(),
                b"2222",
                b"user@host.invalid",
                b"git-upload-pack '/repo'",
            ] {
                assert!(words.contains(&word), "{words:?}");
            }
        } else if url == "user@host.invalid:repo" {
            for word in [b"user@host.invalid".as_slice(), b"git-upload-pack 'repo'"] {
                assert!(words.contains(&word), "{words:?}");
            }
        } else {
            assert!(
                arguments.is_empty() || words.contains(&b"user@-host".as_slice()),
                "{arguments:?}"
            );
        }
    }
}

#[test]
fn native_effective_rewrites_and_every_secondary_push_url_are_checked() {
    let fixture = Fixture::new(false);
    let remote = RemoteName::new("origin").unwrap();
    let config = fixture.common.join("config");
    fixture.set(&config, "remote.origin.url", "fixture:team/repo");
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "url.https://example.invalid/.insteadOf",
        "fixture:",
    );
    let query =
        UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &fixture.output()).unwrap();
    let output = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert_eq!(
        query
            .parse(&output, FileRemotes::Forbidden)
            .unwrap()
            .as_slice(),
        ["https://example.invalid/team/repo"]
    );
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "url.ssh://git@example.invalid/.pushInsteadOf",
        "fixture:",
    );
    let query = UrlQuery::new(&fixture.bound, &remote, Direction::Push, &fixture.output()).unwrap();
    let output = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert_eq!(
        query
            .parse(&output, FileRemotes::Forbidden)
            .unwrap()
            .as_slice(),
        ["ssh://git@example.invalid/team/repo"]
    );
    fixture.set(
        &config,
        "remote.origin.pushurl",
        "https://example.invalid/first",
    );
    fixture.set(
        &config,
        "remote.origin.pushurl",
        fixture.root.join("second").to_str().unwrap(),
    );
    let query = UrlQuery::new(&fixture.bound, &remote, Direction::Push, &fixture.output()).unwrap();
    let output = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert_eq!(output.split(|byte| *byte == b'\n').count(), 3);
    assert!(matches!(
        query.parse(&output, FileRemotes::Forbidden),
        Err(PlanError::Transport)
    ));
    let permitted = query.parse(&output, FileRemotes::UserRule).unwrap();
    assert_eq!(permitted.as_slice().len(), 2);
    assert!(permitted.as_slice()[1].ends_with("/second"));
}

#[test]
fn trusted_rewrite_to_a_helper_is_refused_after_native_expansion() {
    let fixture = Fixture::new(false);
    let remote = RemoteName::new("origin").unwrap();
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "fixture:team/repo",
    );
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "url.ext::fixture/.insteadOf",
        "fixture:",
    );
    let query =
        UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &fixture.output()).unwrap();
    let output = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert!(output.starts_with(b"ext::fixture/"));
    assert!(matches!(
        query.parse(&output, FileRemotes::UserRule),
        Err(PlanError::Transport)
    ));
}

#[test]
fn raw_url_and_rewrite_control_bytes_refuse_before_the_unescaped_query() {
    for (key, value) in [
        (
            "remote.origin.url",
            "https://first.invalid/repo\nhttps://second.invalid/repo",
        ),
        ("remote.origin.pushurl", "https://host.invalid/repo\r"),
        ("url.https://host.invalid/.insteadOf", "prefix\nother"),
        ("url.https://host.invalid/.pushInsteadOf", "prefix\tother"),
        ("url.https://host.invalid/\rother/.insteadOf", "prefix"),
    ] {
        let fixture = Fixture::new(false);
        let remote = RemoteName::new("origin").unwrap();
        fixture.set(&fixture.root.join("home/.gitconfig"), key, value);
        let output = fixture.output();
        assert!(
            matches!(
                UrlQuery::new(&fixture.bound, &remote, Direction::Push, &output),
                Err(PlanError::Audit(AuditError::Key(_)))
            ),
            "{key:?}"
        );
    }
}

#[test]
fn effective_url_lists_refuse_truncation_controls_helpers_and_implicit_file_transport() {
    let fixture = Fixture::new(false);
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "https://example.invalid/repo",
    );
    let remote = RemoteName::new("origin").unwrap();
    let config = fixture.output();
    let query = UrlQuery::new(&fixture.bound, &remote, Direction::Push, &config).unwrap();
    for value in [
        "",
        "https://host/repo",
        "\n",
        "https://host/repo\n\n",
        "https://host/repo\r\n",
        "https://host/a\0b\n",
    ] {
        assert!(
            matches!(
                query.parse(value.as_bytes(), FileRemotes::Forbidden),
                Err(PlanError::UrlOutput)
            ),
            "{value:?}"
        );
    }
    for value in [
        "ext::fixture",
        "fd::3",
        "helper://host/path",
        "hg::host/path",
        "http://host/path",
        "git://host/path",
        "-flag",
        "host:path",
    ] {
        assert!(
            matches!(
                query.parse(format!("{value}\n").as_bytes(), FileRemotes::UserRule),
                Err(PlanError::Transport)
            ),
            "{value:?}"
        );
    }
    for value in [
        "https://host/repo",
        "ssh://user@host/repo",
        "https://host.invalid:443/repo",
        "ssh://user@[::1]:2222/repo",
        "user@host:repo",
    ] {
        query
            .parse(format!("{value}\n").as_bytes(), FileRemotes::Forbidden)
            .unwrap();
    }
    for value in [
        "/tmp/fixture",
        "./fixture",
        "fixture",
        "file:///tmp/fixture",
    ] {
        let output = format!("{value}\n");
        assert!(matches!(
            query.parse(output.as_bytes(), FileRemotes::Forbidden),
            Err(PlanError::Transport)
        ));
        query
            .parse(output.as_bytes(), FileRemotes::UserRule)
            .unwrap();
    }
    for output in [
        "https://host/repo\n".repeat(33),
        format!("https://host/{}\n", "x".repeat(8192)),
        "x".repeat(64 * 1024 + 1),
    ] {
        assert!(matches!(
            query.parse(output.as_bytes(), FileRemotes::Forbidden),
            Err(PlanError::UrlOutput)
        ));
    }
}
