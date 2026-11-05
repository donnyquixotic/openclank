use super::*;

fn classify(pattern: &str, path: &[&[u8]]) -> ProtectedLocation {
    pattern
        .parse::<ProtectedPattern>()
        .unwrap()
        .classify(path)
        .unwrap()
}

#[test]
fn protected_patterns_validate_exact_source_syntax_and_byte_bounds() {
    for text in [
        "private",
        " src ",
        "**/**/keep",
        "é",
        "a/~b",
        "a/!b",
        "a%20b",
    ] {
        let pattern: ProtectedPattern = text.parse().unwrap();
        assert_eq!(pattern.as_str(), text);
    }
    let boundary = "a".repeat(MAX_PROTECTED_PATTERN_BYTES);
    assert!(boundary.parse::<ProtectedPattern>().is_ok());
    for text in ["", &format!("{boundary}a")] {
        assert!(matches!(
            text.parse::<ProtectedPattern>(),
            Err(ProtectedPatternError::Length)
        ));
    }
    for text in ["/a", "a/", "a//b", ".", "..", "a/./b", "a/../b"] {
        assert!(matches!(
            text.parse::<ProtectedPattern>(),
            Err(ProtectedPatternError::Component)
        ));
    }
    for text in [
        "~a", "!a", "a\\b", "C:a", "a[b]", "a{b}", "$x", "a/$x", "a**", "***", "a/**b", "a\0b",
        "a\nb", "a\u{7f}b", "a\u{85}b",
    ] {
        assert!(
            matches!(
                text.parse::<ProtectedPattern>(),
                Err(ProtectedPatternError::Syntax)
            ),
            "{text:?}"
        );
    }
}

#[test]
fn protected_patterns_anchor_at_root_and_protect_matched_subtrees() {
    use ProtectedLocation::{Protected, Reserved, Unprotected};
    for (pattern, path, expected) in [
        ("private", vec![], Reserved),
        ("private", vec![b"private".as_slice()], Protected),
        (
            "private",
            vec![b"private".as_slice(), b"a", b"b"],
            Protected,
        ),
        ("private", vec![b"src".as_slice(), b"private"], Unprotected),
        ("private", vec![b"Private".as_slice()], Unprotected),
        ("private/**", vec![b"private".as_slice()], Protected),
        ("src/**/keep", vec![b"src".as_slice(), b"keep"], Protected),
        (
            "src/**/keep",
            vec![b"src".as_slice(), b"a", b"keep", b"b"],
            Protected,
        ),
        (
            "**/private",
            vec![b"a".as_slice(), b"private", b"b"],
            Protected,
        ),
        ("**/**", vec![], Protected),
    ] {
        assert_eq!(classify(pattern, &path), expected, "{pattern} {path:?}");
    }
}

#[test]
fn protected_patterns_reserve_symbolic_future_descendants_regardless_of_entry_kind() {
    use ProtectedLocation::{Protected, Reserved, Unprotected};
    for path in [vec![], vec![b"src".as_slice()]] {
        assert_eq!(classify("src/*.lock", &path), Reserved);
    }
    assert_eq!(classify("src/*.lock", &[b"src", b"build"]), Unprotected);
    assert_eq!(classify("src/*.lock", &[b"src", b".lock"]), Protected);
    assert_eq!(
        classify("src/*.lock", &[b"src", b"deep", b"a.lock"]),
        Unprotected
    );
    for path in [
        vec![],
        vec![b"src".as_slice()],
        vec![b"src".as_slice(), b"build"],
    ] {
        assert_eq!(classify("**/*.lock", &path), Reserved);
    }
    assert_eq!(classify("**/*.lock", &[b"src", b"A.LOCK"]), Reserved);
    assert_eq!(classify("**/*.lock", &[b"src", b"a.lock"]), Protected);
    let plain: ProtectedPattern = "private".parse().unwrap();
    let recursive: ProtectedPattern = "private/**".parse().unwrap();
    assert_ne!(plain.as_str(), recursive.as_str());
}

#[test]
fn protected_patterns_match_native_bytes_without_case_or_unicode_projection() {
    use ProtectedLocation::{Protected, Unprotected};
    assert_eq!(classify("*.lock", &[b"\xff.lock"]), Protected);
    assert_eq!(classify("?.lock", &[b"\xff.lock"]), Protected);
    assert_eq!(classify("?.lock", &["é.lock".as_bytes()]), Unprotected);
    assert_eq!(classify("??.lock", &["é.lock".as_bytes()]), Protected);
    assert_eq!(classify("é", &["e\u{301}".as_bytes()]), Unprotected);
    assert_eq!(classify("a?c", &[b"a\xffc"]), Protected);
    assert_eq!(classify("a*b?c", &[b"axxxbzc"]), Protected);
    assert_eq!(classify("a*b?c", &[b"axxxbc"]), Unprotected);
    assert_eq!(classify(" src ", &[b"src"]), Unprotected);
    assert_eq!(classify(" src ", &[b" src "]), Protected);
}

#[test]
fn protected_patterns_refuse_invalid_candidates_even_after_a_protected_prefix() {
    for part in [b"".as_slice(), b".", b"..", b"a/b", b"a\0b"] {
        for pattern in ["**", "private", "other"] {
            let pattern: ProtectedPattern = pattern.parse().unwrap();
            assert!(matches!(
                pattern.classify(&[b"private", part]),
                Err(ProtectedPatternError::Candidate)
            ));
        }
    }
}

#[test]
fn protected_patterns_bound_adversarial_recursive_and_component_states() {
    use ProtectedLocation::{Protected, Reserved, Unprotected};
    let pattern = format!("{}z", "**/".repeat(1_000));
    let parts = vec![b"a".as_slice(); 1_000];
    assert_eq!(classify(&pattern, &parts), Reserved);
    let pattern = format!("{}z", "*a".repeat(1_000));
    let name = "a".repeat(1_000);
    assert_eq!(classify(&pattern, &[name.as_bytes()]), Unprotected);
    assert_eq!(
        classify(&pattern, &[format!("{name}z").as_bytes()]),
        Protected
    );
}

#[test]
fn protected_patterns_agree_with_independent_small_language_enumeration() {
    use ProtectedLocation::{Protected, Reserved, Unprotected};
    let words = [b"a".as_slice(), b"b", b"aa", b"ab", b"b\x61", b"bb"];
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
            let text = format!("{first}/{last}");
            let pattern: ProtectedPattern = text.parse().unwrap();
            let accepted: Vec<_> = paths
                .iter()
                .filter(|path| reference(&[first, last], path))
                .collect();
            for path in &paths {
                let protected = (0..=path.len()).any(|end| reference(&[first, last], &path[..end]));
                let reserved = accepted.iter().any(|full| full.starts_with(path));
                let expected = if protected {
                    Protected
                } else if reserved {
                    Reserved
                } else {
                    Unprotected
                };
                // Three enumerated components cover every suffix needed by these two-part patterns.
                if path.len() <= 1 || expected != Unprotected {
                    assert_eq!(pattern.classify(path).unwrap(), expected, "{text} {path:?}");
                }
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
