use super::*;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};

fn directory(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path
}

fn program(directory: &Path, name: impl AsRef<Path>, mode: u32) -> PathBuf {
    let path = directory.join(name);
    fs::write(&path, b"fixture; never executed").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn search(worktree: &Path, entries: &[&Path]) -> SearchPath {
    SearchPath::new(worktree, Some(&env::join_paths(entries).unwrap())).unwrap()
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn filtering_keeps_first_spelling_and_order_while_deduplicating_resolved_directories() {
    let scratch = Scratch::created("command-search");
    let work = directory(&scratch, "work");
    let first = directory(&scratch, "first");
    let second = directory(&scratch, "second");
    let alias = scratch.join("alias");
    symlink(&first, &alias).unwrap();
    let inside = directory(&work, "bin");
    let inside_alias = scratch.join("inside-alias");
    symlink(&inside, &inside_alias).unwrap();
    let file = program(&scratch, "file", 0o700);
    let path = search(
        &work,
        &[
            Path::new(""),
            Path::new("."),
            Path::new("relative"),
            &scratch.join("missing"),
            &file,
            &inside,
            &inside_alias,
            &alias,
            &second,
            &first,
            &alias,
        ],
    );
    assert_eq!(path.directories, [alias.clone(), second.clone()]);
    program(&first, "tool", 0o700);
    program(&second, "tool", 0o700);
    let prepared = path.prepare(argv(&["tool"])).unwrap();
    assert_eq!(Path::new(prepared.lookup()), alias.join("tool"));
    assert_eq!(Path::new(prepared.canonical()), first.join("tool"));
}

#[test]
fn fallback_is_filtered_and_never_activated_by_an_absent_command() {
    let scratch = Scratch::created("command-fallback");
    let work = directory(&scratch, "work");
    let inside = directory(&work, "bin");
    let inside_alias = scratch.join("inside-alias");
    symlink(&inside, &inside_alias).unwrap();
    let first = directory(&scratch, "first");
    let second = directory(&scratch, "second");
    let alias = scratch.join("alias");
    symlink(&first, &alias).unwrap();
    let file = program(&scratch, "file", 0o700);
    let fallback = [
        work.clone(),
        inside,
        inside_alias,
        PathBuf::from("."),
        scratch.join("missing"),
        file,
        alias.clone(),
        second.clone(),
        first.clone(),
    ];
    program(&first, "tool", 0o700);
    program(&second, "tool", 0o700);
    for supplied in [
        None,
        Some(OsStr::new("")),
        Some(OsStr::new("relative")),
        Some(work.as_os_str()),
    ] {
        let path =
            SearchPath::new_with_fallback(&work, supplied, fallback.iter().cloned()).unwrap();
        assert_eq!(path.directories, [alias.clone(), second.clone()]);
        assert_eq!(
            Path::new(path.prepare(argv(&["tool"])).unwrap().lookup()),
            alias.join("tool")
        );
    }
    assert!(matches!(
        SearchPath::new_with_fallback(
            &work,
            Some(work.as_os_str()),
            [work.clone(), scratch.join("missing")]
        ),
        Err(PrepareError::NoUsableSearchPath)
    ));
    let supplied = env::join_paths([&second]).unwrap();
    let path = SearchPath::new_with_fallback(
        &work,
        Some(&supplied),
        std::iter::once_with(|| panic!("nonempty PATH consulted fallback")),
    )
    .unwrap();
    assert_eq!(path.directories, [second]);
    assert!(matches!(
        path.prepare(argv(&["sh"])),
        Err(PrepareError::NotFound)
    ));
}

#[test]
fn lookup_skips_ineligible_entries_and_preserves_execute_denial_when_exhausted() {
    let scratch = Scratch::created("command-access");
    let work = directory(&scratch, "work");
    let first = directory(&scratch, "first");
    let second = directory(&scratch, "second");
    let path = search(&work, &[&first, &second]);
    let good = program(&second, "tool", 0o700);
    for mode in [0o600, 0o000] {
        program(&first, "tool", mode);
        assert_eq!(
            Path::new(path.prepare(argv(&["tool"])).unwrap().lookup()),
            good
        );
    }
    fs::remove_file(first.join("tool")).unwrap();
    fs::create_dir(first.join("tool")).unwrap();
    assert_eq!(
        Path::new(path.prepare(argv(&["tool"])).unwrap().lookup()),
        good
    );
    fs::remove_file(&good).unwrap();
    fs::remove_dir(first.join("tool")).unwrap();
    program(&first, "tool", 0o600);
    assert!(matches!(
        path.prepare(argv(&["tool"])),
        Err(PrepareError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    fs::remove_file(first.join("tool")).unwrap();
    fs::remove_dir(&first).unwrap();
    fs::write(&first, b"no longer a directory").unwrap();
    program(&second, "tool", 0o700);
    assert_eq!(
        Path::new(path.prepare(argv(&["tool"])).unwrap().lookup()),
        good
    );
}

#[test]
fn slash_forms_use_fixed_worktree_and_never_fall_back_to_search() {
    let scratch = Scratch::created("command-slash");
    let work = directory(&scratch, "work");
    let outside = directory(&scratch, "outside");
    let path = search(&work, &[&outside]);
    let local = program(&work, "tool", 0o700);
    let external = program(&outside, "tool", 0o700);
    for name in ["./tool", local.to_str().unwrap()] {
        let prepared = path.prepare(argv(&[name, "", "--", "a b"])).unwrap();
        assert_eq!(prepared.argv(), argv(&[name, "", "--", "a b"]));
        assert_eq!(Path::new(prepared.canonical()), local);
        assert!(prepared.in_worktree());
    }
    let prepared = path.prepare(argv(&[external.to_str().unwrap()])).unwrap();
    assert_eq!(Path::new(prepared.lookup()), external);
    assert!(!prepared.in_worktree());
    for name in ["./missing", "./tool/child", work.to_str().unwrap()] {
        assert!(matches!(
            path.prepare(argv(&[name])),
            Err(PrepareError::NotFound)
        ));
    }
    program(&work, "denied", 0o600);
    assert!(matches!(
        path.prepare(argv(&["./denied"])),
        Err(PrepareError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
    ));
}

#[test]
fn canonical_components_classify_crossing_links_without_selector_filename_restrictions() {
    let scratch = Scratch::created("command-links");
    let work = directory(&scratch, "work");
    let outside = directory(&scratch, "work-sibling");
    let local = program(&work, "local", 0o700);
    let external = program(&outside, "literal[runner]*?", 0o700);
    symlink(&local, outside.join("alias")).unwrap();
    symlink(&external, work.join("alias")).unwrap();
    let path = search(&work, &[&outside]);
    let prepared = path.prepare(argv(&["alias"])).unwrap();
    assert_eq!(prepared.names(), ["alias", "alias", "local"]);
    assert!(prepared.in_worktree());
    let prepared = path.prepare(argv(&["./alias"])).unwrap();
    assert_eq!(prepared.names(), ["alias", "alias", "literal[runner]*?"]);
    assert_eq!(Path::new(prepared.canonical()), external);
    assert!(!prepared.in_worktree());
    assert!(
        !path
            .prepare(argv(&["literal[runner]*?"]))
            .unwrap()
            .in_worktree()
    );
}

#[test]
fn preparation_moves_argv_and_calls_the_resolver_once_before_lending_complete_bytes() {
    let scratch = Scratch::created("command-once");
    let work = directory(&scratch, "work");
    let bin = directory(&scratch, "bin");
    let executable = program(&bin, "tool", 0o700);
    let path = search(&work, &[&bin]);
    let words = argv(&["tool", "", "-vf", "--x=a b", "\u{1b}"]);
    let pointer = words.as_ptr();
    let count = Cell::new(0);
    let prepared = path
        .prepare_with(words, |word| {
            count.set(count.get() + 1);
            assert_eq!(word, "tool");
            path.resolve(word)
        })
        .unwrap();
    assert_eq!(count.get(), 1);
    assert_eq!(prepared.argv().as_ptr(), pointer);
    assert_eq!(
        prepared.values().collect::<Vec<_>>(),
        [
            b"tool".as_slice(),
            b"",
            b"-vf",
            b"--x=a b",
            b"\x1b",
            executable.as_os_str().as_encoded_bytes(),
            executable.as_os_str().as_encoded_bytes(),
        ]
    );
}

#[test]
fn argument_bounds_are_validated_before_the_resolver_runs() {
    let scratch = Scratch::created("command-bounds");
    let work = directory(&scratch, "work");
    let path = search(&work, &[&scratch]);
    for words in [
        vec![],
        argv(&[""]),
        argv(&["tool", "nul\0word"]),
        vec!["x".into(); 257],
        vec!["x".repeat(8193)],
    ] {
        assert!(matches!(
            path.prepare_with(words, |_| panic!("invalid argv reached lookup")),
            Err(PrepareError::InvalidArguments)
        ));
    }
    for words in [
        vec!["x".repeat(8192)],
        vec!["x".into(); 256],
        argv(&["tool", ""]),
    ] {
        validate(&words).unwrap();
    }
    assert!(matches!(
        validate(&["é".repeat(4097)]),
        Err(PrepareError::InvalidArguments)
    ));
}

#[test]
fn native_errors_stop_search_and_selected_canonicalization_failure_does_not_retry() {
    let scratch = Scratch::created("command-errors");
    let work = directory(&scratch, "work");
    let first = directory(&scratch, "first");
    let second = directory(&scratch, "second");
    program(&second, "tool", 0o700);
    symlink("tool", first.join("tool")).unwrap();
    let path = search(&work, &[&first, &second]);
    assert!(
        matches!(path.prepare(argv(&["tool"])), Err(PrepareError::Io(error)) if !absent(&error) && error.kind() != io::ErrorKind::PermissionDenied)
    );
    fs::remove_file(first.join("tool")).unwrap();
    program(&first, "tool", 0o700);
    let prepared = path.prepare_with(argv(&["tool"]), |word| {
        let selected = path.resolve(word)?;
        fs::remove_file(&selected)?;
        Ok(selected)
    });
    assert!(
        matches!(prepared, Err(PrepareError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(
        matches!(SearchPath::new(Path::new("relative"), None), Err(PrepareError::Io(error)) if error.kind() == io::ErrorKind::InvalidInput)
    );
    assert!(
        matches!(SearchPath::new(&second.join("tool"), None), Err(PrepareError::Io(error)) if error.kind() == io::ErrorKind::NotADirectory)
    );
}

#[test]
fn native_names_are_lossless_and_canonical_length_is_a_byte_bound() {
    let scratch = Scratch::created("command-native-names");
    let work = directory(&scratch, "work");
    let first = directory(&scratch, "first");
    let second = directory(&scratch, "second");
    let invalid = OsString::from_vec(b"invalid-\xff".to_vec());
    let target = program(&first, &invalid, 0o700);
    symlink(&target, first.join("tool")).unwrap();
    program(&second, "tool", 0o700);
    assert!(matches!(
        search(&work, &[&first, &second]).prepare(argv(&["tool"])),
        Err(PrepareError::InvalidUtf8)
    ));
    let invalid_directory = scratch.join(invalid);
    fs::create_dir(&invalid_directory).unwrap();
    assert!(matches!(
        SearchPath::new_with_fallback(&work, None, [invalid_directory.clone(), second.clone()]),
        Err(PrepareError::InvalidUtf8)
    ));
    let path = env::join_paths([&invalid_directory, &second]).unwrap();
    assert!(matches!(
        SearchPath::new(&work, Some(&path)),
        Err(PrepareError::InvalidUtf8)
    ));
    assert_eq!(
        canonical_name(PathBuf::from("x".repeat(4096)))
            .unwrap()
            .len(),
        4096
    );
    for name in ["x".repeat(4097), "é".repeat(2049)] {
        assert!(matches!(
            canonical_name(PathBuf::from(name)),
            Err(PrepareError::CanonicalNameTooLong)
        ));
    }
}
