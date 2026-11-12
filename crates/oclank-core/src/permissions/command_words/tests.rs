use super::*;

#[test]
fn literal_words_supply_every_conservative_comparison() {
    for (word, expected) in [
        ("-vf", vec!["-vf", "-v", "-f", "f"]),
        ("-n5", vec!["-n5", "-n", "-5", "5"]),
        ("-n=5", vec!["-n=5", "-n", "5", "-n", "-=", "-5", "=5"]),
        ("--prune=now", vec!["--prune=now", "--prune", "now"]),
        ("a=b=c", vec!["a=b=c", "a", "b=c"]),
        ("--value=", vec!["--value=", "--value", ""]),
        ("=", vec!["=", "", ""]),
        ("-", vec!["-"]),
        ("--", vec!["--"]),
        ("-n", vec!["-n"]),
        ("", vec![""]),
        ("*", vec!["*"]),
        ("$HOME/a b", vec!["$HOME/a b"]),
        ("-é", vec!["-é", "-é", ""]),
        ("-é文", vec!["-é文", "-é", "-文", "文"]),
    ] {
        assert_eq!(
            candidate_words(word).collect::<Vec<_>>(),
            expected,
            "{word}"
        );
    }
}

#[test]
fn terminators_do_not_hide_later_words_from_denies() {
    let words = ["--", "-vf", "--force=value"];
    assert_eq!(
        words
            .into_iter()
            .flat_map(candidate_words)
            .collect::<Vec<_>>(),
        [
            "--",
            "-vf",
            "-v",
            "-f",
            "f",
            "--force=value",
            "--force",
            "value"
        ]
    );
}
