//! Documented program selectors reject repository values and preserve trusted user settings.

use super::*;

/// Strategy and format indirection can insert external commands without an executable-valued key.
const INDIRECT: &[(&str, &str)] = &[
    ("rebase.instructionFormat", "%s%nexec fixture-program"),
    ("pull.twohead", "fixture-program"),
    ("pull.octopus", "fixture-program"),
    ("branch.fixture.mergeOptions", "--strategy=fixture-program"),
    ("pretty.fixture-format", "format:%s%nexec fixture-program"),
];

#[test]
fn strategy_and_todo_selectors_refuse_local_worktree_and_repository_include_origins() {
    let mut accepted = Vec::new();
    for (key, value) in INDIRECT {
        for origin in ["local", "worktree", "repository-include"] {
            let fixture = Fixture::new(true);
            let path = match origin {
                "local" => fixture.common.join("config"),
                "worktree" => {
                    fixture.set(
                        &fixture.common.join("config"),
                        "extensions.worktreeConfig",
                        "true",
                    );
                    fixture.private.join("config.worktree")
                }
                "repository-include" => {
                    let path = fixture.work.join("included");
                    fixture.set(
                        &fixture.root.join("home/.gitconfig"),
                        "include.path",
                        path.to_str().unwrap(),
                    );
                    path
                }
                _ => unreachable!(),
            };
            fixture.set(&path, key, value);
            let bytes = fixture.output();
            let scope = if origin == "repository-include" {
                "global"
            } else {
                origin
            };
            let frame = format!("{scope}\0file:{}\0", path.display());
            assert!(
                bytes
                    .windows(frame.len())
                    .any(|part| part == frame.as_bytes())
            );
            if !matches!(fixture.audit_bytes(&bytes), Err(AuditError::Key(actual)) if actual.eq_ignore_ascii_case(key))
            {
                accepted.push((*key, origin));
            }
            assert!(!fixture.root.join("marker").exists());
        }
    }
    assert!(
        accepted.is_empty(),
        "indirect selectors accepted: {accepted:?}"
    );
}

#[test]
fn trusted_global_and_system_strategy_and_todo_selectors_remain_allowed() {
    let fixture = Fixture::new(false);
    for (key, value) in INDIRECT {
        fixture.set(&fixture.root.join("home/.gitconfig"), key, value);
        fixture.set(&fixture.root.join("system"), key, value);
    }
    fixture.audit().unwrap();
}

#[test]
fn documented_program_selectors_refuse_locally_and_preserve_global_and_system_values() {
    let mut accepted = Vec::new();
    for key in [
        "gc.recentObjectsHook",
        "tar.fixture.command",
        "difftool.fixture.path",
        "mergetool.fixture.path",
        "imap.tunnel",
        "browser.fixture.cmd",
        "browser.fixture.path",
        "man.viewer",
        "man.fixture.cmd",
        "man.fixture.path",
        "web.browser",
        "help.browser",
        "diff.tool",
        "diff.guitool",
        "merge.guitool",
        "instaweb.browser",
        "instaweb.httpd",
        "instaweb.modulePath",
        "guitool.fixture.cmd",
        "hook.fixture.command",
        "hook.fixture.event",
        "submodule.fixture.update",
        "gitcvs.dbDriver",
        "gitcvs.ext.dbDriver",
        "trailer.fixture.command",
        "trailer.fixture.cmd",
        "svn.authorsProg",
        "merge.fixture.recursive",
    ] {
        let fixture = Fixture::new(false);
        let path = fixture.common.join("config");
        let original = fs::read(&path).unwrap();
        fixture.set(&path, key, "fixture-program");
        if !matches!(fixture.audit(), Err(AuditError::Key(actual)) if actual.eq_ignore_ascii_case(key))
        {
            accepted.push(key);
        }
        fs::write(&path, original).unwrap();
        fixture.set(&fixture.root.join("home/.gitconfig"), key, "trusted-global");
        fixture.set(&fixture.root.join("system"), key, "trusted-system");
        fixture.audit().unwrap();
    }
    assert!(
        accepted.is_empty(),
        "repository program selectors accepted: {accepted:?}"
    );
}
