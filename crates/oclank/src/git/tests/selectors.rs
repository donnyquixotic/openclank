//! Documented program selectors reject repository values and preserve trusted user settings.

use super::*;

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
