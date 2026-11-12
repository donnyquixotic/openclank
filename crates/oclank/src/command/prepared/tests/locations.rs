use super::*;

#[test]
fn real_bindings_distinguish_plain_and_repository_locations_and_missing_metadata() {
    let (scratch, work, bin) = fixture();
    let plain = binding(&work, &scratch);
    assert!(matches!(plain, Binding::Plain(_)));
    assert_eq!(
        command(&work, &bin, "curl", &["-o", "out", "url"], &plain)
            .floor_facts()
            .output_outside_git,
        Some("out")
    );
    repository(&work);
    let repo = binding(&work, &scratch);
    assert!(matches!(repo, Binding::Repository { .. }));
    for program in ["curl", "wget"] {
        for (output, outside) in [
            ("out", true),
            ("missing/out", true),
            (".git", false),
            (".git/new", false),
            (".git-other/new", true),
        ] {
            let prepared = command(&work, &bin, program, &["-o", output, "url"], &repo);
            assert_eq!(
                prepared.floor_facts().output_outside_git,
                outside.then_some(output),
                "{output}"
            );
            assert_eq!(prepared.floor_denial().is_some(), !outside);
        }
    }
    fs::remove_dir_all(work.join(".git")).unwrap();
    let prepared = command(&work, &bin, "curl", &["-o", "out", "url"], &repo);
    assert_eq!(prepared.floor_facts().output_outside_git, None);
    assert!(prepared.floor_denial().is_some());
    assert_eq!(
        command(&work, &bin, "curl", &["-o", "out", "url"], &plain)
            .floor_facts()
            .output_outside_git,
        Some("out")
    );
    fs::write(work.join("file"), b"fixture").unwrap();
    assert_eq!(
        command(&work, &bin, "curl", &["-o", "file/child", "url"], &plain).output_outside_git(),
        None
    );
    assert!(
        command(&work, &bin, "curl", &["-o", "file/child", "url"], &plain)
            .floor_denial()
            .is_some()
    );
}

#[test]
fn linked_worktrees_protect_private_common_and_pointer_locations_in_both_spelling_directions() {
    let (scratch, main, bin) = fixture();
    repository(&main);
    let work = scratch.join("linked");
    linked(&main, &work);
    let binding = binding(&work, &scratch);
    let Binding::Repository {
        git, repository, ..
    } = &binding
    else {
        panic!("linked binding");
    };
    assert_eq!(repository, main.to_str().unwrap());
    let private = Path::new(git.git_dir());
    let common = Path::new(git.common_dir());
    symlink(private, work.join("into-git")).unwrap();
    fs::create_dir(work.join("safe")).unwrap();
    symlink(work.join("safe"), private.join("out-link")).unwrap();
    let private_output = private.join("new");
    let common_output = common.join("new");
    let outside_link = private.join("out-link/new");
    for output in [
        private_output.to_str().unwrap(),
        common_output.to_str().unwrap(),
        ".git",
        ".git/child",
        "into-git/new",
        outside_link.to_str().unwrap(),
    ] {
        let prepared = command(&work, &bin, "curl", &["-o", output, "url"], &binding);
        assert_eq!(prepared.floor_facts().output_outside_git, None, "{output}");
        assert!(prepared.floor_denial().is_some());
    }
    let sibling = common.with_file_name(".git-sibling").join("new");
    assert_eq!(
        command(
            &work,
            &bin,
            "curl",
            &["-o", sibling.to_str().unwrap(), "url"],
            &binding
        )
        .floor_facts()
        .output_outside_git,
        sibling.to_str()
    );
}

#[test]
fn output_evidence_uses_the_exact_path_and_stays_pure_after_preparation() {
    let (scratch, work, bin) = fixture();
    repository(&work);
    let binding = binding(&work, &scratch);
    symlink(".git", work.join("=out")).unwrap();
    let prepared = command(&work, &bin, "curl", &["-o=out", "url"], &binding);
    assert_eq!(prepared.floor_facts().output_outside_git, None);
    assert!(prepared.floor_denial().is_some());
    fs::remove_file(work.join("=out")).unwrap();
    fs::create_dir(work.join("safe")).unwrap();
    symlink("safe", work.join("=out")).unwrap();
    symlink(".git", work.join("out")).unwrap();
    let prepared = command(&work, &bin, "curl", &["-o=out", "url"], &binding);
    assert_eq!(prepared.floor_facts().output_outside_git, Some("=out"));
    fs::remove_file(work.join("=out")).unwrap();
    symlink(".git", work.join("=out")).unwrap();
    assert_eq!(prepared.floor_facts().output_outside_git, Some("=out"));
    assert_eq!(prepared.floor_denial(), None);
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
    for words in [
        vec!["-O", "url"],
        vec!["-o", "out", "--output-dir", "safe", "url"],
        vec!["-o", "out", "-o", "other", "url"],
    ] {
        assert_eq!(
            command(&work, &bin, "curl", &words, &binding).output_outside_git(),
            None
        );
        assert!(
            command(&work, &bin, "curl", &words, &binding)
                .floor_denial()
                .is_some()
        );
    }
}

#[test]
fn git_only_inputs_are_not_secret_arguments_but_their_complete_bytes_are_screened() {
    let (scratch, work, bin) = fixture();
    let main = scratch.join("location.pem");
    repository(&main);
    linked(&main, &work);
    let binding = binding(&work, &scratch);
    let prepared = command(&work, &bin, "curl", &["-o", "out", "url"], &binding);
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
    let mut redactor = Redactor::new();
    redactor.add_known_value("location.pem").unwrap();
    assert_eq!(
        excluded(&prepared, &scratch, &redactor),
        Some(oclank_core::permissions::CommandScreenDenial::Credential)
    );
}

#[test]
fn an_argument_keeps_secret_qualification_when_the_same_text_is_also_a_git_location() {
    let (scratch, main, bin) = fixture();
    repository(&main);
    let work = scratch.join("linked");
    linked(&main, &work);
    let binding = binding(&work, &scratch);
    let Binding::Repository { git, .. } = &binding else {
        panic!("repository binding");
    };
    let root = git.git_dir();
    let prepared = command(&work, &bin, "tool", &[root], &binding);
    let mut policy = builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    );
    policy.secret_exclusions = Some(oclank_core::permissions::SecretExclusions::new([root
        .trim_start_matches('/')
        .parse()
        .unwrap()]));
    let data = DataRoots::new(&scratch.join("data"), &scratch.join("data")).unwrap();
    let redactor = Redactor::new();
    assert_eq!(
        command_screen(
            &redactor,
            &policy,
            &policy,
            &prepared.values(&data).collect::<Vec<_>>(),
            &prepared.spellings().collect::<Vec<_>>(),
            data.spellings()
        ),
        Some(oclank_core::permissions::CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn recorded_and_resolved_git_location_names_both_protect_outputs() {
    let (scratch, work, bin) = fixture();
    repository(&work);
    let binding = binding(&work, &scratch);
    let moved = scratch.join("moved-git");
    fs::rename(work.join(".git"), &moved).unwrap();
    symlink(&moved, work.join(".git")).unwrap();
    fs::create_dir(work.join("safe")).unwrap();
    symlink(work.join("safe"), moved.join("out-link")).unwrap();
    for output in [moved.join("new"), work.join(".git/out-link/new")] {
        let prepared = command(
            &work,
            &bin,
            "curl",
            &["-o", output.to_str().unwrap(), "url"],
            &binding,
        );
        assert!(prepared.floor_denial().is_some());
        assert_eq!(prepared.floor_facts().output_outside_git, None);
    }
    fs::remove_file(work.join(".git")).unwrap();
    symlink(".git", work.join(".git")).unwrap();
    assert_eq!(
        command(&work, &bin, "curl", &["-o", "out", "url"], &binding).output_outside_git(),
        None
    );
    assert!(
        command(&work, &bin, "curl", &["-o", "out", "url"], &binding)
            .floor_denial()
            .is_some()
    );
}

#[test]
fn empty_output_uses_bound_worktree_and_unavailable_git_does_not_invent_output() {
    let (scratch, work, bin) = fixture();
    let plain = binding(&work, &scratch);
    assert_eq!(
        command(&work, &bin, "curl", &["-o", "", "url"], &plain)
            .floor_facts()
            .output_outside_git,
        Some("")
    );
    repository(&work);
    let repo = binding(&work, &scratch);
    let output = command(&work, &bin, "curl", &["-o", "", "url"], &repo);
    assert_eq!(output.floor_facts().output_outside_git, Some(""));
    assert_eq!(output.floor_denial(), None);
    fs::remove_dir_all(work.join(".git")).unwrap();
    let output = command(&work, &bin, "curl", &["-o", "", "url"], &repo);
    assert_eq!(output.floor_facts().output_outside_git, None);
    assert!(output.floor_denial().is_some());
    let no_output = command(&work, &bin, "curl", &["url"], &repo);
    assert_eq!(no_output.floor_facts().output_outside_git, None);
    assert_eq!(no_output.floor_denial(), None);
}

#[test]
fn linked_private_and_pointer_absence_independently_suppress_the_exception() {
    for private in [true, false] {
        let (scratch, main, bin) = fixture();
        repository(&main);
        let work = scratch.join("linked");
        linked(&main, &work);
        let binding = binding(&work, &scratch);
        let Binding::Repository { git, .. } = &binding else {
            panic!("linked binding");
        };
        if private {
            fs::remove_dir_all(git.git_dir()).unwrap();
        } else {
            fs::remove_file(work.join(".git")).unwrap();
        }
        let prepared = command(&work, &bin, "curl", &["-o", "out", "url"], &binding);
        assert_eq!(prepared.floor_facts().output_outside_git, None);
        assert!(prepared.floor_denial().is_some());
    }
}

#[test]
fn failed_git_traversal_retains_credential_bytes_erased_before_its_failure() {
    let (scratch, work, bin) = fixture();
    repository(&work);
    let binding = binding(&work, &scratch);
    fs::remove_dir_all(work.join(".git")).unwrap();
    let key = "git-traversal-fixture-key";
    fs::create_dir(work.join(key)).unwrap();
    fs::write(work.join("file"), b"fixture").unwrap();
    let target = format!("{key}/../file/child");
    symlink(&target, work.join(".git")).unwrap();
    let prepared = command(&work, &bin, "tool", &[], &binding);
    assert_eq!(prepared.spellings().count(), 2);
    assert!(prepared.errors().next().is_none());
    assert!(!prepared.unresolvable());
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
    let mut redactor = Redactor::new();
    redactor.add_known_value(key).unwrap();
    assert_eq!(
        excluded(&prepared, &scratch, &redactor),
        Some(oclank_core::permissions::CommandScreenDenial::Credential)
    );
    let data = DataRoots::new(&scratch.join("data"), &scratch.join("data")).unwrap();
    assert!(
        prepared
            .values(&data)
            .any(|value| value == target.as_bytes())
    );
}
