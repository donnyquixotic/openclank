//! Native non-Unicode names exercise the classification boundary without
//! changing the engine's platform-independent implementation.

#![cfg(test)]

use oclank_core::permissions::matches_builtin_secret_name;
use std::path::Path;

#[cfg(unix)]
#[test]
fn non_utf8_components_cannot_hide_ascii_secret_families() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    for (path, expected) in [
        (b"src/.env.\xff".as_slice(), true),
        (b"src/\xff.PEM", true),
        (b"\xff/.SSH/ordinary", true),
        (b".cargo/credentials\xff", true),
        (b".CONFIG/GH/\xff", true),
        (b"ordinary/\xff.rs", false),
    ] {
        assert_eq!(
            matches_builtin_secret_name(Path::new(OsStr::from_bytes(path))),
            expected
        );
    }
}

#[cfg(windows)]
#[test]
fn unpaired_surrogates_cannot_hide_ascii_secret_families() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    for (prefix, suffix, expected) in [
        ("src/.env.", "", true),
        ("src/", ".PEM", true),
        (".AWS/", "", true),
        ("ordinary/", ".rs", false),
    ] {
        let wide: Vec<u16> = prefix
            .encode_utf16()
            .chain([0xD800])
            .chain(suffix.encode_utf16())
            .collect();
        let path = OsString::from_wide(&wide);
        assert_eq!(matches_builtin_secret_name(Path::new(&path)), expected);
    }
}
