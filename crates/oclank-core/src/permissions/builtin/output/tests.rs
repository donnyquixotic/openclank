use super::*;

#[test]
fn restricted_output_forms_retain_literal_values_and_neutral_option_pairing() {
    assert_eq!(
        LONG_FLAGS,
        [
            "--silent",
            "--show-error",
            "--location",
            "--fail",
            "--quiet",
            "--no-verbose"
        ]
    );
    assert_eq!(VALUE_NAMES, ["-H", "-A", "--header", "--user-agent"]);
    assert_eq!(ATTACHED_VALUES, ["-H", "-A", "--header=", "--user-agent="]);
    for flag in ["-s", "-S", "-L", "-f", "-q"].into_iter().chain(LONG_FLAGS) {
        let words = [flag, "-o./out", "URL"].map(str::to_owned);
        assert_eq!(floor_output(&words), OutputForm::Path("./out"), "{flag}");
    }
    for (args, expected) in [
        (vec!["--unknown", "URL"], OutputForm::NoOutput),
        (vec!["--output=.git/x", "URL"], OutputForm::NoOutput),
        (vec!["-o", "out", "URL"], OutputForm::Path("out")),
        (vec!["-o./out", "URL"], OutputForm::Path("./out")),
        (vec!["-o=out", "URL"], OutputForm::Path("=out")),
        (
            vec!["-sSL", "-o", "out.tgz", "URL"],
            OutputForm::Path("out.tgz"),
        ),
        (
            vec!["--quiet", "-o./out", "URL", "other"],
            OutputForm::Path("./out"),
        ),
        (vec!["-H", "", "-o./out", "URL"], OutputForm::Path("./out")),
        (
            vec!["-HAccept:*", "-o./out", "URL"],
            OutputForm::Path("./out"),
        ),
        (
            vec!["-Aagent", "--header=", "-o./out", "URL"],
            OutputForm::Path("./out"),
        ),
        (
            vec!["--user-agent", "", "--header=Host:x", "-o./out", "URL"],
            OutputForm::Path("./out"),
        ),
        (
            vec!["-H", "--output-dir", "-o./out", "URL"],
            OutputForm::Path("./out"),
        ),
    ] {
        let words = args
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>();
        assert_eq!(floor_output(&words), expected, "{args:?}");
    }
}

#[test]
fn ambiguous_or_remotely_named_output_never_receives_a_path_check() {
    for args in [
        vec!["-O", "URL"],
        vec!["-o", "out", "-O", "URL"],
        vec!["-o", "out", "-o", "other", "URL"],
        vec!["-o"],
        vec!["URL", "-o"],
        vec!["-o./out"],
        vec!["-o./out", ""],
        vec!["-o./out", "--", "URL"],
        vec!["--", "-o./out", "URL"],
        vec!["-o./out", "--unknown", "URL"],
        vec!["--output-dir", "store", "-o./out", "URL"],
        vec!["-v", "-o./out", "URL"],
        vec!["-so./out", "URL"],
        vec!["-sHvalue", "-o./out", "URL"],
        vec!["--silent=value", "-o./out", "URL"],
        vec!["-o./out", "-H"],
        vec!["-o./out", "URL", "-H"],
        vec!["-o./out", "URL", "--header"],
        vec!["-o./out", "--header"],
        vec!["-H", "-o", "URL"],
        vec!["-H", "-O", "URL"],
        vec!["-H", "-O", "-o./out", "URL"],
        vec!["-Hfoo", "-o./out", "URL"],
        vec!["-o#1/file", "URL"],
        vec!["-o{file}", "URL"],
        vec!["-o[file]", "URL"],
        vec!["-o./out", "https://example.invalid/{a,b}"],
        vec!["-o./out", "https://example.invalid/[a-z]"],
    ] {
        let words = args
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>();
        assert_eq!(floor_output(&words), OutputForm::Unsupported, "{args:?}");
    }
}
