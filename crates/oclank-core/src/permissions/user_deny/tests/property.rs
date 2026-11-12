use super::*;
use crate::permissions::CommandOptions;
use proptest::prelude::*;

mod model;
use model::{Old, cases};

#[test]
fn old_oracle_uses_occurrences_and_only_the_first_operand() {
    let declarations = strings(&["-n=*", "--label=*", "--"]);
    let options = CommandOptions::compile(&declarations, &[]).unwrap();
    for (words, normalized, subcommand) in [
        (vec!["-n=5"], vec!["-n", "=5"], None),
        (
            vec!["--label=push", "status"],
            vec!["--label", "push", "status"],
            Some("status"),
        ),
        (vec!["--", "--x=y"], vec!["--", "--x=y"], Some("--x=y")),
        (
            vec!["--label", "--", "status"],
            vec!["--label", "--", "status"],
            Some("status"),
        ),
    ] {
        let words = strings(&words);
        let parsed = options.parse_arguments(&words).unwrap();
        let old = Old::from_arguments(&parsed);
        assert_eq!(old.normalized, normalized);
        assert_eq!(old.subcommand, subcommand);
    }
}

proptest! {
    #[test]
    fn denies_only_match_more(case in cases()) {
        let declarations = case.declarations();
        let options = CommandOptions::compile(&declarations, &[]).unwrap();
        let words = case.words();
        let parsed = options.parse_arguments(&words).unwrap();
        let old = Old::from_arguments(&parsed);
        let (subcommands, any_arg) = case.predicates(&old);
        let old_match = old.matches(&subcommands, any_arg.as_deref());
        if case.positive {
            prop_assert!(old_match, "guaranteed-positive branch must match its independent oracle");
        }
        let selector = CommandSelector::compile("/usr/bin/tool").unwrap();
        let matched = user_deny_matches(
            Some(&selector), &subcommands, any_arg.as_deref(), "/usr/bin/tool", None, &words
        ).unwrap();
        prop_assert!(!old_match || matched, "argv={words:?}, normalized={:?}, subcommands={subcommands:?}, any_arg={any_arg:?}", old.normalized);
    }
}
