use super::*;
use std::os::unix::ffi::OsStringExt;

#[derive(Debug, Eq, PartialEq)]
enum Step {
    Root,
    Current,
    Parent,
    Name(OsString),
}

fn name(text: &str) -> Step {
    Step::Name(OsString::from(text))
}

fn steps(path: &OsStr) -> Vec<Step> {
    let mut cursor = NativePath::new(path).unwrap();
    let mut result = Vec::new();
    while cursor.has_more() {
        result.push(match cursor.next_component().unwrap() {
            NativeComponent::Root => Step::Root,
            NativeComponent::Current => Step::Current,
            NativeComponent::Parent => Step::Parent,
            NativeComponent::Name(name) => Step::Name(name.to_owned()),
        });
    }
    assert_eq!(cursor.next_component(), None);
    assert_eq!(cursor.next_component(), None);
    assert!(!cursor.has_more());
    assert_eq!(cursor.spelling(), path);
    result
}

#[test]
fn native_path_components_preserve_dot_parent_and_terminal_directory_steps() {
    use Step::{Current, Parent, Root};

    for (input, expected) in [
        ("a/./b", vec![name("a"), Current, name("b")]),
        ("link/../target", vec![name("link"), Parent, name("target")]),
        ("a/.", vec![name("a"), Current]),
        ("a/", vec![name("a"), Current]),
        ("a/../", vec![name("a"), Parent, Current]),
        ("./a//", vec![Current, name("a"), Current]),
        ("../a", vec![Parent, name("a")]),
        (
            "/a/./../b/",
            vec![Root, name("a"), Current, Parent, name("b"), Current],
        ),
        (".", vec![Current]),
        ("..", vec![Parent]),
        ("...", vec![name("...")]),
    ] {
        assert_eq!(steps(OsStr::new(input)), expected, "{input}");
    }
}

#[test]
fn native_path_components_treat_linux_slash_sequences_as_separators() {
    use Step::{Current, Root};

    for (input, expected) in [
        ("/", vec![Root]),
        ("//", vec![Root]),
        ("////", vec![Root]),
        ("///a//b", vec![Root, name("a"), name("b")]),
        ("///a//b///", vec![Root, name("a"), name("b"), Current]),
        ("a//b", vec![name("a"), name("b")]),
    ] {
        assert_eq!(steps(OsStr::new(input)), expected, "{input}");
    }
}

#[test]
fn native_path_components_preserve_native_names_without_expansion_or_normalization() {
    let input = OsString::from_vec(b"/\xff/ x \n\r/$HOME/~/*?[]{}\\:!".to_vec());
    assert_eq!(
        steps(&input),
        vec![
            Step::Root,
            Step::Name(OsString::from_vec(vec![0xff])),
            name(" x \n\r"),
            name("$HOME"),
            name("~"),
            name("*?[]{}\\:!"),
        ]
    );
    assert_eq!(
        steps(OsStr::new("e\u{301}/é")),
        vec![name("e\u{301}"), name("é")]
    );
}

#[test]
fn native_path_components_own_the_original_input_and_report_terminal_work() {
    let mut input = OsString::from("entry/");
    let mut cursor = NativePath::new(&input).unwrap();
    input.push("changed");
    assert_eq!(cursor.spelling(), OsStr::new("entry/"));
    assert!(cursor.has_more());
    assert_eq!(
        cursor.next_component(),
        Some(NativeComponent::Name(OsStr::new("entry")))
    );
    assert!(cursor.has_more());
    assert_eq!(cursor.next_component(), Some(NativeComponent::Current));
    assert!(!cursor.has_more());
    assert_eq!(cursor.next_component(), None);
    let mut cursor = NativePath::new(OsStr::new("entry")).unwrap();
    assert_eq!(
        cursor.next_component(),
        Some(NativeComponent::Name(OsStr::new("entry")))
    );
    assert!(!cursor.has_more());
}

#[test]
fn native_path_components_enforce_existing_byte_bound_and_reject_empty_or_nul() {
    for path in [OsStr::new(""), OsStr::from_bytes(b"a\0b")] {
        assert!(matches!(
            NativePath::new(path),
            Err(NativePathError::Invalid)
        ));
    }
    let exact = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    assert_eq!(steps(OsStr::new(&exact)), vec![name(&exact)]);
    let over = "x".repeat(MAX_IDENTITY_PATH_BYTES + 1);
    assert!(matches!(
        NativePath::new(OsStr::new(&over)),
        Err(NativePathError::TooLong)
    ));
}

#[test]
fn native_path_components_errors_are_fixed_without_input_or_library_sources() {
    let mut storage = Vec::<u8>::new();
    let allocation = storage.try_reserve(usize::MAX).unwrap_err();
    let error = NativePathError::from(allocation);
    assert_eq!(error, NativePathError::Storage);
    let Err(invalid) = NativePath::new(OsStr::from_bytes(b"canary\0source")) else {
        panic!("NUL path was accepted");
    };
    let over = "canary-source".repeat(MAX_IDENTITY_PATH_BYTES);
    let Err(too_long) = NativePath::new(OsStr::new(&over)) else {
        panic!("overbound path was accepted");
    };
    for error in [error, invalid, too_long] {
        assert!(std::error::Error::source(&error).is_none());
        assert!(!format!("{error:?}").contains("canary"));
        assert!(!error.to_string().contains("canary"));
    }
}
