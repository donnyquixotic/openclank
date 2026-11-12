use super::*;
use crate::command::SearchPath;
use crate::fixture::Scratch;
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

fn prepared_executable(work: &Path, bin: &Path, args: &[&str]) -> PreparedExecutable {
    let path = std::env::join_paths([bin]).unwrap();
    SearchPath::new(work, Some(&path))
        .unwrap()
        .prepare(
            std::iter::once("tool")
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect(),
        )
        .unwrap()
}

fn screen(
    paths: &PreparedPaths,
    executable: &PreparedExecutable,
    data: &DataRoots,
    snapshot: &Policy,
    live: &Policy,
    redactor: &Redactor,
) -> Option<CommandScreenDenial> {
    command_screen(
        redactor,
        snapshot,
        live,
        &paths.values(executable, data).collect::<Vec<_>>(),
        &paths.spellings().collect::<Vec<_>>(),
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
        let executable = prepared_executable(&work, &bin, &args);
        let paths = PreparedPaths::new(&work, &executable).unwrap();
        assert_eq!(
            screen(&paths, &executable, &data, &policy, &policy, &redactor),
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
    let executable = prepared_executable(&work, &bin, &["alias/../secret"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    let spellings = paths.spellings().collect::<Vec<_>>();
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
            screen(&paths, &executable, &data, snapshot, live, &redactor),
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
        let executable = prepared_executable(&work, &bin, &["alias"]);
        let paths = PreparedPaths::new(&work, &executable).unwrap();
        assert_eq!(
            screen(&paths, &executable, &data, &policy, &policy, &redactor),
            expected.then_some(CommandScreenDenial::SecretExclusion),
            "{name}"
        );
        fs::remove_file(work.join("alias")).unwrap();
    }
    fs::create_dir(work.join("canonical-state")).unwrap();
    symlink("canonical-state", work.join("state")).unwrap();
    let inside = DataRoots::new(&work.join("state"), &work.join("canonical-state")).unwrap();
    let executable = prepared_executable(&work, &bin, &["./state/new"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert_eq!(
        screen(&paths, &executable, &inside, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    let executable = prepared_executable(&work, &bin, &[]);
    let data = DataRoots::new(&bin, &bin).unwrap();
    fs::remove_file(bin.join("tool")).unwrap();
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn executable_lookup_and_canonical_spellings_participate_without_another_resolution() {
    let redactor = Redactor::new();
    let (_scratch, work, bin, data) = fixture();
    fs::rename(bin.join("tool"), bin.join("secret.pem")).unwrap();
    symlink("secret.pem", bin.join("tool")).unwrap();
    let executable = prepared_executable(&work, &bin, &[]);
    fs::remove_file(bin.join("tool")).unwrap();
    fs::remove_file(bin.join("secret.pem")).unwrap();
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert!(!paths.unresolvable());
    let policy = policy();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    fs::write(bin.join("safe"), b"never executed").unwrap();
    fs::set_permissions(bin.join("safe"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink("safe", bin.join("lookup.pem")).unwrap();
    let search = SearchPath::new(&work, Some(&std::env::join_paths([&bin]).unwrap())).unwrap();
    let executable = search.prepare(vec!["lookup.pem".into()]).unwrap();
    fs::remove_file(bin.join("lookup.pem")).unwrap();
    fs::remove_file(bin.join("safe")).unwrap();
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert!(!paths.unresolvable());
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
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
    let executable = prepared_executable(&work, &bin, &[".env", "loop", "file/..", "later"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert!(paths.unresolvable());
    assert_eq!(paths.errors().len(), 3);
    assert_eq!(
        paths.errors().last().unwrap().kind(),
        io::ErrorKind::NotADirectory
    );
    assert!(
        paths
            .errors()
            .iter()
            .any(|error| error.kind() == io::ErrorKind::NotADirectory)
    );
    assert!(
        paths
            .errors()
            .iter()
            .any(|error| error.raw_os_error() == Some(libc::ELOOP))
    );
    let policy = policy();
    let mut redactor = Redactor::new();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    redactor.add_known_value(KEY).unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    assert!(
        paths
            .values(&executable, &data)
            .any(|value| value == target.as_bytes())
    );
}

#[test]
fn complete_joined_and_normalized_values_survive_coordinate_shortening() {
    let (scratch, work, bin, data) = fixture();
    let keyed = work.join(KEY);
    fs::create_dir(&keyed).unwrap();
    let executable = prepared_executable(&keyed, &bin, &[]);
    let paths = PreparedPaths::new(&keyed, &executable).unwrap();
    let policy = policy();
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::write(work.join("safe-tool"), b"never executed").unwrap();
    fs::set_permissions(work.join("safe-tool"), fs::Permissions::from_mode(0o700)).unwrap();
    let search = SearchPath::new(&work, Some(&std::env::join_paths([&bin]).unwrap())).unwrap();
    let executable = search
        .prepare(vec![
            keyed.join("../safe-tool").to_str().unwrap().to_owned(),
        ])
        .unwrap();
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::write(work.join("safe"), b"a nondirectory traversal").unwrap();
    let executable = prepared_executable(&work, &bin, &["safe/./new"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    let full = work.join("safe/new");
    let mut redactor = Redactor::new();
    redactor.add_known_value(full.to_str().unwrap()).unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    let raw = scratch.join("erased-key/../recorded");
    let data = DataRoots::new(&raw, &scratch.join("canonical")).unwrap();
    let mut redactor = Redactor::new();
    redactor.add_known_value("erased-key").unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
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
    let executable = prepared_executable(&work, &bin, &[]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    let policy = policy();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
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
            PreparedPaths::new(invalid, &executable),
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
        PreparedPaths::new(Path::new("/a/../work"), &executable),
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
    let executable = prepared_executable(&work, &bin, &["missing-root", "real-root"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    fs::remove_file(work.join("missing-root")).unwrap();
    fs::remove_file(work.join("real-root")).unwrap();
    assert_eq!(
        paths.resolved_paths().collect::<Vec<_>>(),
        [
            ("missing-root", Path::new("/"), native::Presence::Missing),
            ("real-root", Path::new("/"), native::Presence::Existing),
        ]
    );
    let policy = policy();
    let redactor = Redactor::new();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        None
    );
}

#[test]
fn failed_qualified_paths_keep_their_lexical_exclusions() {
    let (_scratch, work, bin, data) = fixture();
    for name in ["file.pem", "le.pem"] {
        fs::write(work.join(name), b"fixture").unwrap();
    }
    let executable = prepared_executable(&work, &bin, &["file.pem/child"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert!(paths.unresolvable());
    assert_eq!(paths.errors().len(), 2);
    assert!(
        paths
            .errors()
            .iter()
            .all(|error| error.kind() == io::ErrorKind::NotADirectory)
    );
    let policy = policy();
    let redactor = Redactor::new();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
    let executable = prepared_executable(&work, &bin, &["safe"]);
    fs::remove_dir_all(&work).unwrap();
    fs::write(&work, b"the selected worktree path changed").unwrap();
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    assert!(paths.unresolvable());
    let mut policy = policy;
    policy.secret_exclusions = Some(SecretExclusions::new(["safe".parse().unwrap()]));
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::SecretExclusion)
    );
}

#[test]
fn raw_joined_expanded_and_intermediate_values_are_screened_before_normalization_erases_them() {
    let (_scratch, work, bin, data) = fixture();
    let policy = policy();
    let executable = prepared_executable(&work, &bin, &["erased/./../safe"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    let mut redactor = Redactor::new();
    redactor
        .add_known_value(work.join("erased/./../safe").to_str().unwrap())
        .unwrap();
    assert_eq!(
        screen(&paths, &executable, &data, &policy, &policy, &redactor),
        Some(CommandScreenDenial::Credential)
    );
    fs::create_dir_all(work.join("dir/erased")).unwrap();
    symlink("dir/./erased/../safe", work.join("normalized-link")).unwrap();
    let executable = prepared_executable(&work, &bin, &["normalized-link"]);
    let paths = PreparedPaths::new(&work, &executable).unwrap();
    for key in [work.join("dir/./erased/../safe"), work.join("dir/erased")] {
        let mut redactor = Redactor::new();
        redactor.add_known_value(key.to_str().unwrap()).unwrap();
        assert_eq!(
            screen(&paths, &executable, &data, &policy, &policy, &redactor),
            Some(CommandScreenDenial::Credential)
        );
    }
}
