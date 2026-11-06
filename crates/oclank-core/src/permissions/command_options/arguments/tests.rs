use super::*;

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn allow_arguments_preserve_exact_values_operands_and_unconsumed_terminator() {
    let allow = strings(&["-v", "-n=*", "--color=*", "--"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    let argv = strings(&[
        "first operand",
        "-v",
        "-n=5",
        "--color=never=again",
        "",
        "--",
        "--color",
        "-",
        "--",
    ]);
    assert_eq!(
        options.parse_arguments(&argv).unwrap(),
        [
            CommandArgument::Operand("first operand"),
            CommandArgument::Flag("-v"),
            CommandArgument::Value("-n", "=5"),
            CommandArgument::Value("--color", "never=again"),
            CommandArgument::Operand(""),
            CommandArgument::Terminator,
            CommandArgument::Operand("--color"),
            CommandArgument::Operand("-"),
            CommandArgument::Operand("--"),
        ]
    );
}

#[test]
fn allow_arguments_consume_one_literal_value_even_when_it_looks_like_an_option() {
    let allow = strings(&["-n=*", "--color=*", "--"]);
    let deny = strings(&["--blocked"]);
    let options = CommandOptions::compile(&allow, &deny).unwrap();
    for (argv, expected) in [
        (
            vec!["-n5", "operand"],
            vec![
                CommandArgument::Value("-n", "5"),
                CommandArgument::Operand("operand"),
            ],
        ),
        (
            vec!["-n", "--blocked"],
            vec![CommandArgument::Value("-n", "--blocked")],
        ),
        (
            vec!["--color", "--"],
            vec![CommandArgument::Value("--color", "--")],
        ),
        (
            vec!["--color="],
            vec![CommandArgument::Value("--color", "")],
        ),
        (
            vec!["--color", ""],
            vec![CommandArgument::Value("--color", "")],
        ),
    ] {
        assert_eq!(options.parse_arguments(&strings(&argv)).unwrap(), expected);
    }
    for argv in [vec!["-n"], vec!["--color"], vec!["operand", "-n"]] {
        assert!(matches!(
            options.parse_arguments(&strings(&argv)),
            Err(CommandArgumentError::Mismatch {
                problem: CommandArgumentProblem::MissingValue,
                ..
            })
        ));
    }
    assert!(matches!(
        options.parse_arguments(&strings(&["--color", "--", "--blocked"])),
        Err(CommandArgumentError::Mismatch {
            index: 2,
            problem: CommandArgumentProblem::DeniedOption,
        })
    ));
}

#[test]
fn allow_arguments_expand_only_zero_value_clusters_and_reject_denied_members() {
    let allow = strings(&["-a", "-v", "-n=*", "--"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    assert_eq!(
        options.parse_arguments(&strings(&["-avva"])).unwrap(),
        [
            CommandArgument::Flag("-a"),
            CommandArgument::Flag("-v"),
            CommandArgument::Flag("-v"),
            CommandArgument::Flag("-a")
        ]
    );
    for word in [
        "-avn5",
        "-vn",
        "-avunknown",
        "-v=oops",
        "-é",
        "-aé",
        "-",
        "-v-",
        "-v-v",
    ] {
        assert!(
            options.parse_arguments(&strings(&[word])).is_err(),
            "{word}"
        );
    }
    let deny = strings(&["-v"]);
    let options = CommandOptions::compile(&allow, &deny).unwrap();
    for word in ["-v", "-av", "-va"] {
        assert!(matches!(
            options.parse_arguments(&strings(&[word])),
            Err(CommandArgumentError::Mismatch {
                problem: CommandArgumentProblem::DeniedOption,
                ..
            })
        ));
    }
}

#[test]
fn allow_arguments_require_exact_long_names_and_declared_terminators() {
    let allow = strings(&["-name=*", "-print", "--flag", "--color=never"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    assert_eq!(
        options
            .parse_arguments(&strings(&[
                "-name=*.rs",
                "-print",
                "--flag",
                "--color",
                "unaccepted literal"
            ]))
            .unwrap(),
        [
            CommandArgument::Value("-name", "*.rs"),
            CommandArgument::Flag("-print"),
            CommandArgument::Flag("--flag"),
            CommandArgument::Value("--color", "unaccepted literal")
        ]
    );
    for word in [
        "-nameVALUE",
        "-n",
        "--Flag",
        "--fl",
        "--flag=value",
        "-print=value",
        "--",
    ] {
        assert!(
            options.parse_arguments(&strings(&[word])).is_err(),
            "{word}"
        );
    }
    let allow = strings(&["--"]);
    let deny = strings(&["--"]);
    let options = CommandOptions::compile(&allow, &deny).unwrap();
    assert!(matches!(
        options.parse_arguments(&strings(&["--", "-future"])),
        Err(CommandArgumentError::Mismatch {
            problem: CommandArgumentProblem::DeniedOption,
            ..
        })
    ));
}

#[test]
fn allow_arguments_keep_repeated_occurrences_and_continue_options_across_operands() {
    let allow = strings(&["--features=*", "-n=*", "--"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    assert_eq!(
        options
            .parse_arguments(&strings(&[
                "--features",
                "test",
                "build",
                "-n5",
                "file",
                "-n",
                "6",
                "--features=next"
            ]))
            .unwrap(),
        [
            CommandArgument::Value("--features", "test"),
            CommandArgument::Operand("build"),
            CommandArgument::Value("-n", "5"),
            CommandArgument::Operand("file"),
            CommandArgument::Value("-n", "6"),
            CommandArgument::Value("--features", "next")
        ]
    );
    assert_eq!(
        options.parse_arguments(&[]).unwrap(),
        Vec::<CommandArgument<'_, '_>>::new()
    );
}

#[test]
fn allow_arguments_errors_keep_only_fixed_causes_and_original_tail_positions() {
    let allow = strings(&["--flag"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    let secret = "--canary-password=do-not-print";
    let argv = strings(&["operand", secret]);
    let error = options.parse_arguments(&argv).unwrap_err();
    assert!(matches!(
        error,
        CommandArgumentError::Mismatch {
            index: 1,
            problem: CommandArgumentProblem::UnknownOption
        }
    ));
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains(secret));
        assert!(!text.contains("canary"));
    }
}

#[test]
fn allow_arguments_storage_errors_discard_library_diagnostics_and_sources() {
    let error = Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err();
    let error = CommandArgumentError::from(error);
    assert_eq!(error.to_string(), "allow argument storage is unavailable");
    assert!(std::error::Error::source(&error).is_none());
    assert_eq!(format!("{error:?}"), "Storage");
}
