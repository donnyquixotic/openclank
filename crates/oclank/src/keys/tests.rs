use std::env;
use std::fs;

use oclank_core::record::SessionId;

use super::fake::FakeKeychain;
use super::*;

/// A key the redactor knows as a value; it matches no credential pattern.
const KEY: &str = "fixture-key-0123456789";

fn scratch() -> PathBuf {
    let dir = env::temp_dir().join(format!("oclank-keys-{}", SessionId::generate()));
    fs::create_dir_all(dir.join(KEYS_DIR)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.join(KEYS_DIR), fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

fn no_variables(_: &str) -> Option<OsString> {
    None
}

fn endpoint(name: &str) -> EndpointId {
    name.parse::<EndpointId>().unwrap()
}

/// Writes `bytes` as `endpoint`'s key file, readable by its owner alone.
fn key_file(dir: &Path, endpoint: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(KEYS_DIR).join(endpoint);
    fs::write(&path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

/// Asserts that neither the message nor `Debug` of `error` holds `KEY`.
fn withheld(error: &KeyError) {
    for shown in [error.to_string(), format!("{error:?}")] {
        assert!(!shown.contains(KEY), "{shown}");
    }
}

#[test]
fn a_key_is_read_from_each_place() {
    let dir = scratch();
    let keychain = FakeKeychain::with("gw", KEY);
    key_file(&dir, "work", format!("{KEY}\n").as_bytes());
    let variable = |name: &str| (name == "GW_KEY").then(|| OsString::from(KEY));
    let keys = KeyStore::new(&keychain, &dir, &variable);
    for (name, source) in [
        ("gw", KeySource::Keychain),
        ("work", KeySource::File),
        ("ci", KeySource::Env("GW_KEY".to_owned())),
    ] {
        let key = keys.read(&endpoint(name), &source).unwrap();
        let mut redactor = Redactor::new();
        key.register(&mut redactor).unwrap();
        assert_eq!(redactor.redact(KEY), "[REDACTED:credential]", "{name}");
        assert_eq!(format!("{key:?}"), "Key([withheld])");
    }
}

#[test]
fn a_missing_key_names_its_place() {
    let dir = scratch();
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    let cases = [
        (
            KeySource::Keychain,
            "endpoint `gw` has no key in the keychain".to_owned(),
        ),
        (
            KeySource::File,
            format!(
                "endpoint `gw` has no key in {}",
                keys.file(&endpoint("gw")).display()
            ),
        ),
        (
            KeySource::Env("GW_KEY".to_owned()),
            "endpoint `gw` has no key in $GW_KEY".to_owned(),
        ),
    ];
    for (source, message) in cases {
        let error = keys.read(&endpoint("gw"), &source).unwrap_err();
        assert!(matches!(error, KeyError::Missing { .. }), "{error:?}");
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn an_unreachable_keychain_is_an_error_not_a_missing_key() {
    let dir = scratch();
    let keychain = FakeKeychain::unreachable();
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    let error = keys
        .read(&endpoint("gw"), &KeySource::Keychain)
        .unwrap_err();
    assert!(matches!(error, KeyError::Keychain { .. }), "{error:?}");
    assert!(keychain.unavailable().is_some());
    assert!(FakeKeychain::default().unavailable().is_none());
}

#[test]
fn keys_are_trimmed_at_the_end_only() {
    assert_eq!(Key::new(format!("{KEY} \t\r\n")).unwrap().0, KEY);
    assert_eq!(
        Key::new(format!(" {KEY}")).unwrap_err().problem,
        KeyProblem::Alphabet
    );
}

#[test]
fn unusable_keys_are_refused_without_showing_them() {
    let cases = [
        (String::new(), KeyProblem::Empty),
        ("\n\n".to_owned(), KeyProblem::Empty),
        ("short".to_owned(), KeyProblem::TooShort),
        ("k".repeat(MAX_KNOWN_VALUE_BYTES + 1), KeyProblem::TooLong),
        (format!("{KEY} {KEY}"), KeyProblem::Alphabet),
        (format!("{KEY}\u{7}"), KeyProblem::Alphabet),
        (format!("{KEY}\u{a0}x"), KeyProblem::Alphabet),
    ];
    for (text, problem) in cases {
        let refused = Key::new(text).unwrap_err();
        assert_eq!(refused.problem, problem);
        assert_eq!(format!("{:?}", refused.value), "Rejected([withheld])");
    }
    assert!(Key::new("k".repeat(MAX_KNOWN_VALUE_BYTES)).is_ok());
    assert!(Key::new("k".repeat(MIN_KNOWN_VALUE_BYTES)).is_ok());
    let dir = scratch();
    let keychain = FakeKeychain::with("gw", &format!("{KEY} {KEY}"));
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    let error = keys
        .read(&endpoint("gw"), &KeySource::Keychain)
        .unwrap_err();
    assert!(matches!(
        error,
        KeyError::Unusable {
            problem: KeyProblem::Alphabet,
            value: Some(_),
            ..
        }
    ));
    withheld(&error);
    // The refused value can still be withheld from what follows.
    let KeyError::Unusable {
        value: Some(value), ..
    } = error
    else {
        unreachable!()
    };
    let mut redactor = Redactor::new();
    value.withhold(&mut redactor).unwrap();
    assert!(!redactor.redact(&format!("{KEY} {KEY}")).contains(KEY));
}

#[test]
fn a_key_that_is_not_text_is_refused() {
    let dir = scratch();
    key_file(
        &dir,
        "work",
        &[0xff, 0xfe, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46],
    );
    #[cfg(unix)]
    let variable = |_: &str| {
        use std::os::unix::ffi::OsStringExt;
        Some(OsString::from_vec(vec![0xff; 12]))
    };
    #[cfg(windows)]
    let variable = |_: &str| {
        use std::os::windows::ffi::OsStringExt;
        Some(OsString::from_wide(&[0xd800; 12]))
    };
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, &dir, &variable);
    for source in [KeySource::File, KeySource::Env("GW_KEY".to_owned())] {
        let error = keys.read(&endpoint("work"), &source).unwrap_err();
        assert!(
            matches!(
                error,
                KeyError::Unusable {
                    problem: KeyProblem::NotText,
                    ..
                }
            ),
            "{error:?}"
        );
    }
}

#[test]
fn a_key_file_must_be_a_small_regular_file() {
    let dir = scratch();
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    fs::create_dir(dir.join(KEYS_DIR).join("folder")).unwrap();
    key_file(&dir, "large", &vec![b'k'; 8 * 1024 + 1]);
    key_file(&dir, "limit", &[b'k'; 4096]);
    let read = |name: &str| keys.read(&endpoint(name), &KeySource::File);
    assert!(matches!(
        read("folder"),
        Err(KeyError::File {
            source: file::FileError::NotRegular("a directory"),
            ..
        })
    ));
    assert!(matches!(
        read("large"),
        Err(KeyError::File {
            source: file::FileError::TooLarge,
            ..
        })
    ));
    assert!(read("limit").is_ok());
}

#[cfg(unix)]
#[test]
fn a_key_file_others_can_read_or_a_link_is_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = scratch();
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    for mode in [0o640, 0o604, 0o620, 0o602] {
        let path = key_file(&dir, "shared", KEY.as_bytes());
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let error = keys
            .read(&endpoint("shared"), &KeySource::File)
            .unwrap_err();
        assert!(
            matches!(error, KeyError::File { source: file::FileError::Shared(found), .. } if found == mode),
            "{mode:o}: {error:?}"
        );
    }
    // A link is refused by the open itself, to a good key file or to
    // nothing, so none can be swapped in after a check.
    let target = key_file(&dir, "target", KEY.as_bytes());
    symlink(&target, dir.join(KEYS_DIR).join("linked")).unwrap();
    symlink(dir.join("nowhere"), dir.join(KEYS_DIR).join("dangling")).unwrap();
    for name in ["linked", "dangling"] {
        let error = keys.read(&endpoint(name), &KeySource::File).unwrap_err();
        assert!(
            matches!(
                error,
                KeyError::File {
                    source: file::FileError::NotRegular("a symbolic link"),
                    ..
                }
            ),
            "{name}: {error:?}"
        );
    }
    // A FIFO with no writer would block an ordinary open for good.
    let fifo = dir.join(KEYS_DIR).join("fifo");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if made.is_ok_and(|status| status.success()) {
        let error = keys.read(&endpoint("fifo"), &KeySource::File).unwrap_err();
        assert!(matches!(
            error,
            KeyError::File {
                source: file::FileError::NotRegular("a special file"),
                ..
            }
        ));
    }
}

#[test]
fn places_read_as_messages_say_them() {
    assert_eq!(Place::Keychain.to_string(), "the keychain");
    assert_eq!(Place::Variable("GW_KEY".to_owned()).to_string(), "$GW_KEY");
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, Path::new("/config"), &no_variables);
    assert_eq!(
        keys.file(&endpoint("gw")),
        Path::new("/config").join("keys").join("gw")
    );
}

#[cfg(windows)]
#[test]
fn a_linked_key_file_is_refused_where_links_can_be_made() {
    let dir = scratch();
    let keychain = FakeKeychain::default();
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    let target = key_file(&dir, "target", KEY.as_bytes());
    // Making a link needs a privilege or developer mode on Windows.
    if std::os::windows::fs::symlink_file(&target, dir.join(KEYS_DIR).join("linked")).is_ok() {
        let error = keys
            .read(&endpoint("linked"), &KeySource::File)
            .unwrap_err();
        assert!(matches!(
            error,
            KeyError::File {
                source: file::FileError::NotRegular("a symbolic link"),
                ..
            }
        ));
    }
}

#[test]
fn keys_are_ascii_tokens_and_never_part_of_a_marker() {
    let alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._~+/=-";
    for text in [
        alphabet.to_owned(),
        "k".repeat(MIN_KNOWN_VALUE_BYTES),
        "k".repeat(MAX_KNOWN_VALUE_BYTES),
        "endpoint".to_owned(),
        format!("{KEY} \t\r\n"),
    ] {
        assert!(Key::new(text.clone()).is_ok(), "{text:?}");
    }
    let refused = [
        ("k".repeat(MIN_KNOWN_VALUE_BYTES - 1), KeyProblem::TooShort),
        ("k".repeat(MAX_KNOWN_VALUE_BYTES + 1), KeyProblem::TooLong),
        (String::new(), KeyProblem::Empty),
        (format!(" {KEY}"), KeyProblem::Alphabet),
        (format!("{KEY} x"), KeyProblem::Alphabet),
        ("\u{e9}t\u{e9}-key-1234".to_owned(), KeyProblem::Alphabet),
        (format!("{KEY}\u{1b}"), KeyProblem::Alphabet),
        ("[abcdefgh]".to_owned(), KeyProblem::Alphabet),
        ("abc`defgh".to_owned(), KeyProblem::Alphabet),
        ("[REDACTED:credential]".to_owned(), KeyProblem::Alphabet),
    ];
    for (text, problem) in refused {
        assert_eq!(
            Key::new(text.clone()).unwrap_err().problem,
            problem,
            "{text:?}"
        );
    }
    // Every substring of a marker that would otherwise be a key.
    for marker in MARKERS {
        for start in 0..marker.len() {
            for end in start + MIN_KNOWN_VALUE_BYTES..=marker.len() {
                let part = &marker[start..end];
                if part.bytes().all(is_key_byte) {
                    assert_eq!(
                        Key::new(part.to_owned()).unwrap_err().problem,
                        KeyProblem::MarkerCollision,
                        "{part}"
                    );
                }
            }
        }
    }
    for part in ["REDACTED", "credential", "withheld"] {
        assert_eq!(
            Key::new(part.to_owned()).unwrap_err().problem,
            KeyProblem::MarkerCollision
        );
    }
}

/// The spellings `raw` holds once refused, as `withhold` registers them.
fn withheld_from(raw: &str) -> Redactor {
    let refused = Key::new(raw.to_owned()).unwrap_err();
    let mut redactor = Redactor::new();
    refused.value.withhold(&mut redactor).unwrap();
    redactor
}

#[test]
fn refused_spellings_are_held_verbatim_within_their_own_bounds() {
    // Eight bytes as read, seven once trimmed: the read spelling is held.
    let spaced = withheld_from(" a space");
    assert_eq!(
        spaced.redact("it has a space"),
        "it has[REDACTED:credential]"
    );
    assert_eq!(spaced.redact("a space"), "a space");
    // The read spelling and the trimmed one are both held.
    let tabbed = withheld_from(&format!("\t{KEY}"));
    assert_eq!(tabbed.redact(KEY), "[REDACTED:credential]");
    assert_eq!(tabbed.redact(&format!("\t{KEY}")), "[REDACTED:credential]");
    // A read spelling past the bound leaves its trimmed alias held.
    let long = format!(" {}", "k".repeat(MAX_KNOWN_VALUE_BYTES));
    let aliased = withheld_from(&format!("{long} x"));
    assert_eq!(
        aliased.redact(&"k".repeat(MAX_KNOWN_VALUE_BYTES)),
        "k".repeat(MAX_KNOWN_VALUE_BYTES)
    );
    let only_alias = withheld_from(&long);
    assert_eq!(
        only_alias.redact(&"k".repeat(MAX_KNOWN_VALUE_BYTES)),
        "[REDACTED:credential]"
    );
    // Seven bytes everywhere: nothing can be held, and nothing is changed.
    let short = withheld_from(" a spac");
    assert_eq!(short.redact("it has a spac"), "it has a spac");
}

#[test]
fn the_bound_leaves_encodings_and_unread_values_alone() {
    let mut redactor = Redactor::new();
    Key::new("token-0123456789".to_owned())
        .unwrap()
        .register(&mut redactor)
        .unwrap();
    // Its base64 and its first letter as a JSON escape.
    for text in ["dG9rZW4tMDEyMzQ1Njc4OQ==", "\\u0074oken-0123456789"] {
        assert_eq!(redactor.screen(text), text);
    }
    assert_eq!(Redactor::new().screen(KEY), KEY);
}

fn store_with<'a>(keychain: &'a FakeKeychain, dir: &Path) -> KeyStore<'a> {
    KeyStore::new(keychain, dir, &no_variables)
}

#[test]
fn a_save_to_the_keychain_can_be_taken_back() {
    let old = "old-key-0123456789";
    for previous in [None, Some(old)] {
        let dir = scratch();
        let keychain =
            previous.map_or_else(FakeKeychain::default, |old| FakeKeychain::with("gw", old));
        let store = store_with(&keychain, &dir);
        let mut redactor = Redactor::new();
        let key = Key::new(KEY.to_owned()).unwrap();
        let saved = store.save(&endpoint("gw"), &key, &mut redactor).unwrap();
        assert_eq!(saved.source, KeySource::Keychain);
        assert_eq!(keychain.held("gw").as_deref(), Some(KEY));
        if previous.is_some() {
            // What the keychain held was read, so it is withheld too.
            assert_eq!(redactor.redact(old), "[REDACTED:credential]");
        }
        store.undo(&endpoint("gw"), saved.undo).unwrap();
        assert_eq!(keychain.held("gw").as_deref(), previous);
    }
}

#[test]
fn a_save_to_the_file_can_be_taken_back() {
    let old = "old-key-0123456789";
    for previous in [None, Some(old)] {
        let dir = scratch();
        let file = dir.join(KEYS_DIR).join("gw");
        if let Some(old) = previous {
            key_file(&dir, "gw", format!("{old}\n").as_bytes());
        }
        let keychain = FakeKeychain::unreachable();
        let store = store_with(&keychain, &dir);
        let mut redactor = Redactor::new();
        let key = Key::new(KEY.to_owned()).unwrap();
        let saved = store.save(&endpoint("gw"), &key, &mut redactor).unwrap();
        assert_eq!(saved.source, KeySource::File);
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));
        store.undo(&endpoint("gw"), saved.undo).unwrap();
        match previous {
            Some(old) => {
                assert_eq!(fs::read_to_string(&file).unwrap(), format!("{old}\n"));
                assert_eq!(redactor.redact(old), "[REDACTED:credential]");
            }
            None => assert!(!file.exists()),
        }
        let staged: Vec<_> = fs::read_dir(dir.join(KEYS_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| {
                Path::new(name)
                    .extension()
                    .is_some_and(|extension| extension == "new")
            })
            .collect();
        assert_eq!(staged, Vec::<String>::new());
    }
}

#[test]
fn a_keychain_that_keeps_something_else_is_put_back_and_the_value_withheld() {
    let old = "old-key-0123456789";
    let other = "other-key-0123456789";
    for previous in [Some(old), None] {
        let dir = scratch();
        let keychain = FakeKeychain::tampering("gw", previous, other);
        let store = store_with(&keychain, &dir);
        let mut redactor = Redactor::new();
        let key = Key::new(KEY.to_owned()).unwrap();
        let saved = store.save(&endpoint("gw"), &key, &mut redactor).unwrap();
        assert_eq!(saved.source, KeySource::File);
        assert!(matches!(saved.keychain_error, Some(KeychainError::Lost)));
        assert_eq!(keychain.held("gw").as_deref(), previous);
        assert_eq!(redactor.redact(other), "[REDACTED:credential]");
    }
}

#[test]
fn another_writers_staged_file_is_left_alone() {
    let dir = scratch();
    let foreign = dir.join(KEYS_DIR).join("gw.1-0.new");
    fs::write(&foreign, "theirs").unwrap();
    let keychain = FakeKeychain::unreachable();
    let store = store_with(&keychain, &dir);
    let key = Key::new(KEY.to_owned()).unwrap();
    store
        .save(&endpoint("gw"), &key, &mut Redactor::new())
        .unwrap();
    assert_eq!(fs::read_to_string(&foreign).unwrap(), "theirs");
}

#[cfg(unix)]
#[test]
fn a_keys_directory_others_can_enter_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch();
    fs::set_permissions(dir.join(KEYS_DIR), fs::Permissions::from_mode(0o755)).unwrap();
    let keychain = FakeKeychain::unreachable();
    let store = store_with(&keychain, &dir);
    let key = Key::new(KEY.to_owned()).unwrap();
    let error = store
        .save(&endpoint("gw"), &key, &mut Redactor::new())
        .unwrap_err();
    assert!(matches!(
        error,
        KeyError::File {
            source: file::FileError::SharedDir(0o755),
            ..
        }
    ));
    assert!(!dir.join(KEYS_DIR).join("gw").exists());
}

#[cfg(unix)]
#[test]
fn a_keys_directory_that_is_a_link_is_refused_as_such() {
    let dir = scratch();
    let elsewhere = dir.join("elsewhere");
    fs::rename(dir.join(KEYS_DIR), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, dir.join(KEYS_DIR)).unwrap();
    let keychain = FakeKeychain::unreachable();
    let store = store_with(&keychain, &dir);
    let key = Key::new(KEY.to_owned()).unwrap();
    let error = store
        .save(&endpoint("gw"), &key, &mut Redactor::new())
        .unwrap_err();
    assert!(
        matches!(
            error,
            KeyError::File {
                source: file::FileError::DirNotDir,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .ends_with(": the keys directory that holds it is a link or not a directory"),
        "{error}"
    );
    assert!(!elsewhere.join("gw").exists());
}

#[test]
fn a_key_file_whose_save_fails_after_its_rename_keeps_what_it_held() {
    let old = "old-key-0123456789";
    for previous in [Some(old), None] {
        let dir = scratch();
        let file = dir.join(KEYS_DIR).join("gw");
        if let Some(old) = previous {
            key_file(&dir, "gw", format!("{old}\n").as_bytes());
        }
        let keychain = FakeKeychain::unreachable();
        let store = store_with(&keychain, &dir);
        let key = Key::new(KEY.to_owned()).unwrap();
        crate::store::faults::fail_sync_after(0);
        let error = store
            .save(&endpoint("gw"), &key, &mut Redactor::new())
            .unwrap_err();
        assert!(matches!(error, KeyError::File { .. }), "{error:?}");
        match previous {
            Some(old) => assert_eq!(fs::read_to_string(&file).unwrap(), format!("{old}\n")),
            None => assert!(!file.exists()),
        }
    }
}

#[test]
fn a_keychain_write_that_fails_after_taking_effect_is_put_back() {
    let old = "old-key-0123456789";
    for previous in [Some(old), None] {
        let dir = scratch();
        let keychain = FakeKeychain::failing_after_write("gw", previous);
        let store = store_with(&keychain, &dir);
        let key = Key::new(KEY.to_owned()).unwrap();
        let saved = store
            .save(&endpoint("gw"), &key, &mut Redactor::new())
            .unwrap();
        assert_eq!(saved.source, KeySource::File);
        assert!(matches!(
            saved.keychain_error,
            Some(KeychainError::Failed(_))
        ));
        assert_eq!(keychain.held("gw").as_deref(), previous);
        assert_eq!(
            fs::read_to_string(dir.join(KEYS_DIR).join("gw")).unwrap(),
            format!("{KEY}\n")
        );
    }
}
