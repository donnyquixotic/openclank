use super::*;
use crate::permissions::{
    OptionDeclarationList, OptionDeclarationProblem, ParsedAllowRule, SourceEnvelope, SourceKind,
};
use crate::redact::Redactor;
use std::error::Error;

const USER_KINDS: [SourceKind; 2] = [SourceKind::Global, SourceKind::Repository];
const KINDS: [SourceKind; 4] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
    SourceKind::Project,
];

fn source(kind: SourceKind, text: &str) -> ScreenedSource {
    SourceEnvelope::parse(kind, Some(format!("version=1\n{text}").as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&Redactor::new())
        .unwrap()
}

fn allow(executable: &str, effect: &str, fields: &str) -> String {
    format!("[[rule]]\nname='rule'\nexecutable='{executable}'\neffect='{effect}'\n{fields}\n")
}

#[test]
fn empty_sources_and_all_four_deny_families_validate_without_native_access() {
    for kind in KINDS {
        source(kind, "").validate_command_rules().unwrap();
        source(
            kind,
            "[[deny]]\nname='literal'\nexecutable='/not-present/no-executable'\n\
             [[deny]]\nname='pattern'\nexecutable='./future/**'\nany_arg=['*','--force','*']",
        )
        .validate_command_rules()
        .unwrap();
        for executable in ["bare", "relative/tool", "/bin/*", "./a/**b"] {
            let error = source(
                kind,
                &format!(
                    "[[deny]]\nname='valid'\nexecutable='/bin/tool'\n\
                     [[deny]]\nname='invalid'\nexecutable='{executable}'"
                ),
            )
            .validate_command_rules()
            .unwrap_err();
            assert_eq!(
                (error.kind, error.field, error.index),
                (kind, SourceField::Deny, 1)
            );
            assert!(matches!(error.problem, SourceCommandProblem::Selector(_)));
        }
    }
}

#[test]
fn every_worktree_allow_requires_execute_and_no_later_rule_hides_failure() {
    for kind in USER_KINDS {
        for executable in ["./bin/helper", "./bin/*", "./bin/**"] {
            source(kind, &allow(executable, "execute", ""))
                .validate_command_rules()
                .unwrap();
            for effect in ["read", "write"] {
                let text = allow(executable, effect, "") + &allow("./**", "execute", "");
                let error = source(kind, &text).validate_command_rules().unwrap_err();
                assert_eq!(
                    (error.kind, error.field, error.index),
                    (kind, SourceField::Rule, 0)
                );
                assert!(matches!(
                    error.problem,
                    SourceCommandProblem::WorktreeEffect
                ));
            }
        }
        for effect in ["read", "write", "execute"] {
            source(kind, &allow("/not-present/tool", effect, ""))
                .validate_command_rules()
                .unwrap();
        }
    }
}

#[test]
fn cache_roots_refuse_the_whole_user_source_without_rewriting_it() {
    for kind in USER_KINDS {
        for effect in ["write", "execute"] {
            for root in [
                "~/.cargo/registry",
                "~/.cargo/git",
                "$CARGO_TARGET_DIR",
                "/cache",
            ] {
                let text = allow("/bin/tool", "read", "")
                    + &allow("/bin/tool", effect, &format!("cache_roots=['{root}']"))
                    + &allow("/bin/tool", effect, "");
                let source = source(kind, &text);
                let error = source.validate_command_rules().unwrap_err();
                assert_eq!(
                    (error.kind, error.field, error.index),
                    (kind, SourceField::Rule, 1)
                );
                assert!(matches!(
                    error.problem,
                    SourceCommandProblem::UnsupportedCacheRoots
                ));
                let SourceFields::User(fields) = source.decoded().fields() else {
                    panic!("a user source has user fields");
                };
                assert_eq!(fields.rules.len(), 3);
                assert_eq!(fields.rules[1].fields()["cache_roots"][0], root);
            }
        }
    }
}

#[test]
fn complete_allow_options_refuse_ambiguous_or_unsupported_declarations() {
    for kind in USER_KINDS {
        for (allow_options, deny_options, list, problem) in [
            (
                "['-n','-n=*']",
                "[]",
                OptionDeclarationList::Allow,
                OptionDeclarationProblem::ConflictingArity,
            ),
            (
                "['-name=*']",
                "['-n']",
                OptionDeclarationList::Deny,
                OptionDeclarationProblem::AmbiguousPrefix,
            ),
            (
                "['-n=*']",
                "['-name']",
                OptionDeclarationList::Deny,
                OptionDeclarationProblem::AmbiguousPrefix,
            ),
            (
                "[]",
                "['--color=never']",
                OptionDeclarationList::Deny,
                OptionDeclarationProblem::ConditionedDeny,
            ),
            (
                "['--value=path:unknown']",
                "[]",
                OptionDeclarationList::Allow,
                OptionDeclarationProblem::UnknownPathConstraint,
            ),
        ] {
            let text = allow("/bin/tool", "read", "")
                + &allow(
                    "/bin/tool",
                    "execute",
                    &format!("options={{allow={allow_options},deny={deny_options}}}"),
                )
                + &allow("/bin/tool", "execute", "");
            let error = source(kind, &text).validate_command_rules().unwrap_err();
            assert_eq!(
                (error.kind, error.field, error.index),
                (kind, SourceField::Rule, 1)
            );
            let SourceCommandProblem::Options(error) = error.problem else {
                panic!("an option declaration must fail");
            };
            assert_eq!((error.list, error.problem), (list, problem));
        }
    }
}

#[test]
fn validation_preserves_complete_fields_defaults_order_and_duplicates() {
    for kind in USER_KINDS {
        let rule = allow(
            "./bin/helper",
            "execute",
            "subcommands=['test','test','*']\n\
             options={allow=['-x=path','-x=path:worktree','-x=','-x=a=b','-x=*','-x=*','-v','-v'],deny=['-v','-v']}\n\
             positionals={max=3,paths='declared'}",
        );
        let source = source(
            kind,
            &(rule.repeat(2) + "[[deny]]\nname='d'\nexecutable='./bin/helper'"),
        );
        let SourceFields::User(fields) = source.decoded().fields() else {
            panic!("a user source has user fields");
        };
        let before: Vec<_> = fields
            .rules
            .iter()
            .map(|rule| rule.fields().clone())
            .collect();
        let deny_before = fields.deny[0].fields().clone();
        source.validate_command_rules().unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before[0], before[1]);
        assert_eq!(before[0]["cache_roots"], serde_json::json!([]));
        assert_eq!(before[0]["network"], false);
        assert_eq!(before[0]["env"]["pass"], serde_json::json!([]));
        assert_eq!(before[0]["timeout_s"], 300);
        assert_eq!(
            fields
                .rules
                .iter()
                .map(ParsedAllowRule::fields)
                .collect::<Vec<_>>(),
            before.iter().collect::<Vec<_>>()
        );
        assert_eq!(fields.deny[0].fields(), &deny_before);
        assert!(!deny_before.contains_key("any_arg"));
    }
}

#[test]
fn rule_errors_and_their_chains_expose_only_fixed_causes_and_positions() {
    for body in [
        allow("/private-canary/*", "read", ""),
        allow("./private-canary", "write", ""),
        allow("/bin/tool", "execute", "cache_roots=['/private-canary']"),
        allow(
            "/bin/tool",
            "read",
            "options={allow=['--x=path:private-canary']}",
        ),
    ] {
        let source = source(SourceKind::Global, &body);
        let error = source.validate_command_rules().unwrap_err();
        assert!(!format!("{error} {error:?}").contains("private-canary"));
        let mut cause = error.source();
        while let Some(error) = cause {
            assert!(!format!("{error} {error:?}").contains("private-canary"));
            cause = error.source();
        }
    }
}
