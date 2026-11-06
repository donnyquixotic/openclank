use super::*;

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn command_layout_extracts_first_operand_after_consumed_values_and_keeps_all_tokens() {
    let allow = strings(&["--features=*", "-v", "--"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    let argv = strings(&["--features", "test", "-v", "build", "file", "-v"]);
    let layout = options
        .parse_layout(&argv, &strings(&["build"]), 1)
        .unwrap()
        .unwrap();
    assert_eq!(layout.subcommand(), Some("build"));
    assert_eq!(layout.positionals().collect::<Vec<_>>(), ["file"]);
    assert_eq!(
        layout.arguments(),
        [
            CommandArgument::Value("--features", "test"),
            CommandArgument::Flag("-v"),
            CommandArgument::Operand("build"),
            CommandArgument::Operand("file"),
            CommandArgument::Flag("-v"),
        ]
    );
    assert!(
        options
            .parse_layout(&argv, &strings(&["test"]), 1)
            .unwrap()
            .is_none()
    );
}

#[test]
fn command_layout_requires_an_operand_for_exact_or_whole_entry_wildcards() {
    let allow = strings(&["--value=*", "--"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    for subcommands in [strings(&["test"]), strings(&["*"])] {
        for argv in [vec![], strings(&["--"]), strings(&["--value", "test"])] {
            assert!(
                options
                    .parse_layout(&argv, &subcommands, u32::MAX)
                    .unwrap()
                    .is_none()
            );
        }
    }
    for word in ["test", "Test", "", "two words", "./script"] {
        let argv = strings(&[word]);
        let layout = options
            .parse_layout(&argv, &strings(&["*"]), 0)
            .unwrap()
            .unwrap();
        assert_eq!(layout.subcommand(), Some(word));
        assert_eq!(layout.positionals().collect::<Vec<_>>(), Vec::<&str>::new());
    }
    for (word, expected) in [
        ("test", false),
        ("test*", true),
        ("test-more", false),
        ("Test*", false),
    ] {
        assert_eq!(
            options
                .parse_layout(&strings(&[word]), &strings(&["test*"]), 0)
                .unwrap()
                .is_some(),
            expected
        );
    }
}

#[test]
fn command_layout_without_subcommands_counts_every_operand_including_empty_words() {
    let options = CommandOptions::compile(&[], &[]).unwrap();
    let argv = strings(&["first", "", "last"]);
    assert!(options.parse_layout(&argv, &[], 2).unwrap().is_none());
    let layout = options.parse_layout(&argv, &[], 3).unwrap().unwrap();
    assert_eq!(layout.subcommand(), None);
    assert_eq!(
        layout.positionals().collect::<Vec<_>>(),
        ["first", "", "last"]
    );
    assert!(options.parse_layout(&[], &[], 0).unwrap().is_some());
    assert!(
        options
            .parse_layout(&strings(&[""]), &[], 0)
            .unwrap()
            .is_none()
    );
}

#[test]
fn command_layout_excludes_only_the_first_subcommand_from_positional_count() {
    let options = CommandOptions::compile(&[], &[]).unwrap();
    let subcommands = strings(&["test", "other", "test"]);
    let argv = strings(&["test", "test", "", "test"]);
    assert!(
        options
            .parse_layout(&argv, &subcommands, 2)
            .unwrap()
            .is_none()
    );
    let layout = options
        .parse_layout(&argv, &subcommands, 3)
        .unwrap()
        .unwrap();
    assert_eq!(layout.subcommand(), Some("test"));
    assert_eq!(
        layout.positionals().collect::<Vec<_>>(),
        ["test", "", "test"]
    );
    assert_eq!(layout.arguments().len(), 4);
    assert!(
        options
            .parse_layout(&strings(&["test"]), &subcommands, 0)
            .unwrap()
            .is_some()
    );
}

#[test]
fn command_layout_treats_post_terminator_dash_words_as_operands_and_retains_path_subcommands() {
    let allow = strings(&["--", "--value=*"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    let argv = strings(&["--value", "--", "--", "./private/script", "-future", "--"]);
    let layout = options
        .parse_layout(&argv, &strings(&["*"]), 2)
        .unwrap()
        .unwrap();
    assert_eq!(layout.subcommand(), Some("./private/script"));
    assert_eq!(layout.positionals().collect::<Vec<_>>(), ["-future", "--"]);
    assert_eq!(
        layout.arguments(),
        [
            CommandArgument::Value("--value", "--"),
            CommandArgument::Terminator,
            CommandArgument::Operand("./private/script"),
            CommandArgument::Operand("-future"),
            CommandArgument::Operand("--"),
        ]
    );
}

#[test]
fn command_layout_preserves_safe_option_failures_instead_of_returning_shape_mismatches() {
    let allow = strings(&["--value=*"]);
    let deny = strings(&["--blocked"]);
    let options = CommandOptions::compile(&allow, &deny).unwrap();
    for (argv, index, problem) in [
        (
            strings(&["test", "--value"]),
            1,
            super::super::CommandArgumentProblem::MissingValue,
        ),
        (
            strings(&["test", "--blocked"]),
            1,
            super::super::CommandArgumentProblem::DeniedOption,
        ),
        (
            strings(&["--canary=password"]),
            0,
            super::super::CommandArgumentProblem::UnknownOption,
        ),
    ] {
        let result = options.parse_layout(&argv, &strings(&["other"]), 0);
        let Err(error) = result else {
            panic!("option error became a layout result");
        };
        assert!(
            matches!(error, CommandArgumentError::Mismatch { index: actual, problem: actual_problem } if actual == index && actual_problem == problem)
        );
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("canary"));
            assert!(!text.contains("password"));
        }
    }
}
