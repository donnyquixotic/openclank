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
    dir
}

fn no_variables(_: &str) -> Option<OsString> {
    None
}

fn endpoint(name: &str) -> EndpointId {
    EndpointId(name.to_owned())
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
        KeyProblem::Malformed
    );
}

#[test]
fn unusable_keys_are_refused_without_showing_them() {
    let cases = [
        (String::new(), KeyProblem::Empty),
        ("\n\n".to_owned(), KeyProblem::Empty),
        ("short".to_owned(), KeyProblem::TooShort),
        ("k".repeat(MAX_KNOWN_VALUE_BYTES + 1), KeyProblem::TooLong),
        (format!("{KEY} {KEY}"), KeyProblem::Malformed),
        (format!("{KEY}\u{7}"), KeyProblem::Malformed),
        (format!("{KEY}\u{a0}x"), KeyProblem::Malformed),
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
            problem: KeyProblem::Malformed,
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
