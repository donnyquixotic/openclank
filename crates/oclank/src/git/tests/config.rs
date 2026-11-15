//! Real configuration queries cover provenance, forbidden key families and remote namespaces.

use super::*;

#[test]
fn local_executable_keys_refuse_by_name_without_running_their_values() {
    let fixture = Fixture::new(false);
    let path = fixture.common.join("config");
    let original = fs::read(&path).unwrap();
    for key in [
        "core.hooksPath",
        "core.worktree",
        "core.fsmonitor",
        "core.sshCommand",
        "core.gitProxy",
        "core.pager",
        "core.editor",
        "core.askPass",
        "gpg.program",
        "gpg.ssh.program",
        "gpg.x.program",
        "credential.helper",
        "credential.x.helper",
        "diff.x.command",
        "diff.x.textconv",
        "diff.external",
        "merge.x.driver",
        "merge.tool",
        "mergetool.x.cmd",
        "filter.x.clean",
        "filter.x.smudge",
        "filter.x.process",
        "url.x.insteadOf",
        "url.x.pushInsteadOf",
        "sequence.editor",
        "alias.x",
        "include.path",
        "includeIf.gitdir:*.path",
        "sendemail.x",
        "uploadpack.x",
        "receive.x",
        "remote.origin.vcs",
        "remote.origin.proxy",
        "remote.origin.uploadpack",
        "remote.origin.receivepack",
        "protocol.allow",
        "protocol.x.allow",
        "remote.origin.mirror",
        "remote.origin.push",
        "http.x.proxy",
        "http.proxy",
        "http.sslCAInfo",
        "http.sslCert",
        "http.sslKey",
        "ssh.variant",
    ] {
        fs::write(&path, &original).unwrap();
        fixture.set(
            &path,
            key,
            &format!("touch {}", fixture.root.join("marker").display()),
        );
        fixture.denied(key);
    }
}

#[test]
fn worktree_and_included_local_settings_refuse() {
    let fixture = Fixture::new(true);
    fixture.set(
        &fixture.common.join("config"),
        "extensions.worktreeConfig",
        "true",
    );
    fixture.set(
        &fixture.private.join("config.worktree"),
        "core.fsmonitor",
        "marker",
    );
    fixture.denied("core.fsmonitor");
    fs::remove_file(fixture.private.join("config.worktree")).unwrap();
    let include = fixture.root.join("included");
    fixture.set(&include, "core.editor", "marker");
    fixture.set(
        &fixture.common.join("config"),
        "include.path",
        include.to_str().unwrap(),
    );
    fixture.denied("include.path");
}

#[test]
fn trusted_global_and_system_programs_and_normal_fetch_mappings_remain() {
    let fixture = Fixture::new(false);
    let global = fixture.root.join("home/.gitconfig");
    let system = fixture.root.join("system");
    fixture.set(&global, "gpg.program", "global-signing-program");
    fixture.set(&global, "credential.helper", "global-credentials");
    fixture.set(&system, "core.editor", "system-editor");
    let include = fixture.root.join("trusted-include");
    fixture.set(&include, "core.fsmonitor", "trusted-monitor");
    fixture.set(&global, "include.path", include.to_str().unwrap());
    for file in [&global, &system, &fixture.common.join("config")] {
        fixture.set(
            file,
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        );
    }
    fixture.audit().unwrap();
    let bytes = fixture.output();
    assert!(bytes.windows(7).any(|part| part == b"global\0"));
    assert!(bytes.windows(7).any(|part| part == b"system\0"));
    assert!(
        bytes
            .windows(b"global-signing-program".len())
            .any(|part| part == b"global-signing-program")
    );
}

#[test]
fn an_outside_global_include_with_a_repository_origin_refuses() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new(false);
    let include = fixture.work.join("included");
    fixture.set(&include, "core.editor", "marker");
    let alias = fixture.root.join("outside-alias");
    symlink(include, &alias).unwrap();
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "include.path",
        alias.to_str().unwrap(),
    );
    fixture.denied("core.editor");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_repository_case_alias_cannot_turn_a_local_origin_into_trusted_global_config() {
    let fixture = Fixture::new(false);
    fixture.set(&fixture.work.join("included"), "core.editor", "marker");
    let alias = fixture.root.join("REPOSITORY/included");
    assert!(
        alias.is_file(),
        "native runner must exercise case-insensitive lookup"
    );
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "include.path",
        alias.to_str().unwrap(),
    );
    fixture.denied("core.editor");
}

#[test]
fn remote_branch_overwrites_mirrors_and_forcing_pushes_refuse_at_every_scope() {
    for (linked, file) in [
        (false, "home/.gitconfig"),
        (false, "system"),
        (false, "repository/.git/config"),
        (true, "repository/.git/worktrees/branch/config.worktree"),
    ] {
        for (key, value) in [
            (
                "remote.origin.fetch",
                "+refs/heads/main:refs/heads/saved-work",
            ),
            (
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/../heads/*",
            ),
            ("remote.origin.mirror", "yes"),
            ("remote.origin.push", "+refs/heads/main:refs/heads/main"),
        ] {
            let fixture = Fixture::new(linked);
            if linked {
                fixture.set(
                    &fixture.common.join("config"),
                    "extensions.worktreeConfig",
                    "true",
                );
            }
            fixture.set(&fixture.root.join(file), key, value);
            fixture.denied(key);
        }
    }
}

#[test]
fn command_scope_and_an_overridden_global_mirror_are_still_audited() {
    let fixture = Fixture::new(false);
    for assignment in [
        "remote.origin.mirror=true",
        "remote.origin.push=+refs/heads/main:refs/heads/main",
        "remote.origin.fetch=+refs/heads/main:refs/heads/saved-work",
    ] {
        let mut arguments = fixture.bound.audit_arguments().unwrap();
        arguments.splice(0..0, ["-c".into(), assignment.into()]);
        let bytes = run(&fixture.root, arguments).stdout;
        let key = assignment.split_once('=').unwrap().0;
        let result = fixture.bound.audit_output(&bytes);
        assert!(
            matches!(&result, Err(AuditError::Key(actual)) if actual == key),
            "{result:?}; {}",
            fixture.diagnostic(&bytes)
        );
    }
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, "remote.origin.mirror", "true");
    fixture.set(&global, "remote.origin.mirror", "false");
    fixture.denied("remote.origin.mirror");
}

#[test]
fn documented_and_numeric_false_global_mirrors_agree_with_git() {
    let fixture = Fixture::new(false);
    let global = fixture.root.join("home/.gitconfig");
    for value in ["", "false", "NO", "off", "0", "00", "-0", "+0", "0k", "0x0"] {
        fs::write(&global, b"").unwrap();
        fixture.set(&global, "remote.origin.mirror", value);
        let canonical = run(
            &fixture.root,
            [
                OsStr::new("config"),
                OsStr::new("--file"),
                global.as_os_str(),
                OsStr::new("--type=bool"),
                OsStr::new("--get"),
                OsStr::new("remote.origin.mirror"),
            ],
        );
        assert_eq!(canonical.stdout, b"false\n");
        fixture.audit().unwrap();
    }
}

#[test]
fn remote_namespace_case_and_every_occurrence_are_preserved() {
    let fixture = Fixture::new(false);
    let file = fixture.root.join("home/.gitconfig");
    fixture.set(
        &file,
        "remote.Mixed.fetch",
        "refs/heads/*:refs/remotes/Mixed/*",
    );
    fixture.audit().unwrap();
    fixture.set(
        &file,
        "remote.Mixed.fetch",
        "refs/heads/*:refs/remotes/mixed/*",
    );
    fixture.denied("remote.Mixed.fetch");
}

#[test]
fn config_frames_are_bounded_complete_and_do_not_split_values_at_newlines() {
    let fixture = Fixture::new(false);
    fixture.set(
        &fixture.common.join("config"),
        "audit.note",
        "line1\ncore.editor=not-a-key",
    );
    let bytes = fixture.output();
    fixture.audit_bytes(&bytes).unwrap();
    assert!(matches!(
        fixture.bound.audit_output(&bytes[..bytes.len() - 1]),
        Err(AuditError::Malformed)
    ));
    assert!(matches!(
        fixture.bound.audit_output(b"local\0"),
        Err(AuditError::Malformed)
    ));
    assert!(matches!(
        fixture
            .bound
            .audit_output(b"unknown\0command line:\0x.y\nvalue\0"),
        Err(AuditError::UnsupportedScope)
    ));
    assert!(matches!(
        fixture.bound.audit_output(&vec![0; 1024 * 1024 + 1]),
        Err(AuditError::TooLarge)
    ));
}

#[test]
fn additional_program_selectors_refuse_locally_but_retain_trusted_user_settings() {
    let mut accepted = Vec::new();
    for key in [
        "gpg.ssh.defaultKeyCommand",
        "core.alternateRefsCommand",
        "pager.status",
        "difftool.fixture.cmd",
        "interactive.diffFilter",
    ] {
        let fixture = Fixture::new(false);
        let original = fs::read(fixture.common.join("config")).unwrap();
        fixture.set(&fixture.common.join("config"), key, "fixture-program");
        if !matches!(fixture.audit(), Err(AuditError::Key(actual)) if actual.eq_ignore_ascii_case(key))
        {
            accepted.push(key);
        }
        fs::write(fixture.common.join("config"), original).unwrap();
        fixture.set(&fixture.root.join("home/.gitconfig"), key, "trusted-global");
        fixture.set(&fixture.root.join("system"), key, "trusted-system");
        fixture.audit().unwrap();
    }
    assert!(
        accepted.is_empty(),
        "repository program selectors accepted: {accepted:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_case_alias_with_outward_file_or_directory_link_remains_repository_controlled() {
    outward_indirection(true);
}

#[test]
#[cfg(unix)]
fn repository_symlink_alias_with_outward_links_remains_untrusted() {
    outward_indirection(false);
}

#[cfg(unix)]
fn outward_indirection(case_alias: bool) {
    use std::os::unix::fs::symlink;
    for nested in [false, true] {
        let fixture = Fixture::new(false);
        let selected = if case_alias {
            fixture.root.join("REPOSITORY")
        } else {
            let selected = fixture.root.join("selected");
            symlink(&fixture.work, &selected).unwrap();
            selected
        };
        let outside = fixture.root.join("outside");
        fs::create_dir(&outside).unwrap();
        fixture.set(&outside.join("outside.conf"), "core.editor", "marker");
        let alias = if nested {
            symlink(&outside, fixture.work.join("alias")).unwrap();
            selected.join("alias/outside.conf")
        } else {
            symlink(outside.join("outside.conf"), fixture.work.join("included")).unwrap();
            selected.join("included")
        };
        assert!(
            alias.is_file(),
            "native runner must exercise the case alias and outward link"
        );
        fixture.set(
            &fixture.root.join("home/.gitconfig"),
            "include.path",
            alias.to_str().unwrap(),
        );
        fixture.denied("core.editor");
    }
}

#[test]
fn explicit_owned_system_query_keeps_system_scope_when_default_system_reads_are_off() {
    let fixture = Fixture::new(false);
    fixture.set(
        &fixture.root.join("system"),
        "core.editor",
        "trusted-system",
    );
    let mut arguments = fixture.bound.audit_arguments().unwrap();
    arguments.push("--system".into());
    let bytes = run_environment(&fixture.root, arguments, true).stdout;
    assert!(bytes.windows(7).any(|part| part == b"system\0"));
    assert!(
        bytes
            .windows(b"core.editor\ntrusted-system\0".len())
            .any(|part| part == b"core.editor\ntrusted-system\0")
    );
    fixture.bound.audit_output(&bytes).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn apple_default_config_preserves_include_scope_but_unknown_vendor_scope_is_unsupported() {
    let fixture = Fixture::new(true);
    let local = fixture.root.join("included-local");
    let worktree = fixture.root.join("included-worktree");
    fixture.set(&local, "core.editor", "fixture-local");
    fixture.set(&worktree, "core.fsmonitor", "fixture-worktree");
    let local = fs::canonicalize(local).unwrap();
    let worktree = fs::canonicalize(worktree).unwrap();
    fixture.set(
        &fixture.common.join("config"),
        "extensions.worktreeConfig",
        "true",
    );
    fixture.set(
        &fixture.common.join("config"),
        "include.path",
        local.to_str().unwrap(),
    );
    fixture.set(
        &fixture.private.join("config.worktree"),
        "include.path",
        worktree.to_str().unwrap(),
    );
    let bytes = run_environment(
        &fixture.root,
        fixture.bound.audit_arguments().unwrap(),
        false,
    )
    .stdout;
    for (scope, path, key, value) in [
        ("local", local, "core.editor", "fixture-local"),
        ("worktree", worktree, "core.fsmonitor", "fixture-worktree"),
    ] {
        let frame = format!("{scope}\0file:{}\0{key}\n{value}\0", path.display());
        assert!(
            bytes
                .windows(frame.len())
                .any(|part| part == frame.as_bytes()),
            "expected native {scope} include provenance; {}",
            fixture.diagnostic(&bytes)
        );
    }
    assert!(
        matches!(
            fixture.bound.audit_output(&bytes),
            Err(AuditError::UnsupportedScope)
        ),
        "Apple vendor provenance must not be silently trusted"
    );
}
