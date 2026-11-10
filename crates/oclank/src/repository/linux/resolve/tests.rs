use std::os::unix::fs::symlink;

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{ReadCall, ReadTool};
use serde_json::json;

use super::super::tests::{repository, stop, without_absences};
use super::*;
use crate::fixture::Scratch;

fn link(scratch: &Scratch, at: &str, text: &str) {
    symlink(text, scratch.join("work").join(at)).unwrap();
}

fn resolved(reads: &RepositoryReads, path: &str) -> Result<Resolved, String> {
    let names: Vec<&str> = path.split('/').collect();
    match reads.resolve(&names, &stop()) {
        Ok(Resolution::Resolved(resolved)) => Ok(resolved),
        Ok(Resolution::Excluded) => Err("excluded".to_owned()),
        Err(failure) => Err(failure.to_string()),
    }
}

fn expanded(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    resolved(reads, path).map(|resolved| resolved.stored())
}

fn read(reads: &RepositoryReads, path: &str) -> Result<String, String> {
    let ReadCall::Read(args) = ReadTool::Read
        .validate(json!({"path": path}).as_object().unwrap())
        .unwrap()
    else {
        unreachable!("a read validates as a read")
    };
    reads
        .read(&args, &stop())
        .map(|text| without_absences(&text))
        .map_err(|failure| failure.to_string())
}

#[test]
fn links_inside_the_worktree_are_followed() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"code\n"), ("docs/a.md", b"doc\n")])
    else {
        return;
    };
    link(&scratch, "file", "src/lib.rs");
    link(&scratch, "dir", "src");
    link(&scratch, "chain", "dir/../file");
    let absolute = format!("{}/docs/a.md", reads.worktree);
    link(&scratch, "absolute", &absolute);
    assert_eq!(expanded(&reads, "file").unwrap(), "src/lib.rs");
    assert_eq!(expanded(&reads, "dir/lib.rs").unwrap(), "src/lib.rs");
    assert_eq!(expanded(&reads, "chain").unwrap(), "src/lib.rs");
    assert_eq!(expanded(&reads, "absolute").unwrap(), "docs/a.md");
    assert_eq!(
        expanded(&reads, "dir/missing/new.rs").unwrap(),
        "src/missing/new.rs"
    );
    let direct = resolved(&reads, "src/lib.rs").unwrap();
    assert!(!direct.followed);
    assert_eq!(direct.note(), None);
    assert_eq!(
        read(&reads, "dir/lib.rs").unwrap(),
        "Resolved src/lib.rs through a link.\n     1\tcode\n"
    );
}

#[test]
fn links_to_the_current_parent_and_root_select_the_directory() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    link(&scratch, "src/here", ".");
    link(&scratch, "src/up", "..");
    link(&scratch, "root", &reads.worktree);
    assert_eq!(expanded(&reads, "src/here").unwrap(), "src");
    assert_eq!(expanded(&reads, "src/up").unwrap(), "");
    assert_eq!(expanded(&reads, "root").unwrap(), "");
    assert_eq!(expanded(&reads, "src/here/lib.rs").unwrap(), "src/lib.rs");
}

#[test]
fn links_out_of_the_worktree_refuse() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    link(&scratch, "up", "../..");
    link(&scratch, "passwd", "/etc/passwd");
    link(&scratch, "src/escape", "../../outside");
    link(&scratch, "dir", "src");
    for path in ["up", "passwd", "src/escape", "dir/escape"] {
        assert_eq!(expanded(&reads, path).unwrap_err(), LEAVES, "{path}");
    }
    assert_eq!(read(&reads, "passwd").unwrap_err(), LEAVES);
    // The physical parent of the linked directory is the worktree, so a
    // further `..` leaves it.
    let names = ["dir", "..", ".."];
    assert!(matches!(
        reads.resolve(&names, &stop()),
        Err(ReadFailure::Failed(message)) if message == LEAVES
    ));
}

#[test]
fn link_resolution_is_bounded() {
    let Some((scratch, reads)) = repository(&[("target.txt", b"x")]) else {
        return;
    };
    link(&scratch, "loop-a", "loop-b");
    link(&scratch, "loop-b", "loop-a");
    assert_eq!(expanded(&reads, "loop-a").unwrap_err(), TOO_MANY);
    link(&scratch, "l0", "target.txt");
    for index in 1..=MAX_LINKS {
        link(&scratch, &format!("l{index}"), &format!("l{}", index - 1));
    }
    assert_eq!(
        expanded(&reads, &format!("l{}", MAX_LINKS - 1)).unwrap(),
        "target.txt",
        "40 links pass"
    );
    assert_eq!(
        expanded(&reads, &format!("l{MAX_LINKS}")).unwrap_err(),
        TOO_MANY
    );
}

#[test]
fn every_spelling_is_classified() {
    let Some((scratch, mut reads)) = repository(&[
        ("public/item", b"x"),
        ("public/noop/keep", b"x"),
        (".env", b"secret"),
    ]) else {
        return;
    };
    link(&scratch, "safe", ".env");
    link(&scratch, "a", "guarded");
    link(&scratch, "guarded", "public");
    link(&scratch, "b", "guarded/noop/..");
    let chain = resolved(&reads, "a/item").unwrap();
    assert_eq!(
        chain.spellings,
        [
            vec!["a".to_owned(), "item".to_owned()],
            vec!["guarded".to_owned(), "item".to_owned()],
            vec!["public".to_owned(), "item".to_owned()],
            vec!["public".to_owned(), "item".to_owned()],
        ]
    );
    let normalized = resolved(&reads, "b/item").unwrap();
    assert!(
        normalized
            .spellings
            .contains(&vec!["guarded".to_owned(), "item".to_owned()])
    );
    assert_eq!(normalized.stored(), "public/item");
    assert_eq!(read(&reads, "safe").unwrap_err(), super::super::EXCLUDED);
    reads.exclusions = SecretExclusions::new(["guarded/**".parse().unwrap()]);
    assert_eq!(read(&reads, "a/item").unwrap_err(), super::super::EXCLUDED);
    assert_eq!(read(&reads, "b/item").unwrap_err(), super::super::EXCLUDED);
    assert!(
        read(&reads, "public/item").is_ok(),
        "the target itself is not excluded"
    );
}

fn call(tool: ReadTool, args: &serde_json::Value) -> ReadCall {
    tool.validate(args.as_object().unwrap()).unwrap()
}

#[test]
fn a_requested_parent_is_the_one_reached() {
    let Some((scratch, reads)) = repository(&[
        ("nested/child/x", b"x"),
        ("nested/file.txt", b"nested\n"),
        ("file.txt", b"root\n"),
    ]) else {
        return;
    };
    link(&scratch, "dir", "nested/child");
    assert_eq!(
        read(&reads, "dir/../file.txt").unwrap(),
        "Resolved nested/file.txt through a link.\n     1\tnested\n"
    );
}

#[test]
fn entries_beneath_a_linked_root_keep_its_spellings() {
    let Some((scratch, mut reads)) = repository(&[
        ("public/private.txt", b"secret\n"),
        ("public/open.txt", b"open\n"),
        ("store/config.json", b"{}\n"),
    ]) else {
        return;
    };
    link(&scratch, "alias", "public");
    link(&scratch, ".docker", "store");
    reads.exclusions = SecretExclusions::new(["alias/private.txt".parse().unwrap()]);
    let ReadCall::List(list) = call(ReadTool::List, &json!({"path": "alias"})) else {
        unreachable!()
    };
    let listed = reads.list(&list, &stop()).unwrap();
    assert!(
        !listed.contains("private.txt") && listed.contains("open.txt"),
        "{listed}"
    );
    let ReadCall::Grep(grep) = call(ReadTool::Grep, &json!({"pattern": ".", "path": "alias"}))
    else {
        unreachable!()
    };
    let found = reads.grep(&grep, &stop()).unwrap();
    assert!(
        !found.contains("secret") && found.contains("open"),
        "{found}"
    );
    let ReadCall::List(docker) = call(ReadTool::List, &json!({"path": ".docker"})) else {
        unreachable!()
    };
    let listed = reads.list(&docker, &stop()).unwrap();
    assert!(!listed.contains("config.json"), "{listed}");
    assert!(listed.contains("1 excluded"), "{listed}");
}

#[test]
fn a_reread_through_a_link_retires_what_it_observed() {
    let Some((scratch, reads)) = repository(&[("file.txt", b"text\n")]) else {
        return;
    };
    link(&scratch, "alias", "file.txt");
    read(&reads, "alias").unwrap();
    assert!(reads.observations().unwrap().get("file.txt").is_some());
    std::fs::remove_file(scratch.join("work/alias")).unwrap();
    link(&scratch, "alias", "../../outside");
    assert!(read(&reads, "alias").is_err());
    assert!(
        reads.observations().unwrap().get("file.txt").is_none(),
        "the failed reread through the link retired the file's observation"
    );
}

#[test]
fn linked_guidance_that_cannot_be_read_stops_the_read() {
    use std::os::unix::fs::PermissionsExt;

    let Some((scratch, reads)) =
        repository(&[("rules/AGENTS.md", b"Rules.\n"), ("src/lib.rs", b"x")])
    else {
        return;
    };
    link(&scratch, "src/AGENTS.md", "../rules/AGENTS.md");
    let rules = scratch.join("work/rules");
    std::fs::set_permissions(&rules, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = read(&reads, "src/lib.rs");
    std::fs::set_permissions(&rules, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn guidance_beneath_a_linked_root_keeps_its_spellings() {
    let Some((scratch, mut reads)) = repository(&[
        ("public/AGENTS.md", b"Secret rules.\n"),
        ("public/open.txt", b"open\n"),
    ]) else {
        return;
    };
    link(&scratch, "alias", "public");
    reads.exclusions = SecretExclusions::new(["alias/AGENTS.md".parse().unwrap()]);
    let ReadCall::List(list) = call(ReadTool::List, &json!({"path": "alias"})) else {
        unreachable!()
    };
    let listed = reads.list(&list, &stop()).unwrap();
    assert!(!listed.contains("Secret rules"), "{listed}");
    let ReadCall::Grep(grep) = call(ReadTool::Grep, &json!({"pattern": "open", "path": "alias"}))
    else {
        unreachable!()
    };
    let found = reads.grep(&grep, &stop()).unwrap();
    assert!(
        !found.contains("Secret rules") && found.contains("open"),
        "{found}"
    );
    let shown = read(&reads, "alias/open.txt").unwrap();
    assert!(!shown.contains("Secret rules"), "{shown}");
}

#[test]
fn guidance_linked_to_a_directory_cannot_be_read() {
    let Some((scratch, reads)) = repository(&[("src/lib.rs", b"x")]) else {
        return;
    };
    link(&scratch, "src/AGENTS.md", ".");
    assert!(
        read(&reads, "src/lib.rs")
            .unwrap_err()
            .contains("not a regular file")
    );
}

#[test]
fn guidance_stays_excluded_through_a_link_after_a_linked_directory() {
    let Some((scratch, mut reads)) = repository(&[
        ("public/AGENTS.md", b"Secret rules.\n"),
        ("public/file.txt", b"text\n"),
    ]) else {
        return;
    };
    link(&scratch, "alias", "public");
    link(&scratch, "public/shortcut", "file.txt");
    reads.exclusions = SecretExclusions::new(["alias/AGENTS.md".parse().unwrap()]);
    let shown = read(&reads, "alias/shortcut").unwrap();
    assert!(!shown.contains("Secret rules"), "{shown}");
}

#[test]
fn every_link_a_file_was_read_through_retires_it() {
    let Some((scratch, reads)) = repository(&[("file.txt", b"text\n")]) else {
        return;
    };
    link(&scratch, "a", "file.txt");
    link(&scratch, "b", "file.txt");
    read(&reads, "a").unwrap();
    read(&reads, "b").unwrap();
    std::fs::remove_file(scratch.join("work/a")).unwrap();
    link(&scratch, "a", "../../outside");
    assert!(read(&reads, "a").is_err());
    assert!(reads.observations().unwrap().get("file.txt").is_none());
}

#[test]
fn guidance_linked_to_nothing_cannot_be_read() {
    let Some((scratch, reads)) = repository(&[("a/lib.rs", b"x"), ("b/lib.rs", b"x")]) else {
        return;
    };
    link(&scratch, "a/AGENTS.md", "missing.md");
    link(&scratch, "b/AGENTS.md", "gone/missing.md");
    for path in ["a/lib.rs", "b/lib.rs"] {
        let failure = read(&reads, path).unwrap_err();
        assert!(
            failure.contains("target does not exist"),
            "{path}: {failure}"
        );
    }
}
