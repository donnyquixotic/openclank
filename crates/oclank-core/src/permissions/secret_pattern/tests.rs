//! Configured patterns preserve literal bytes and exclude matching ancestors.

use super::*;

fn matches(pattern: &str, path: &str) -> bool {
    pattern
        .parse::<SecretPattern>()
        .unwrap()
        .matches_components(
            path.split('/')
                .filter(|part| !part.is_empty())
                .map(str::as_bytes),
        )
}

#[test]
fn grammar_validates_before_ascii_normalization_without_expansion() {
    for text in [
        "A/B",
        "*.PEM",
        "**",
        "**/**",
        "a/**/b",
        "x/*a?*",
        " nested/!name ",
        "~/$HOME",
        "Ä",
    ] {
        let pattern: SecretPattern = text.parse().unwrap();
        assert_eq!(pattern.as_str(), text.to_ascii_lowercase());
        assert_eq!(pattern.to_string(), text.to_ascii_lowercase());
    }
    assert!(
        "x".repeat(MAX_SECRET_PATTERN_BYTES)
            .parse::<SecretPattern>()
            .is_ok()
    );
    assert!(
        "é".repeat(MAX_SECRET_PATTERN_BYTES / 2)
            .parse::<SecretPattern>()
            .is_ok()
    );
    assert_eq!(
        ("é".repeat(MAX_SECRET_PATTERN_BYTES / 2) + "x").parse::<SecretPattern>(),
        Err(SecretPatternError::TooLong)
    );
    assert_eq!(
        "x".repeat(MAX_SECRET_PATTERN_BYTES + 1)
            .parse::<SecretPattern>(),
        Err(SecretPatternError::TooLong)
    );
    for (text, error) in [
        ("", SecretPatternError::Empty),
        ("/a", SecretPatternError::InvalidComponent),
        ("a/", SecretPatternError::InvalidComponent),
        ("a//b", SecretPatternError::InvalidComponent),
        (".", SecretPatternError::InvalidComponent),
        ("a/../b", SecretPatternError::InvalidComponent),
        ("a/./b", SecretPatternError::InvalidComponent),
        ("***", SecretPatternError::AdjacentStars),
        ("a**", SecretPatternError::AdjacentStars),
        ("**a", SecretPatternError::AdjacentStars),
        ("a/***/b", SecretPatternError::AdjacentStars),
        ("!a", SecretPatternError::UnsupportedSyntax),
    ] {
        assert_eq!(text.parse::<SecretPattern>(), Err(error), "{text:?}");
    }
    for character in [
        '\0', '\n', '\t', '\r', '\u{7f}', '\u{85}', '\\', ':', '[', ']', '{', '}',
    ] {
        let text = format!("before{character}after");
        let error = text.parse::<SecretPattern>().unwrap_err();
        assert_eq!(error, SecretPatternError::UnsupportedSyntax);
        assert!(!error.to_string().contains(&text));
    }
}

#[test]
fn patterns_match_at_any_depth_and_exclude_the_whole_matching_subtree() {
    for (pattern, path) in [
        ("private/**", "private"),
        ("private/**", "src/PRIVATE/x"),
        ("*.pem", "cert.PEM/nested/file"),
        (".docker/config.json", "a/.DOCKER/CONFIG.JSON/x"),
        ("a/**/b", "a/b"),
        ("a/**/b", "root/a/x/y/b/z"),
        ("**/a/**/b/**", "x/a/b"),
        ("?", "x/anything"),
        ("*", "a/b"),
        ("ab*cd", "abcd"),
        ("ab*cd", "abXXcYcd"),
        ("*a*b", "aaab"),
        ("*.pem", "*a.pem"),
        ("*a", "*data"),
        ("a*", "a*value"),
        ("**/**", ""),
        ("**", ""),
        ("**/**", "any/path"),
    ] {
        assert!(matches(pattern, path), "{pattern:?} {path:?}");
    }
    for (pattern, path) in [
        ("private/**", "notprivate/x"),
        (".docker/config.json", ".docker/nested/config.json"),
        ("a/b", "a/x/b"),
        ("a/**/b", "a/x/notb"),
        ("*.pem", "cert.pemx"),
        ("ab*cd", "abcc"),
        ("*a*b", "aaac"),
        ("a?c", "ac"),
        ("?", ""),
        ("*", ""),
        ("a/**", ""),
        ("**/a/**", ""),
        (".env", "%2eenv"),
        ("~/$HOME", "home/me"),
        (" a ", "a"),
    ] {
        assert!(!matches(pattern, path), "{pattern:?} {path:?}");
    }
}

#[test]
fn native_encoded_bytes_do_not_undergo_unicode_folding_or_lossy_conversion() {
    let pattern: SecretPattern = "*.pem".parse().unwrap();
    assert!(pattern.matches_components([
        b"src".as_slice(),
        b"\xff.PEM".as_slice(),
        b"child".as_slice()
    ]));
    assert!(
        ".env.*"
            .parse::<SecretPattern>()
            .unwrap()
            .matches_components([b".ENV.\xff".as_slice()])
    );
    assert!(!matches("Ä", "ä"));
    assert!(matches("Ä", "Ä"));
    assert!(!matches("é", "e\u{301}"));
    assert!(!matches("?", "é"));
    assert!(matches("??", "é"));
    assert!(
        "?".parse::<SecretPattern>()
            .unwrap()
            .matches_components([b"\xff".as_slice()])
    );
}

fn component_oracle(pattern: &[u8], value: &[u8]) -> bool {
    match pattern.split_first() {
        None => value.is_empty(),
        Some((b'*', tail)) => {
            (0..=value.len()).any(|count| component_oracle(tail, &value[count..]))
        }
        Some((byte, tail)) => value.split_first().is_some_and(|(head, rest)| {
            (*byte == b'?' || byte.eq_ignore_ascii_case(head)) && component_oracle(tail, rest)
        }),
    }
}

fn words(alphabet: &[u8], limit: usize) -> Vec<Vec<u8>> {
    let mut all = vec![Vec::new()];
    let mut level = vec![Vec::new()];
    for _ in 0..limit {
        level = level
            .iter()
            .flat_map(|word| {
                alphabet.iter().map(move |byte| {
                    let mut word = word.clone();
                    word.push(*byte);
                    word
                })
            })
            .collect();
        all.extend(level.iter().cloned());
    }
    all
}

#[test]
fn component_matching_agrees_with_an_independent_exhaustive_oracle() {
    let names = words(b"aA*b", 4);
    for pattern in words(b"ab*?", 4) {
        if pattern.windows(2).any(|pair| pair == b"**") {
            continue;
        }
        for name in &names {
            assert_eq!(
                component_matches(&pattern, name),
                component_oracle(&pattern, name),
                "{pattern:?} {name:?}"
            );
        }
    }
}

fn path_oracle(pattern: &[&str], path: &[&[u8]]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", tail)) => (0..=path.len()).any(|count| path_oracle(tail, &path[count..])),
        Some((part, tail)) => path.split_first().is_some_and(|(name, rest)| {
            component_oracle(part.as_bytes(), name) && path_oracle(tail, rest)
        }),
    }
}

#[test]
fn path_matching_agrees_with_an_independent_subsequence_oracle() {
    let paths = words(b"ab", 4);
    for encoded in words(b"a*?#", 3)
        .into_iter()
        .filter(|word| !word.is_empty())
    {
        let parts: Vec<_> = encoded
            .iter()
            .map(|byte| match byte {
                b'a' => "a",
                b'*' => "*",
                b'?' => "?",
                b'#' => "**",
                _ => unreachable!(),
            })
            .collect();
        let pattern: SecretPattern = parts.join("/").parse().unwrap();
        for path in &paths {
            let names: Vec<_> = path.iter().map(std::slice::from_ref).collect();
            let expected = (0..=names.len()).any(|start| {
                (start..=names.len()).any(|end| path_oracle(&parts, &names[start..end]))
            });
            assert_eq!(
                pattern.matches_components(names.iter().copied()),
                expected,
                "{pattern} {path:?}"
            );
        }
    }
}
