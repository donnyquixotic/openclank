use super::*;

fn words(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn names_are_exact_and_cover_each_supported_form() {
    let allow = words(&["--", "--Color_1-x", "--9", "-v", "-9", "-name", "-type_1"]);
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    for name in &allow {
        assert!(matches!(
            options.allowed(name),
            Some(CommandOptionArity::Flag)
        ));
    }
    for name in ["--color_1-x", "--Color_1", "-N", "-type"] {
        assert!(options.allowed(name).is_none());
    }
    for name in [
        "", "-", "name", "---name", "--_name", "-1name", "-é", "--é", "--x.y", "--x/y", "--x y",
    ] {
        let source = words(&[name]);
        assert!(CommandOptions::compile(&source, &[]).is_err(), "{name:?}");
        assert!(CommandOptions::compile(&[], &source).is_err(), "{name:?}");
    }
}

#[test]
fn constraints_keep_duplicates_order_and_exact_literal_bytes() {
    let allow = words(&[
        "-x=*",
        "-x=path",
        "-x=path:worktree",
        "-x=path:declared",
        "-x=path:none",
        "-x=",
        "-x=a=b",
        "-x=a*b",
        "-x=*",
        "-v",
        "-v",
    ]);
    let original = allow.clone();
    let options = CommandOptions::compile(&allow, &[]).unwrap();
    let Some(CommandOptionArity::Value(values)) = options.allowed("-x") else {
        panic!("missing value predicates");
    };
    assert!(matches!(
        values.as_slice(),
        [
            CommandOptionConstraint::Any,
            CommandOptionConstraint::WorktreePath,
            CommandOptionConstraint::WorktreePath,
            CommandOptionConstraint::DeclaredPath,
            CommandOptionConstraint::NoPath,
            CommandOptionConstraint::Literal(Cow::Borrowed("")),
            CommandOptionConstraint::Literal(Cow::Borrowed("a=b")),
            CommandOptionConstraint::Literal(Cow::Borrowed("a*b")),
            CommandOptionConstraint::Any,
        ]
    ));
    assert!(matches!(
        options.allowed("-v"),
        Some(CommandOptionArity::Flag)
    ));
    assert_eq!(allow, original);
    for text in ["-x=path:", "-x=path:other", "--=*", "--="] {
        assert!(CommandOptions::compile(&words(&[text]), &[]).is_err());
    }
}

#[test]
fn conflicting_arities_and_both_list_prefix_collisions_refuse() {
    for (allow, deny, list, index, problem) in [
        (
            words(&["-v", "-v=*"]),
            vec![],
            OptionDeclarationList::Allow,
            1,
            OptionDeclarationProblem::ConflictingArity,
        ),
        (
            words(&["--value=*", "--value"]),
            vec![],
            OptionDeclarationList::Allow,
            1,
            OptionDeclarationProblem::ConflictingArity,
        ),
        (
            words(&["-name=*", "-n=*"]),
            vec![],
            OptionDeclarationList::Allow,
            1,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
        (
            words(&["-n=*", "-name=*"]),
            vec![],
            OptionDeclarationList::Allow,
            1,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
        (
            words(&["-name=*"]),
            words(&["-n"]),
            OptionDeclarationList::Deny,
            0,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
        (
            words(&["-n=*"]),
            words(&["-name"]),
            OptionDeclarationList::Deny,
            0,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
        (
            vec![],
            words(&["-name", "-n"]),
            OptionDeclarationList::Deny,
            1,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
        (
            vec![],
            words(&["-n", "-name"]),
            OptionDeclarationList::Deny,
            1,
            OptionDeclarationProblem::AmbiguousPrefix,
        ),
    ] {
        let error = CommandOptions::compile(&allow, &deny).err().unwrap();
        assert_eq!(error, OptionDeclarationError::new(list, index, problem));
    }
    let allow = words(&["-name=*", "-newer=path", "-N", "--n=*", "--name"]);
    assert!(CommandOptions::compile(&allow, &words(&["-not"])).is_ok());
}

#[test]
fn denied_names_do_not_declare_arity_or_remove_allowed_predicates() {
    let allow = words(&["--", "-n=*", "--color=never"]);
    let deny = words(&["--", "-n", "--color", "-n", "--unknown"]);
    let original = deny.clone();
    let options = CommandOptions::compile(&allow, &deny).unwrap();
    for name in &deny {
        assert!(options.denied(name));
    }
    assert!(!options.denied("--Color"));
    assert!(!options.denied("-n=5"));
    assert!(matches!(
        options.allowed("-n"),
        Some(CommandOptionArity::Value(_))
    ));
    assert!(options.allowed("--unknown").is_none());
    assert_eq!(deny, original);
    for text in ["-n=*", "--color=never", "--="] {
        let error = CommandOptions::compile(&[], &words(&[text])).err().unwrap();
        assert_eq!(error.problem, OptionDeclarationProblem::ConditionedDeny);
    }
}

#[test]
fn text_bounds_and_errors_never_retain_rejected_content() {
    let at_bound = format!("--x={}", "a".repeat(4092));
    assert_eq!(at_bound.len(), 4096);
    assert!(CommandOptions::compile(std::slice::from_ref(&at_bound), &[]).is_ok());
    for text in [
        format!("{at_bound}a"),
        "--x=private-marker\n".to_owned(),
        "--x=private-marker\0".to_owned(),
        "--x=path:private-marker".to_owned(),
        "--private-marker!".to_owned(),
    ] {
        let error = CommandOptions::compile(&[text], &[]).err().unwrap();
        for display in [format!("{error}"), format!("{error:?}")] {
            assert!(!display.contains("private-marker"));
        }
        assert!(std::error::Error::source(&error).is_none());
    }
}
