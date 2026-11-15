//! Native intermediate link hops retain repository control even when both endpoints are outside.

use std::os::unix::fs::symlink;

use super::*;

#[test]
fn intermediate_repository_file_and_directory_links_remain_untrusted() {
    let mut accepted = Vec::new();
    for directory in [false, true] {
        let fixture = Fixture::new(false);
        let outside = fixture.root.join("outside");
        let trusted = fixture.root.join("trusted");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&trusted).unwrap();
        fixture.set(&outside.join("config"), "core.editor", "fixture-program");
        let alias = if directory {
            symlink(&outside, fixture.work.join("link")).unwrap();
            symlink(fixture.work.join("link"), trusted.join("alias")).unwrap();
            trusted.join("alias/config")
        } else {
            symlink(outside.join("config"), fixture.work.join("link")).unwrap();
            symlink(fixture.work.join("link"), trusted.join("alias")).unwrap();
            trusted.join("alias")
        };
        fixture.set(
            &fixture.root.join("home/.gitconfig"),
            "include.path",
            alias.to_str().unwrap(),
        );
        if !matches!(fixture.audit(), Err(AuditError::Key(key)) if key == "core.editor") {
            accepted.push(if directory { "directory" } else { "file" });
        }
    }
    assert!(
        accepted.is_empty(),
        "intermediate repository links accepted: {accepted:?}"
    );
}

#[test]
fn trusted_only_global_and_system_file_link_chains_remain_allowed() {
    let fixture = Fixture::new(false);
    let outside = fixture.root.join("dotfiles");
    fs::create_dir(&outside).unwrap();
    fixture.set(&outside.join("config"), "core.editor", "trusted-program");
    symlink(outside.join("config"), outside.join("alias")).unwrap();
    symlink(outside.join("alias"), fixture.root.join("home/.gitconfig")).unwrap();
    fs::remove_file(fixture.root.join("system")).unwrap();
    symlink(outside.join("alias"), fixture.root.join("system")).unwrap();
    fixture.audit().unwrap();
}

#[test]
fn origin_bounds_and_unverifiable_links_fail_closed() {
    let fixture = Fixture::new(false);
    let too_long = format!("global\0file:/{}\0core.editor\nvalue\0", "x".repeat(8192));
    assert!(matches!(
        fixture.bound.audit_output(too_long.as_bytes()),
        Err(AuditError::ProvenanceLimit)
    ));
    let first = fixture.root.join("first");
    let second = fixture.root.join("second");
    symlink(&second, &first).unwrap();
    symlink(&first, &second).unwrap();
    let cyclic = format!("global\0file:{}\0core.editor\nvalue\0", first.display());
    assert!(matches!(
        fixture.bound.audit_output(cyclic.as_bytes()),
        Err(AuditError::Origin(_))
    ));
    fs::remove_file(&second).unwrap();
    assert!(matches!(
        fixture.bound.audit_output(cyclic.as_bytes()),
        Err(AuditError::Origin(_))
    ));
}

#[test]
fn relative_targets_use_the_native_parent_after_directory_indirection() {
    let fixture = Fixture::new(false);
    let outside = fixture.root.join("outside");
    fs::create_dir_all(outside.join("deep/dir")).unwrap();
    fixture.set(&outside.join("config"), "core.editor", "fixture-program");
    symlink("../outside/config", fixture.work.join("link")).unwrap();
    symlink("../../../repository/link", outside.join("deep/dir/alias")).unwrap();
    let trusted = fixture.root.join("trusted");
    fs::create_dir(&trusted).unwrap();
    symlink(outside.join("deep/dir"), trusted.join("dir")).unwrap();
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "include.path",
        trusted.join("dir/alias").to_str().unwrap(),
    );
    fixture.denied("core.editor");
}
