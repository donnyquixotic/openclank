use super::*;
use crate::permissions::{ProtectedLocation, ProtectedPattern};

fn matches(pattern: &str, path: &[&[u8]]) -> bool {
    WorktreeCommandPattern::compile(pattern)
        .unwrap()
        .matches(path)
        .unwrap()
}

#[test]
fn worktree_command_patterns_validate_complete_source_spelling_and_bound() {
    for text in [
        "./bin/helper",
        "./**/**/helper",
        "./ a ",
        "./é",
        "./a/~b",
        "./a/!b",
    ] {
        assert_eq!(
            WorktreeCommandPattern::compile(text).unwrap().as_str(),
            text
        );
    }
    let boundary = format!("./{}", "a".repeat(MAX_WORKTREE_COMMAND_PATTERN_BYTES - 2));
    assert!(WorktreeCommandPattern::compile(&boundary).is_ok());
    for text in ["", &format!("{boundary}a")] {
        assert!(matches!(
            WorktreeCommandPattern::compile(text),
            Err(WorktreeCommandPatternError::Length)
        ));
    }
    for text in ["bin/helper", "/bin/*", "~/bin/helper", "C:/bin/helper"] {
        assert!(matches!(
            WorktreeCommandPattern::compile(text),
            Err(WorktreeCommandPatternError::Prefix)
        ));
    }
    for text in [
        "./", ".//bin", "./bin/", "./a//b", "./.", "./..", "./a/./b", "./a/../b",
    ] {
        assert!(matches!(
            WorktreeCommandPattern::compile(text),
            Err(WorktreeCommandPatternError::Component)
        ));
    }
    for text in [
        "./~a",
        "./!a",
        "./a\\b",
        "./C:a",
        "./a[b]",
        "./a{b}",
        "./$x",
        "./a/$x",
        "./a**",
        "./***",
        "./a/**b",
        "./a\0b",
        "./a\nb",
        "./a\u{7f}b",
        "./a\u{85}b",
    ] {
        assert!(
            matches!(
                WorktreeCommandPattern::compile(text),
                Err(WorktreeCommandPatternError::Syntax)
            ),
            "{text:?}"
        );
    }
}

#[test]
fn worktree_command_patterns_match_only_complete_root_anchored_paths() {
    for (pattern, path, expected) in [
        ("./bin/helper", vec![b"bin".as_slice(), b"helper"], true),
        (
            "./bin/helper",
            vec![b"bin".as_slice(), b"helper", b"child"],
            false,
        ),
        ("./bin/helper", vec![b"bin".as_slice()], false),
        (
            "./bin/helper",
            vec![b"other".as_slice(), b"bin", b"helper"],
            false,
        ),
        ("./bin/*", vec![b"bin".as_slice(), b"helper"], true),
        ("./bin/*", vec![b"bin".as_slice(), b"sub", b"helper"], false),
        ("./bin/**", vec![b"bin".as_slice(), b"sub", b"helper"], true),
        ("./bin/**", vec![b"bin".as_slice()], true),
        ("./**/helper", vec![b"helper".as_slice()], true),
        ("./**/**/helper", vec![b"bin".as_slice(), b"helper"], true),
        (
            "./bin/**/helper",
            vec![b"bin".as_slice(), b"helper", b"child"],
            false,
        ),
        ("./bin/helper", vec![], false),
        ("./**", vec![], true),
    ] {
        assert_eq!(matches(pattern, &path), expected, "{pattern} {path:?}");
    }
    let protection: ProtectedPattern = "bin/helper".parse().unwrap();
    assert_eq!(
        protection.classify(&[b"bin"]).unwrap(),
        ProtectedLocation::Reserved
    );
    assert_eq!(
        protection.classify(&[b"bin", b"helper", b"child"]).unwrap(),
        ProtectedLocation::Protected
    );
    assert!(!matches("./bin/helper", &[b"bin"]));
    assert!(!matches("./bin/helper", &[b"bin", b"helper", b"child"]));
}

#[test]
fn worktree_command_patterns_compare_native_bytes_without_projection() {
    for (pattern, path, expected) in [
        ("./bin/helper", b"Helper".as_slice(), false),
        ("./bin/é", "e\u{301}".as_bytes(), false),
        ("./bin/?", "é".as_bytes(), false),
        ("./bin/??", "é".as_bytes(), true),
        ("./bin/?", b"\xff".as_slice(), true),
        ("./bin/a*b?c", b"axxxbzc".as_slice(), true),
        ("./bin/a*b?c", b"axxxbc".as_slice(), false),
        ("./bin/ helper ", b"helper".as_slice(), false),
        ("./bin/ helper ", b" helper ".as_slice(), true),
    ] {
        assert_eq!(
            matches(pattern, &[b"bin", path]),
            expected,
            "{pattern} {path:?}"
        );
    }
}

#[test]
fn worktree_command_patterns_validate_all_candidate_components_before_matching() {
    for part in [b"".as_slice(), b".", b"..", b"a/b", b"a\0b"] {
        for text in ["./**", "./bin", "./other"] {
            let pattern = WorktreeCommandPattern::compile(text).unwrap();
            assert_eq!(
                pattern.matches(&[b"bin", part]),
                Err(WorktreeCommandPatternError::Candidate)
            );
        }
    }
}

#[test]
fn worktree_command_patterns_bound_adversarial_recursive_and_byte_states() {
    let pattern = format!("./{}z", "**/".repeat(1_000));
    let mut path = vec![b"a".as_slice(); 1_000];
    assert!(!matches(&pattern, &path));
    path.push(b"z");
    assert!(matches(&pattern, &path));
    let pattern = format!("./{}z", "*a".repeat(1_000));
    let name = "a".repeat(1_000);
    assert!(!matches(&pattern, &[name.as_bytes()]));
    assert!(matches(&pattern, &[format!("{name}z").as_bytes()]));
}

#[test]
fn worktree_command_patterns_agree_with_independent_small_language_enumeration() {
    let words = [b"a".as_slice(), b"b", b"ab"];
    let mut paths = vec![Vec::new()];
    for _ in 0..3 {
        let prior = paths.clone();
        for path in prior {
            for word in words {
                let mut next = path.clone();
                next.push(word);
                paths.push(next);
            }
        }
    }
    for first in ["a", "b", "*", "?", "a*", "*b", "**"] {
        for last in ["a", "b", "*", "?", "**"] {
            let text = format!("./{first}/{last}");
            let pattern = WorktreeCommandPattern::compile(&text).unwrap();
            for path in &paths {
                assert_eq!(
                    pattern.matches(path).unwrap(),
                    reference(&[first, last], path),
                    "{text} {path:?}"
                );
            }
        }
    }
}

fn reference(pattern: &[&str], path: &[&[u8]]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|end| reference(rest, &path[end..])),
        Some((part, rest)) => path.split_first().is_some_and(|(word, tail)| {
            reference_word(part.as_bytes(), word) && reference(rest, tail)
        }),
    }
}

fn reference_word(pattern: &[u8], word: &[u8]) -> bool {
    match pattern.split_first() {
        None => word.is_empty(),
        Some((b'*', rest)) => (0..=word.len()).any(|end| reference_word(rest, &word[end..])),
        Some((byte, rest)) => word.split_first().is_some_and(|(first, tail)| {
            (*byte == b'?' || byte == first) && reference_word(rest, tail)
        }),
    }
}

#[test]
fn worktree_command_pattern_errors_keep_only_fixed_causes_without_sources() {
    let text = "./canary-$password";
    let error = WorktreeCommandPattern::compile(text).unwrap_err();
    for message in [error.to_string(), format!("{error:?}")] {
        assert!(!message.contains("canary"));
        assert!(!message.contains("password"));
    }
    assert!(std::error::Error::source(&error).is_none());
    let overflow = Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err();
    let storage = WorktreeCommandPatternError::from(overflow);
    assert_eq!(
        storage.to_string(),
        "worktree command pattern storage is unavailable"
    );
    assert_eq!(format!("{storage:?}"), "Storage");
    assert!(std::error::Error::source(&storage).is_none());
}
