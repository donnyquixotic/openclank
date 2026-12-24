//! A rules file that breaks during a session: what was last read from it
//! stays in force, a note says so once, and the turn after a fix reads it.

use std::fs;

use super::delegate::Delegation;
use super::found::notes;
use super::*;
use crate::frontend::Permissions;
use crate::permissions::{Decision, Rule};
use crate::record::ToolStatus;
use crate::session::background::Lasting;
use crate::workspace::plain;

/// The repository's configuration, which hides `secrets`.
const CONFIG: &str = "repo/.openclank/config.toml";
const EXCLUDES: &str = "exclude = [\"secrets/\"]\n";

const CALLS: [(&str, &str, &str); 6] = [
    ("r", "read", r#"{"path":"secrets/key.txt"}"#),
    ("l", "list", r#"{"path":"secrets"}"#),
    ("g", "grep", r#"{"pattern":"TOPKEY"}"#),
    ("b", "glob", r#"{"pattern":"**/key.txt"}"#),
    (
        "e",
        "edit",
        r#"{"path":"secrets/key.txt","old_string":"TOPKEY","new_string":"gone"}"#,
    ),
    ("o", "read", r#"{"path":"other/open.txt"}"#),
];

/// A session in `mode` over `responses` whose configuration is `config`.
fn session(config: &str, mode: PermissionMode, responses: Vec<Vec<Scripted>>) -> Delegation {
    Delegation::with(
        &[
            (CONFIG, config),
            ("repo/secrets/key.txt", "TOPKEY\n"),
            ("repo/other/open.txt", "open\n"),
        ],
        responses,
        mode,
        None,
        FakeModels::default(),
        Roles::default(),
    )
}

/// The note on `problem` in the configuration.
fn note(d: &Delegation, problem: &str) -> String {
    format!(
        "{}{problem}. The rules and exclusions read before it broke still apply; your next message after a fix reads it again.",
        plain(&d.root.join(CONFIG)).display()
    )
}

/// How each call the session's turns made ended, and what the model saw.
fn outcomes(d: &Delegation) -> Vec<(ToolStatus, String)> {
    files::bodies_of(&d.store)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::ToolOutcome(outcome) => Some((outcome.status, outcome.result)),
            _ => None,
        })
        .collect()
}

/// What `/permissions` shows, asked for now.
fn shown(d: &Delegation) -> Permissions {
    d.session.show_permissions();
    let events = d.events.lock().unwrap();
    let last = events.iter().rev().find_map(|event| match &event.kind {
        EventKind::Permissions(permissions) => Some(permissions.clone()),
        _ => None,
    });
    last.unwrap()
}

#[test]
fn an_excluded_file_stays_out_of_reach_after_each_way_its_configuration_can_break() {
    for mode in [PermissionMode::Allow, PermissionMode::Auto] {
        for broken in [
            Some("exclude = [\"secrets/\"\n"),
            Some("<<<<<<< HEAD\nexclude = []\n=======\n"),
            Some("exclude = []\nmodel = \"x\"\n"),
            Some("exclude = \"secrets/\"\n"),
            Some("exclude = [\"other/\", \"{a\"]\n"),
            Some("exclude = [\"other/\"]\ndeny = [\"a && b\"]\n"),
            // A directory in its place can't be read on any platform.
            None,
        ] {
            let mut d = session(
                EXCLUDES,
                mode,
                vec![reply("One."), calls(&CALLS), reply("Two.")],
            );
            d.say("One.");
            fs::remove_file(d.root.join(CONFIG)).unwrap();
            match broken {
                Some(text) => drop(d.root.file(CONFIG, text)),
                None => fs::create_dir(d.root.join(CONFIG)).unwrap(),
            }
            d.say("Look at @secrets/key.txt");
            let outcomes = outcomes(&d);
            let statuses: Vec<ToolStatus> = outcomes.iter().map(|(status, _)| *status).collect();
            assert_eq!(
                statuses,
                [
                    ToolStatus::Denied,
                    ToolStatus::Ok,
                    ToolStatus::Ok,
                    ToolStatus::Ok,
                    ToolStatus::Denied,
                    // What the broken file would exclude now isn't.
                    ToolStatus::Ok
                ],
                "{broken:?} in {mode:?}: {outcomes:?}"
            );
            assert!(
                outcomes.iter().all(|(_, text)| !text.contains("key.txt")),
                "{broken:?} in {mode:?}: {outcomes:?}"
            );
            let bodies = files::bodies_of(&d.store);
            assert!(
                !bodies
                    .iter()
                    .any(|body| matches!(body, RecordBody::FileAttached(_))),
                "{broken:?} in {mode:?}"
            );
            assert_eq!(notes(&d).len(), 1, "{broken:?} in {mode:?}");
        }
    }
}

#[test]
fn each_problem_is_noted_once_and_the_turn_after_a_fix_reads_the_file() {
    let read = |id| calls(&[(id, "read", r#"{"path":"secrets/key.txt"}"#)]);
    let mut d = session(
        EXCLUDES,
        PermissionMode::Allow,
        vec![
            reply("One."),
            reply("Two."),
            reply("Three."),
            read("a"),
            reply("Four."),
        ],
    );
    d.root.file(CONFIG, "exclude = [\n");
    d.say("One.");
    d.say("Two.");
    let unclosed = notes(&d);
    assert_eq!(unclosed.len(), 1, "{unclosed:?}");
    assert!(unclosed[0].contains("line 1: "), "{unclosed:?}");
    assert_eq!(shown(&d).problems.len(), 1);
    d.root.file(CONFIG, "\nallow = []\n");
    d.say("Three.");
    let unknown = ", line 2: unknown field `allow`, expected one of `ask`, `deny`, `exclude`";
    assert_eq!(notes(&d)[1..], [note(&d, unknown)]);
    d.root.file(CONFIG, "exclude = [\"other/\"]\n");
    d.say("Four.");
    assert_eq!(notes(&d).len(), 2);
    assert_eq!(shown(&d).problems, Vec::<String>::new());
    let [(ToolStatus::Ok, text)] = &outcomes(&d)[..] else {
        panic!("{:?}", outcomes(&d));
    };
    assert!(text.contains("TOPKEY"), "{text}");
}

#[test]
fn an_added_and_a_removed_rule_apply_while_another_file_is_broken() {
    let mut d = session("deny = [\"rm\"]\n", PermissionMode::Ask, vec![]);
    d.root.file(CONFIG, "deny = [\n");
    let listed = |d: &Delegation| -> Vec<(Decision, String)> {
        let rules = shown(d).rules.into_iter();
        rules
            .filter(|rule| rule.source.is_some())
            .map(|rule| (rule.decision, rule.rule))
            .collect()
    };
    let rm = (Decision::Deny, "rm".to_owned());
    let test = (Decision::Allow, "cargo test".to_owned());
    d.session.change_allow_rule("cargo test", true).unwrap();
    assert_eq!(listed(&d), [test, rm.clone()]);
    d.session.change_allow_rule("cargo test", false).unwrap();
    assert_eq!(listed(&d), [rm]);
}

#[test]
fn a_rule_added_to_a_broken_file_is_saved_and_shown_with_what_is_wrong_there() {
    let mut d = session("", PermissionMode::Ask, vec![]);
    let project = d.session.rule_files.as_ref().unwrap().project().to_owned();
    fs::create_dir_all(project.parent().unwrap()).unwrap();
    fs::write(&project, "extra = 1\n").unwrap();
    d.session.change_allow_rule("cargo test", true).unwrap();
    let saved = fs::read_to_string(&project).unwrap();
    assert!(saved.contains("allow = [\"cargo test\"]"), "{saved}");
    // What the command itself gives, not a `/permissions` after it.
    let events = d.events.lock().unwrap();
    let Some(EventKind::Permissions(shown)) = events.last().map(|event| &event.kind) else {
        panic!("{events:?}");
    };
    let [problem] = &shown.problems[..] else {
        panic!("{:?}", shown.problems);
    };
    let named = format!(
        "{}, line 1: unknown field `extra`",
        plain(&project).display()
    );
    assert!(problem.starts_with(&named), "{problem}");
    assert!(!shown.rules.iter().any(|rule| rule.rule == "cargo test"));
}

#[test]
fn an_always_answer_applies_while_the_file_it_saves_to_is_broken() {
    let mut d = session("", PermissionMode::Ask, vec![reply("One.")]);
    let project = d.session.rule_files.as_ref().unwrap().project().to_owned();
    fs::create_dir_all(project.parent().unwrap()).unwrap();
    fs::write(&project, "allow = [").unwrap();
    let rule = Rule::parse(Decision::Allow, "cargo test", &project).unwrap();
    d.session.last(Lasting::Rules(vec![rule.clone()])).unwrap();
    d.say("One.");
    assert_eq!(d.session.rules.rules(), [rule]);
}
