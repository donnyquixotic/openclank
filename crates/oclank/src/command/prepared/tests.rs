use super::*;
use crate::fixture::Scratch;
use crate::repository::Selection;
use oclank_core::permissions::{RootTargets, builtin_policy, command_screen};
use oclank_core::record::{PermissionMode, SandboxKind, SandboxState};
use oclank_core::redact::Redactor;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

mod allow;
mod locations;

fn fixture() -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::created_in(Path::new("/var/tmp"), "command-floor");
    let work = scratch.join("work");
    let bin = scratch.join("bin");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&bin).unwrap();
    fs::create_dir(scratch.join("data")).unwrap();
    for name in ["chmod", "chown", "curl", "wget", "tool"] {
        fs::write(bin.join(name), b"never executed").unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    (scratch, work, bin)
}

fn repository(work: &Path) {
    fs::create_dir_all(work.join(".git/objects")).unwrap();
    fs::write(work.join(".git/HEAD"), b"not read").unwrap();
    fs::write(work.join(".git/config"), b"not evaluated").unwrap();
}

fn linked(main: &Path, work: &Path) {
    let private = main.join(".git/worktrees/linked");
    fs::create_dir_all(&private).unwrap();
    fs::create_dir_all(work).unwrap();
    fs::write(work.join(".git"), format!("gitdir: {}", private.display())).unwrap();
    fs::write(private.join("HEAD"), b"not read").unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(
        private.join("gitdir"),
        work.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
}

fn search(work: &Path, bin: &Path) -> SearchPath {
    SearchPath::new(work, Some(&std::env::join_paths([bin]).unwrap())).unwrap()
}

fn binding(work: &Path, scratch: &Path) -> Binding {
    Selection::discover(work, &scratch.join("data"))
        .unwrap()
        .binding()
        .unwrap()
}

fn argv(program: &str, words: &[&str]) -> Vec<String> {
    std::iter::once(program)
        .chain(words.iter().copied())
        .map(str::to_owned)
        .collect()
}

#[test]
fn new_arguments_retain_the_selected_executable_and_require_its_command_name_and_scope() {
    let (scratch, work, bin) = fixture();
    let binding = binding(&work, &scratch);
    let original = command(&work, &bin, "tool", &[], &binding);
    let changed = original
        .with_arguments(argv("tool", &["--output=result"]), &binding)
        .unwrap();
    assert_eq!(original.executable().argv(), &["tool"]);
    assert_eq!(changed.executable().argv(), &["tool", "--output=result"]);
    assert_eq!(
        changed.executable().lookup(),
        original.executable().lookup()
    );
    assert_eq!(
        changed.executable().canonical(),
        original.executable().canonical()
    );
    for words in [vec![], argv("other", &[]), argv("tool", &["nul\0byte"])] {
        assert!(matches!(
            original.with_arguments(words, &binding),
            Err(PrepareError::InvalidArguments)
        ));
    }
    assert!(matches!(
        original.with_arguments(
            argv("tool", &[]),
            &Binding::Plain(scratch.to_str().unwrap().into())
        ),
        Err(PrepareError::ScopeMismatch)
    ));
}

fn command(
    work: &Path,
    bin: &Path,
    program: &str,
    words: &[&str],
    binding: &Binding,
) -> PreparedCommand {
    search(work, bin)
        .prepare_command(argv(program, words), binding)
        .unwrap()
}

fn excluded(
    command: &PreparedCommand,
    scratch: &Path,
    redactor: &Redactor,
) -> Option<oclank_core::permissions::CommandScreenDenial> {
    let policy = builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    );
    let data = DataRoots::new(&scratch.join("data"), &scratch.join("data")).unwrap();
    command_screen(
        redactor,
        &policy,
        &policy,
        &command.values(&data).collect::<Vec<_>>(),
        &command.spellings().collect::<Vec<_>>(),
        data.spellings(),
    )
}

#[test]
fn original_words_supply_root_atoms_including_flags_values_empty_and_after_terminator() {
    let (scratch, work, bin) = fixture();
    let binding = binding(&work, &scratch);
    symlink("/", work.join("root")).unwrap();
    symlink("loop", work.join("loop")).unwrap();
    let mut missing = work.join("missing");
    for _ in work.components() {
        missing.push("..");
    }
    symlink(&missing, work.join("missing-root")).unwrap();
    for program in ["chmod", "chown"] {
        for (tail, expected) in [
            (vec!["-R", "755", "/"], true),
            (vec!["-R", "755", "/../../"], true),
            (vec!["-R", "755", "root"], true),
            (vec!["-R", "755", "loop"], true),
            (vec!["-R", "755", "--", "root"], true),
            (vec!["-R", "755", "missing-root"], false),
            (vec!["-R", "755", "absent"], false),
            (vec!["-R", "755", ""], false),
            (vec!["-R", "755", "ab/"], false),
            (vec!["-R", "755", "abloop"], false),
        ] {
            let prepared = command(&work, &bin, program, &tail, &binding);
            assert_eq!(
                prepared.floor_denial().is_some(),
                expected,
                "{program} {tail:?}"
            );
            assert_eq!(
                prepared.floor_facts().root_targets,
                if expected {
                    RootTargets::RootOrUnavailable
                } else {
                    RootTargets::NoRoot
                }
            );
        }
    }
    symlink("/", work.join("-R")).unwrap();
    assert!(
        command(&work, &bin, "chmod", &["-R", "755", "absent"], &binding)
            .floor_denial()
            .is_some()
    );
    fs::remove_file(work.join("-R")).unwrap();
    symlink("/", work.join("755")).unwrap();
    assert!(
        command(&work, &bin, "chown", &["-R", "755", "absent"], &binding)
            .floor_denial()
            .is_some()
    );
}

#[test]
fn a_canonical_only_program_name_binds_the_real_floor() {
    let (scratch, work, bin) = fixture();
    let binding = binding(&work, &scratch);
    symlink("chmod", bin.join("alias")).unwrap();
    let prepared = command(&work, &bin, "alias", &["-R", "/"], &binding);
    assert_eq!(prepared.executable().names(), ["alias", "alias", "chmod"]);
    assert!(prepared.floor_denial().is_some());
    assert_eq!(prepared.worktree(), work);
    fs::rename(bin.join("chmod"), bin.join("safe")).unwrap();
    symlink("safe", bin.join("chmod")).unwrap();
    let prepared = command(&work, &bin, "chmod", &["-R", "/"], &binding);
    assert_eq!(prepared.executable().names(), ["chmod", "chmod", "safe"]);
    assert!(prepared.floor_denial().is_some());
}

#[test]
fn exact_inputs_are_prepared_once_and_missing_bare_words_remain_unqualified() {
    let (scratch, work, bin) = fixture();
    let binding = binding(&work, &scratch);
    let mut observed = Vec::new();
    let prepared = PreparedCommand::prepare_with(
        &search(&work, &bin),
        argv(
            "curl",
            &[
                "-o=out",
                "https://example.invalid",
                "=out",
                "missing.pem",
                "missing.pem",
            ],
        ),
        &binding,
        |text| observed.push(text.to_owned()),
    )
    .unwrap();
    assert_eq!(
        observed,
        [
            "-o=out",
            "out",
            "=out",
            "https://example.invalid",
            "tps://example.invalid",
            "ut",
            "missing.pem",
            "ssing.pem"
        ]
    );
    let unique: std::collections::BTreeSet<_> = observed.iter().collect();
    assert_eq!(observed.len(), unique.len());
    for text in ["=out", "out", "missing.pem"] {
        assert_eq!(
            observed
                .iter()
                .filter(|value| value.as_str() == text)
                .count(),
            1,
            "{text}"
        );
    }
    assert_eq!(prepared.floor_facts().output_outside_git, Some("=out"));
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
    let mut empty = Vec::new();
    let prepared = PreparedCommand::prepare_with(
        &search(&work, &bin),
        argv("tool", &["", ""]),
        &binding,
        |text| empty.push(text.to_owned()),
    )
    .unwrap();
    assert_eq!(empty, [""]);
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
    assert_eq!(prepared.floor_facts().root_targets, RootTargets::NoRoot);
    let mut redactor = Redactor::new();
    redactor
        .add_known_value(work.join("missing.pem").to_str().unwrap())
        .unwrap();
    let missing = command(&work, &bin, "tool", &["missing.pem"], &binding);
    assert_eq!(
        excluded(&missing, &scratch, &redactor),
        Some(oclank_core::permissions::CommandScreenDenial::Credential)
    );
    fs::write(work.join("target"), b"fixture").unwrap();
    symlink("target", work.join("first")).unwrap();
    symlink("target", work.join("second")).unwrap();
    let mut aliases = Vec::new();
    let _ = PreparedCommand::prepare_with(
        &search(&work, &bin),
        argv("tool", &["first", "second"]),
        &binding,
        |text| aliases.push(text.to_owned()),
    )
    .unwrap();
    assert_eq!(aliases, ["first", "rst", "second", "cond"]);
}

#[test]
fn bound_scope_and_worktree_mismatch_are_rejected_before_input_preparation() {
    let (scratch, work, bin) = fixture();
    let search = search(&work, &bin);
    for (binding, mismatch) in [
        (Binding::Unbound(work.to_str().unwrap().into()), false),
        (Binding::Plain(scratch.to_str().unwrap().into()), true),
    ] {
        let result =
            PreparedCommand::prepare_with(&search, argv("tool", &["./probe"]), &binding, |_| {
                panic!("invalid scope reached native inputs")
            });
        assert!(
            matches!(result, Err(PrepareError::ScopeMismatch) if mismatch)
                || matches!(result, Err(PrepareError::UnboundScope) if !mismatch)
        );
    }
}

#[test]
fn held_executable_spellings_are_not_resolved_during_shared_input_preparation() {
    let (scratch, work, bin) = fixture();
    let search = search(&work, &bin);
    let executable = search.prepare(argv("tool", &[])).unwrap();
    fs::remove_file(bin.join("tool")).unwrap();
    let prepared =
        PreparedCommand::from_executable(&work, executable, &binding(&work, &scratch), &mut |_| {})
            .unwrap();
    assert_eq!(
        prepared.executable().lookup(),
        bin.join("tool").to_str().unwrap()
    );
    assert_eq!(prepared.floor_denial(), None);
    assert_eq!(excluded(&prepared, &scratch, &Redactor::new()), None);
}

#[test]
fn current_discovery_binds_owned_screening_for_plain_repository_and_linked_worktrees() {
    let (scratch, work, bin) = fixture();
    let redactor = Redactor::new();
    let plain = binding(&work, &scratch);
    assert!(matches!(plain, Binding::Plain(_)));
    let prepared = command(&work, &bin, "tool", &[], &plain);
    assert_eq!(prepared.worktree(), work);
    assert_eq!(excluded(&prepared, &scratch, &redactor), None);
    repository(&work);
    let repo = binding(&work, &scratch);
    assert!(matches!(repo, Binding::Repository { .. }));
    let prepared = command(&work, &bin, "tool", &[], &repo);
    assert_eq!(prepared.worktree(), work);
    assert_eq!(excluded(&prepared, &scratch, &redactor), None);
    let linked_work = scratch.join("linked");
    linked(&work, &linked_work);
    let linked = binding(&linked_work, &scratch);
    let prepared = command(&linked_work, &bin, "tool", &[], &linked);
    assert_eq!(prepared.worktree(), linked_work);
    assert_eq!(excluded(&prepared, &scratch, &redactor), None);
}
