//! Per-value allow facts borrow the same native observations as the independent deny predicates.

use super::*;
use oclank_core::permissions::CommandArgumentKind;

#[test]
fn native_argument_facts_retain_missing_existing_escaping_and_unavailable_destinations() {
    let (scratch, work, bin) = fixture();
    fs::write(work.join("existing"), b"fixture").unwrap();
    fs::create_dir(scratch.join("outside")).unwrap();
    symlink(scratch.join("outside"), work.join("alias")).unwrap();
    symlink("loop", work.join("loop")).unwrap();
    let prepared = command(
        &work,
        &bin,
        "tool",
        &[
            "",
            "missing",
            "existing",
            "alias/new",
            "loop",
            "--out=missing",
        ],
        &binding(&work, &scratch),
    );
    let facts = prepared.argument_facts().collect::<Vec<_>>();
    let kind = |value| facts.iter().find(|fact| fact.value == value).unwrap().kind;
    assert!(matches!(kind(""), CommandArgumentKind::Empty));
    assert!(
        matches!(kind("missing"), CommandArgumentKind::BareMissing(path) if path.worktree.is_some() && path.outside_git)
    );
    assert!(
        matches!(kind("existing"), CommandArgumentKind::Path(path) if path.worktree.is_some() && path.outside_git)
    );
    assert!(
        matches!(kind("alias/new"), CommandArgumentKind::Path(path) if path.worktree.is_none() && path.spellings[0].absolute_spelling != path.spellings[1].absolute_spelling)
    );
    assert!(matches!(kind("loop"), CommandArgumentKind::Unavailable));
    assert_eq!(
        facts.iter().filter(|fact| fact.value == "missing").count(),
        1
    );
    // Later filesystem changes cannot turn held data into newly observed path authority.
    symlink(scratch.join("outside"), work.join("missing")).unwrap();
    fs::remove_file(work.join("existing")).unwrap();
    assert!(
        matches!(prepared.argument_facts().find(|fact| fact.value == "missing").unwrap().kind, CommandArgumentKind::BareMissing(path) if path.worktree.is_some())
    );
    assert!(matches!(
        prepared
            .argument_facts()
            .find(|fact| fact.value == "existing")
            .unwrap()
            .kind,
        CommandArgumentKind::Path(_)
    ));
}

#[test]
fn allow_facts_exclude_bound_private_common_and_marker_git_locations_including_aliases() {
    let (scratch, work, bin) = fixture();
    repository(&work);
    let linked_work = scratch.join("linked");
    linked(&work, &linked_work);
    for current in [&work, &linked_work] {
        let scope = binding(current, &scratch);
        let Binding::Repository { git, .. } = &scope else {
            panic!("repository fixture");
        };
        for (name, target) in [
            ("private", PathBuf::from(git.git_dir())),
            ("common", PathBuf::from(git.common_dir())),
        ] {
            symlink(&target, current.join(name)).unwrap();
            let candidate = format!("{name}/new");
            let prepared = command(current, &bin, "tool", &[&candidate], &scope);
            assert!(
                matches!(prepared.argument_facts().find(|fact|fact.value == candidate).unwrap().kind, CommandArgumentKind::Path(path) if !path.outside_git),
                "{candidate}"
            );
        }
        let prepared = command(current, &bin, "tool", &[".git", "./safe/new"], &scope);
        assert!(
            matches!(prepared.argument_facts().find(|fact|fact.value == ".git").unwrap().kind, CommandArgumentKind::Path(path) if !path.outside_git)
        );
        assert!(
            matches!(prepared.argument_facts().find(|fact|fact.value == "./safe/new").unwrap().kind, CommandArgumentKind::Path(path) if path.outside_git && path.worktree.is_some())
        );
    }
}
