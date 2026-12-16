//! Saving the key and the configuration as one change: the lock, the
//! staged files, and what is put back when a part fails.

use std::fs;

use super::*;

#[test]
fn a_configuration_that_cannot_be_written_puts_the_earlier_key_back() {
    let old = "old-key-0123456789";
    for keychain in [
        FakeKeychain::with("openrouter", old),
        FakeKeychain::default(),
    ] {
        let before = keychain.held("openrouter");
        // Between the try and the save, the file becomes unwritable.
        let run = run_hooked(scratch(), &["1", KEY, ""], &keychain, &|dir| {
            fs::create_dir_all(dir.join(config::FILE)).unwrap();
            Ok(Answer::Called)
        });
        assert!(
            matches!(
                run.result,
                Err(SetupError::Config(ConfigError::Read { .. }))
            ),
            "{:?}",
            run.result
        );
        assert_eq!(keychain.held("openrouter"), before);
        assert!(run.withholds(KEY));
        assert!(
            !run.script
                .said
                .iter()
                .any(|line| line.contains("The key is in"))
        );
    }
}

#[test]
fn a_key_file_that_cannot_stay_is_removed_when_the_configuration_fails() {
    let keychain = FakeKeychain::unreachable();
    let run = run_hooked(scratch(), &["1", KEY, ""], &keychain, &|dir| {
        fs::create_dir_all(dir.join(config::FILE)).unwrap();
        Ok(Answer::Called)
    });
    assert!(run.result.is_err());
    assert!(!run.dir.join("keys").join("openrouter").exists());
}

#[test]
fn another_setup_holding_the_lock_stops_this_one_before_it_saves() {
    let dir = scratch();
    let held = config::lock(&dir).unwrap();
    let keychain = FakeKeychain::default();
    let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(Answer::Called));
    assert!(matches!(
        run.result,
        Err(SetupError::Config(ConfigError::Busy { .. }))
    ));
    assert_eq!(keychain.held("openrouter"), None);
    assert!(!run.dir.join(config::FILE).exists());
    drop(held);
}

#[test]
fn saving_leaves_no_staged_file_and_another_writers_untouched() {
    let dir = Scratch::created("setup");
    let foreign = dir.join(".config.toml.openclank-1-0");
    fs::write(&foreign, "theirs").unwrap();
    let run = run_in(
        dir,
        &["1", KEY, ""],
        &FakeKeychain::unreachable(),
        &Ok(Answer::Called),
    );
    run.result.as_ref().unwrap();
    assert_eq!(fs::read_to_string(&foreign).unwrap(), "theirs");
    for place in [run.dir.to_path_buf(), run.dir.join("keys")] {
        let staged = fs::read_dir(&place)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.contains(".openclank-") && name != ".config.toml.openclank-1-0")
            .count();
        assert_eq!(staged, 0, "{}", place.display());
    }
}

#[test]
fn a_key_file_save_that_fails_after_its_rename_saves_nothing() {
    let dir = scratch();
    let keys = dir.join("keys");
    fs::create_dir_all(&keys).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).unwrap();
    }
    crate::filesystem::faults::fail_sync_after(0);
    let run = run_in(
        dir,
        &["1", KEY, ""],
        &FakeKeychain::unreachable(),
        &Ok(Answer::Called),
    );
    assert!(
        matches!(run.result, Err(SetupError::Key(KeyError::File { .. }))),
        "{:?}",
        run.result
    );
    assert!(!keys.join("openrouter").exists());
    assert!(!run.dir.join(config::FILE).exists());
}

#[cfg(unix)]
#[test]
fn a_failed_setup_leaves_no_key_where_a_dangling_key_link_points() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = scratch();
    let keys = dir.join("keys");
    fs::create_dir_all(&keys).unwrap();
    fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).unwrap();
    let elsewhere = Scratch::created("setup-elsewhere");
    symlink(elsewhere.join("openrouter"), keys.join("openrouter")).unwrap();
    // The key file's sync passes; the configuration's fails, and the key
    // file is taken back.
    crate::filesystem::faults::fail_sync_after(1);
    let run = run_in(
        dir,
        &["1", KEY, ""],
        &FakeKeychain::unreachable(),
        &Ok(Answer::Called),
    );
    assert!(run.result.is_err(), "{:?}", run.result);
    assert!(!elsewhere.join("openrouter").exists());
    assert!(fs::symlink_metadata(keys.join("openrouter")).is_err());
}

#[test]
fn a_configuration_write_that_fails_after_its_rename_leaves_both_as_they_were() {
    let before = "# Mine.\n";
    let old = "old-key-0123456789";
    // The keychain takes the key without a sync; the configuration's is the
    // first. With the key in a file, its sync comes first.
    for (keychain, syncs_before) in [
        (FakeKeychain::with("openrouter", old), 0),
        (FakeKeychain::unreachable(), 1),
    ] {
        let dir = Scratch::created("setup");
        fs::write(dir.join(config::FILE), before).unwrap();
        crate::filesystem::faults::fail_sync_after(syncs_before);
        let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(Answer::Called));
        assert!(
            matches!(
                run.result,
                Err(SetupError::Config(ConfigError::Write { .. }))
            ),
            "{:?}",
            run.result
        );
        assert_eq!(run.file(), before);
        if syncs_before == 0 {
            assert_eq!(keychain.held("openrouter").as_deref(), Some(old));
        } else {
            assert!(!run.dir.join("keys").join("openrouter").exists());
        }
    }
}
