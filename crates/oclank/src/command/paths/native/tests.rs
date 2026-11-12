use super::*;
use crate::fixture::Scratch;
use std::os::unix::fs::symlink;

#[test]
fn existing_paths_agree_with_native_resolution_including_links_before_parent_steps() {
    let scratch = Scratch::created("command-path-walk");
    let work = scratch.join("work");
    let outside = scratch.join("outside");
    fs::create_dir_all(work.join("sub")).unwrap();
    fs::create_dir_all(outside.join("deep")).unwrap();
    fs::write(outside.join("leaf"), b"fixture").unwrap();
    symlink(outside.join("deep"), work.join("link")).unwrap();
    let mut values = Vec::new();
    for path in [
        ".",
        "./sub/..",
        "sub/",
        "sub/.",
        "link/..",
        "link/../leaf",
        "link/./../leaf",
        "/",
        "/../../",
    ] {
        let resolved = resolve(&work, Path::new(path), None, &mut values).unwrap();
        assert_eq!(resolved.presence, Presence::Existing);
        assert_eq!(
            resolved.path,
            fs::canonicalize(work.join(path)).unwrap(),
            "{path}"
        );
    }
    assert_eq!(
        lexical(&work.join("link/../leaf")).unwrap(),
        work.join("leaf")
    );
    assert!(lexical(Path::new("relative")).is_err());
    let long = PathBuf::from(format!("/{}", "a/".repeat(4096)));
    assert!(lexical(&long).unwrap().as_os_str().len() > 4096);
}

#[test]
fn dangling_links_resolve_the_target_and_keep_missing_remainders_distinct() {
    let scratch = Scratch::created("command-path-missing");
    let work = scratch.join("work");
    fs::create_dir(&work).unwrap();
    symlink("missing/../secret.pem", work.join("dangling")).unwrap();
    symlink("dangling", work.join("chain")).unwrap();
    for name in ["dangling", "chain"] {
        let mut values = Vec::new();
        let resolved = resolve(&work, Path::new(name), None, &mut values).unwrap();
        assert_eq!(resolved.path, work.join("secret.pem"));
        assert_eq!(resolved.presence, Presence::Missing);
        assert!(values.contains(&PathBuf::from("missing/../secret.pem")));
        assert!(values.contains(&work.join("missing/../secret.pem")));
    }
    let resolved = resolve(&work, Path::new("missing/a/../b"), None, &mut Vec::new()).unwrap();
    assert_eq!(resolved.path, work.join("missing/b"));
    assert_eq!(resolved.presence, Presence::Missing);
}

#[test]
fn a_regular_file_does_not_satisfy_directory_steps_or_a_link_target_directory_requirement() {
    let scratch = Scratch::created("command-path-directory");
    fs::write(scratch.join("file"), b"fixture").unwrap();
    symlink("file/.", scratch.join("alias")).unwrap();
    for name in [
        "file/",
        "file/.",
        "file/..",
        "file/child",
        "file/./child",
        "alias",
    ] {
        assert!(
            matches!(resolve(&scratch, Path::new(name), None, &mut Vec::new()), Err(error) if error.kind() == io::ErrorKind::NotADirectory),
            "{name}"
        );
    }
}

#[test]
fn forty_links_are_allowed_and_the_next_link_is_a_loop_error() {
    let scratch = Scratch::created("command-path-links");
    fs::write(scratch.join("target"), b"fixture").unwrap();
    for index in (0..40).rev() {
        let target = if index == 39 {
            "target".to_owned()
        } else {
            format!("link{}", index + 1)
        };
        symlink(target, scratch.join(format!("link{index}"))).unwrap();
    }
    let resolved = resolve(&scratch, Path::new("link0"), None, &mut Vec::new()).unwrap();
    assert_eq!(resolved.path, scratch.join("target"));
    assert_eq!(resolved.presence, Presence::Existing);
    symlink("link0", scratch.join("extra")).unwrap();
    assert!(
        matches!(resolve(&scratch, Path::new("extra"), None, &mut Vec::new()), Err(error) if error.raw_os_error() == Some(libc::ELOOP))
    );
}

#[test]
fn a_bare_qualification_observation_is_consumed_without_another_lookup() {
    let scratch = Scratch::created("command-path-observation");
    let file = scratch.join("bare");
    fs::write(&file, b"fixture").unwrap();
    let observation = fs::symlink_metadata(&file).unwrap();
    fs::remove_file(&file).unwrap();
    let resolved = resolve(
        &scratch,
        Path::new("bare"),
        Some(Ok(observation)),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(resolved.presence, Presence::Existing);
    assert_eq!(resolved.path, file);
    assert!(
        matches!(resolve(&scratch, Path::new("bare"), Some(Err(io::ErrorKind::PermissionDenied.into())), &mut Vec::new()), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn native_values_survive_link_expansion_and_parent_normalization_without_utf8_conversion() {
    use std::os::unix::ffi::OsStringExt;

    let scratch = Scratch::created("command-path-native-values");
    fs::create_dir_all(scratch.join("dir/erased")).unwrap();
    let target = PathBuf::from(OsString::from_vec(b"dir/./erased/../safe-\xff".to_vec()));
    symlink(&target, scratch.join("alias")).unwrap();
    let mut values = Vec::new();
    let resolved = resolve(&scratch, Path::new("alias"), None, &mut values).unwrap();
    assert_eq!(resolved.presence, Presence::Missing);
    let expanded = scratch.join(&target);
    let intermediate = scratch.join("dir/erased");
    for expected in [target, expanded, intermediate] {
        assert!(
            values
                .iter()
                .any(|value| value.as_os_str() == expected.as_os_str())
        );
    }
}
