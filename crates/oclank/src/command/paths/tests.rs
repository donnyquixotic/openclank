mod inputs;

use super::*;
use crate::command::{PreparedCommand, SearchPath};
use crate::fixture::Scratch;
use crate::repository::Binding;
use oclank_core::permissions::{
    CommandScreenDenial, SecretExclusions, builtin_policy, command_screen,
};
use oclank_core::record::{PermissionMode, Policy, SandboxKind, SandboxState};
use oclank_core::redact::Redactor;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};

const KEY: &str = "command-path-fixture-key";

fn policy() -> Policy {
    builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

fn fixture() -> (Scratch, PathBuf, PathBuf, DataRoots) {
    let scratch = Scratch::created("command-paths");
    let work = scratch.join("work");
    let bin = scratch.join("bin");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("tool"), b"never executed").unwrap();
    fs::set_permissions(bin.join("tool"), fs::Permissions::from_mode(0o700)).unwrap();
    let data = DataRoots::new(
        &scratch.join("recorded-data"),
        &scratch.join("canonical-data"),
    )
    .unwrap();
    (scratch, work, bin, data)
}

fn prepared_command(work: &Path, bin: &Path, args: &[&str]) -> PreparedCommand {
    from_argv(
        work,
        bin,
        std::iter::once("tool")
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect(),
    )
}

fn from_argv(work: &Path, bin: &Path, argv: Vec<String>) -> PreparedCommand {
    let path = std::env::join_paths([bin]).unwrap();
    SearchPath::new(work, Some(&path))
        .unwrap()
        .prepare_command(argv, &Binding::Plain(work.to_str().unwrap().to_owned()))
        .unwrap()
}

fn screen(
    command: &PreparedCommand,
    data: &DataRoots,
    snapshot: &Policy,
    live: &Policy,
    redactor: &Redactor,
) -> Option<CommandScreenDenial> {
    command_screen(
        redactor,
        snapshot,
        live,
        &command.values(data).collect::<Vec<_>>(),
        &command.spellings().collect::<Vec<_>>(),
        data.spellings(),
    )
}

#[test]
fn extraction_is_independent_literal_unicode_aware_and_skips_empty_substrings() {
    for (word, expected) in [
        ("", vec![]),
        ("--", vec!["--"]),
        ("--x=", vec!["--x=", "x="]),
        ("ab.env", vec!["ab.env", ".env"]),
        ("--.env", vec!["--.env", ".env"]),
        ("éx.env", vec!["éx.env", ".env"]),
        ("éé", vec!["éé"]),
        ("a=b=c", vec!["a=b=c", "b=c", "b=c"]),
        ("-f.env", vec!["-f.env", ".env"]),
    ] {
        assert_eq!(
            path_candidates(word).collect::<Vec<_>>(),
            expected,
            "{word}"
        );
    }
}

#[test]
fn real_preparation_screens_literal_candidates_and_bare_entries_without_a_terminator_state() {
    let redactor = Redactor::new();
    let (_scratch, work, bin, data) = fixture();
    fs::write(work.join("existing.pem"), b"fixture").unwrap();
    symlink("absent.pem", work.join("bare-link")).unwrap();
    let policy = policy();
    for (args, expected) in [
        (vec![".env"], true),
        (vec!["--env-file=.env"], true),
        (vec!["-f.env"], true),
        (vec!["sub/../.env"], true),
        (vec!["~/.ssh/id_ed25519"], true),
        (vec!["--", "ab.env"], true),
        (vec!["--.env"], true),
        (vec!["éx.env"], true),
        (vec!["existing.pem"], true),
        (vec!["bare-link"], true),
        (vec!["missing.pem"], false),
        (vec!["", "--x="], false),
    ] {
        let command = prepared_command(&work, &bin, &args);

        assert_eq!(
            screen(&command, &data, &policy, &policy, &redactor),
            expected.then_some(CommandScreenDenial::SecretExclusion),
            "{args:?}"
        );
    }
}

#[test]
fn lexical_and_resolved_paths_use_inside_relative_and_outside_absolute_coordinates() {
    let redactor = Redactor::new();
    let (scratch, work, bin, data) = fixture();
    let outside = scratch.join("outside");
    fs::create_dir_all(outside.join("deep")).unwrap();
    symlink(outside.join("deep"), work.join("alias")).unwrap();
    let mut snapshot = policy();
    snapshot.secret_exclusions = Some(SecretExclusions::new(["outside/secret".parse().unwrap()]));
    let live = policy();
    let command = prepared_command(&work, &bin, &["alias/../secret"]);

    let spellings = command.spellings().collect::<Vec<_>>();
    assert!(
        spellings
            .iter()
            .any(|pair| pair.restriction_spelling.components() == [b"secret".to_vec()])
    );
    assert!(
        spellings
            .iter()
            .any(
                |pair| pair.absolute_spelling.components().last() == Some(&b"secret".to_vec())
                    && pair.restriction_spelling == pair.absolute_spelling
            )
    );
    for (snapshot, live) in [(&snapshot, &live), (&live, &snapshot)] {
        assert_eq!(
            screen(&command, &data, snapshot, live, &redactor),
            Some(CommandScreenDenial::SecretExclusion)
        );
    }
}

#[test]
fn both_data_roots_cover_aliases_and_executables_without_prefix_siblings() {
    let redactor = Redactor::new();
    let (scratch, work, bin, data) = fixture();
    let policy = policy();
    for (name, expected) in [
        ("recorded-data/new", true),
        ("canonical-data/new", true),
        ("recorded-data-other/new", false),
    ] {
        symlink(scratch.join(name), work.join("alias")).unwrap();
        let command = prepared_command(&work, &bin, &["alias"]);

        assert_eq!(
            screen(&command, &data, &policy, &policy, &redactor),
            expected.then_some(CommandScreenDenial::SecretExclusion),
            "{name}"
        );
        fs::remove_file(work.join("alias")).unwrap();
    }
    fs::create_dir(work.join("canonical-state")).unwrap();
    symlink("canonical-state", work.join("state")).unwrap();
    let inside = DataRoots::new(&work.join("state"), &work.join("canonical-state")).unwrap();
    let command = prepared_command(&work, &bin, &["./state/new"]);

    assert_eq!(
        screen(&command, &inside, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    let command = prepared_command(&work, &bin, &[]);
    let data = DataRoots::new(&bin, &bin).unwrap();
    fs::remove_file(bin.join("tool")).unwrap();

    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn executable_lookup_and_canonical_spellings_participate_without_another_resolution() {
    let redactor = Redactor::new();
    let (_scratch, work, bin, data) = fixture();
    fs::rename(bin.join("tool"), bin.join("secret.pem")).unwrap();
    symlink("secret.pem", bin.join("tool")).unwrap();
    let command = prepared_command(&work, &bin, &[]);
    fs::remove_file(bin.join("tool")).unwrap();
    fs::remove_file(bin.join("secret.pem")).unwrap();

    assert!(!command.unresolvable());
    let policy = policy();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    fs::write(bin.join("safe"), b"never executed").unwrap();
    fs::set_permissions(bin.join("safe"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink("safe", bin.join("lookup.pem")).unwrap();
    let command = from_argv(&work, &bin, vec!["lookup.pem".into()]);
    fs::remove_file(bin.join("lookup.pem")).unwrap();
    fs::remove_file(bin.join("safe")).unwrap();

    assert!(!command.unresolvable());
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn native_failures_keep_lexical_spellings_and_do_not_stop_later_credential_collection() {
    let (_scratch, work, bin, data) = fixture();
    fs::write(work.join("file"), b"fixture").unwrap();
    symlink("loop", work.join("loop")).unwrap();
    fs::create_dir(work.join(OsString::from_vec(vec![0xff]))).unwrap();
    fs::create_dir(work.join(KEY)).unwrap();
    let mut target_bytes = vec![0xff];
    target_bytes.extend_from_slice(format!("/../{KEY}/../file/child").as_bytes());
    let target = OsString::from_vec(target_bytes);
    symlink(&target, work.join("later")).unwrap();
    let command = prepared_command(&work, &bin, &[".env", "loop", "file/..", "later"]);

    assert!(command.unresolvable());
    assert_eq!(command.errors().count(), 3);
    assert_eq!(
        command.errors().last().unwrap().kind(),
        io::ErrorKind::NotADirectory
    );
    assert!(
        command
            .errors()
            .any(|error| error.kind() == io::ErrorKind::NotADirectory)
    );
    assert!(
        command
            .errors()
            .any(|error| error.raw_os_error() == Some(libc::ELOOP))
    );
    let policy = policy();
    let mut redactor = Redactor::new();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    redactor.add_known_value(KEY).unwrap();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    assert!(
        command
            .values(&data)
            .any(|value| value == target.as_bytes())
    );
}

#[test]
fn complete_joined_and_normalized_values_survive_coordinate_shortening() {
    let (scratch, work, bin, data) = fixture();
    let keyed = work.join(KEY);
    fs::create_dir(&keyed).unwrap();
    let command = prepared_command(&keyed, &bin, &[]);

    let policy = policy();
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::write(work.join("safe-tool"), b"never executed").unwrap();
    fs::set_permissions(work.join("safe-tool"), fs::Permissions::from_mode(0o700)).unwrap();
    let command = from_argv(
        &work,
        &bin,
        vec![keyed.join("../safe-tool").to_str().unwrap().to_owned()],
    );

    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::write(work.join("safe"), b"a nondirectory traversal").unwrap();
    let command = prepared_command(&work, &bin, &["safe/./new"]);

    let full = work.join("safe/new");
    let mut redactor = Redactor::new();
    redactor.add_known_value(full.to_str().unwrap()).unwrap();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    let raw = scratch.join("erased-key/../recorded");
    let data = DataRoots::new(&raw, &scratch.join("canonical")).unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value("erased-key").unwrap();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
}

#[test]
fn actual_root_is_distinct_from_unavailable_or_invalid_data_paths() {
    let redactor = Redactor::new();
    let (_scratch, work, bin, _) = fixture();
    let data = DataRoots::new(Path::new("/"), Path::new("/")).unwrap();
    assert!(
        data.spellings()
            .iter()
            .all(|spelling| spelling.components().is_empty())
    );
    let command = prepared_command(&work, &bin, &[]);

    let policy = policy();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    for invalid in [
        Path::new(""),
        Path::new("relative"),
        Path::new("/nul\0path"),
    ] {
        assert!(matches!(
            DataRoots::new(invalid, Path::new("/")),
            Err(PrepareError::InvalidPath)
        ));
        assert!(matches!(
            DataRoots::new(Path::new("/"), invalid),
            Err(PrepareError::InvalidPath)
        ));
        assert!(matches!(
            PreparedInputs::new(invalid, command.executable()),
            Err(PrepareError::InvalidPath)
        ));
    }
    for invalid in ["/a/../canonical", "/a/./canonical", "//canonical"] {
        assert!(matches!(
            DataRoots::new(Path::new("/recorded"), Path::new(invalid)),
            Err(PrepareError::InvalidPath)
        ));
    }
    assert!(matches!(
        PreparedInputs::new(Path::new("/a/../work"), command.executable()),
        Err(PrepareError::InvalidPath)
    ));
}

#[test]
fn resolved_roots_retain_existing_versus_missing_results_without_relooking() {
    let (_scratch, work, bin, data) = fixture();
    let mut missing_root = work.join("uncreated");
    for _ in work.components() {
        missing_root.push("..");
    }
    symlink(&missing_root, work.join("missing-root")).unwrap();
    symlink("/", work.join("real-root")).unwrap();
    let missing = prepared_command(&work, &bin, &["missing-root"]);
    let existing = prepared_command(&work, &bin, &["real-root"]);
    fs::remove_file(work.join("missing-root")).unwrap();
    fs::remove_file(work.join("real-root")).unwrap();
    assert_eq!(
        missing.resolved_paths().collect::<Vec<_>>(),
        [("missing-root", Path::new("/"), native::Presence::Missing)]
    );
    assert_eq!(
        existing.resolved_paths().collect::<Vec<_>>(),
        [("real-root", Path::new("/"), native::Presence::Existing)]
    );
    assert_eq!(
        missing.floor_facts().root_targets,
        oclank_core::permissions::RootTargets::NoRoot
    );
    assert_eq!(
        existing.floor_facts().root_targets,
        oclank_core::permissions::RootTargets::RootOrUnavailable
    );
    let policy = policy();
    let redactor = Redactor::new();
    assert_eq!(screen(&missing, &data, &policy, &policy, &redactor), None);
    assert_eq!(screen(&existing, &data, &policy, &policy, &redactor), None);
}

#[test]
fn failed_qualified_paths_keep_their_lexical_exclusions() {
    let (_scratch, work, bin, data) = fixture();
    for name in ["file.pem", "le.pem"] {
        fs::write(work.join(name), b"fixture").unwrap();
    }
    let command = prepared_command(&work, &bin, &["file.pem/child"]);

    assert!(command.unresolvable());
    assert_eq!(command.errors().count(), 2);
    assert!(
        command
            .errors()
            .all(|error| error.kind() == io::ErrorKind::NotADirectory)
    );
    let policy = policy();
    let redactor = Redactor::new();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    let search = SearchPath::new(&work, Some(&std::env::join_paths([&bin]).unwrap())).unwrap();
    fs::remove_dir_all(&work).unwrap();
    fs::write(&work, b"the selected worktree path changed").unwrap();
    let command = search
        .prepare_command(
            vec!["tool".into(), "safe".into()],
            &Binding::Plain(work.to_str().unwrap().to_owned()),
        )
        .unwrap();

    assert!(command.unresolvable());
    let mut policy = policy;
    policy.secret_exclusions = Some(SecretExclusions::new(["safe".parse().unwrap()]));
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn raw_joined_expanded_and_intermediate_values_are_screened_before_normalization_erases_them() {
    let (_scratch, work, bin, data) = fixture();
    let policy = policy();
    let command = prepared_command(&work, &bin, &["erased/./../safe"]);

    let mut redactor = Redactor::new();
    redactor
        .add_known_value(work.join("erased/./../safe").to_str().unwrap())
        .unwrap();
    assert_eq!(
        screen(&command, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::create_dir_all(work.join("dir/erased")).unwrap();
    symlink("dir/./erased/../safe", work.join("normalized-link")).unwrap();
    let command = prepared_command(&work, &bin, &["normalized-link"]);

    for key in [work.join("dir/./erased/../safe"), work.join("dir/erased")] {
        let mut redactor = Redactor::new();
        redactor.add_known_value(key.to_str().unwrap()).unwrap();
        assert_eq!(
            screen(&command, &data, &policy, &policy, &redactor),
            Some(CommandScreenDenial::Credential)
        );
    }
}
