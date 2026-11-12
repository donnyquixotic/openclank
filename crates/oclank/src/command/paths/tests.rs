use super::*;

#[test]
fn extraction_is_independent_literal_unicode_aware_and_skips_empty_substrings() {
    for (word, expected) in [
        ("", vec![]),
        ("--", vec!["--"]),
        ("--x=", vec!["--x=", "x="]),
        ("ab.env", vec!["ab.env", ".env"]),
        ("--.env", vec!["--.env", ".env"]),
        ("éx.env", vec!["éx.env", ".env"]),
        ("éé", vec!["éé"]),
        ("a=b=c", vec!["a=b=c", "b=c", "b=c"]),
        ("-f.env", vec!["-f.env", ".env"]),
    ] {
        assert_eq!(
            path_candidates(word).collect::<Vec<_>>(),
            expected,
            "{word}"
        );
    }
}
