//! `/goal`: the judge after each turn, the next turn on its reason, and
//! the pauses that wait for your next message.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Submission};
use crate::provider::ToolChoice;
use crate::record::{Goal, GoalStop, InputSource, Verdict};

/// Runs a session on `replies` that is given `/goal ship it` and nothing
/// else, as `exec` runs one, and returns what it recorded and asked.
fn pursued(replies: Vec<Vec<Scripted>>, options: &Options) -> (Vec<RecordBody>, Arc<FakeProvider>) {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(replies));
    let (sender, commands) = mpsc::channel(8);
    sender
        .try_send(Command::SetGoal(Submission {
            text: "ship it".to_owned(),
            source: InputSource::Tui,
        }))
        .unwrap();
    drop(sender);
    let setup = setup(Arc::clone(&provider), options);
    let session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    (files::bodies_of(&store), provider)
}

fn goals(bodies: &[RecordBody]) -> Vec<Goal> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Goal(goal) => Some(goal.clone()),
            _ => None,
        })
        .collect()
}

fn last_text(messages: &[Message]) -> String {
    match &messages.last().unwrap().content[..] {
        [ContentBlock::Text { text }] => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn not_met_starts_the_next_turn_on_its_reason_and_met_ends_the_goal() {
    let (bodies, provider) = pursued(
        vec![
            reply("Started."),
            reply("not met: the tests still fail"),
            reply("Fixed."),
            reply("met: cargo test exits 0"),
        ],
        &PLAIN,
    );
    let goals = goals(&bodies);
    assert!(matches!(&goals[0], Goal::Set { condition } if condition == "ship it"));
    assert!(matches!(
        &goals[1],
        Goal::Verdict { verdict: Verdict::NotMet, reason, .. } if reason == "the tests still fail"
    ));
    assert!(matches!(
        &goals[2],
        Goal::Verdict {
            verdict: Verdict::Met,
            ..
        }
    ));
    assert!(matches!(&goals[3], Goal::Stopped { why: GoalStop::Met }));
    assert_eq!(goals.len(), 4);
    let inputs: Vec<(InputSource, String)> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::UserInput(input) => Some((input.source, input.text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        inputs,
        [
            (InputSource::Tui, "ship it".to_owned()),
            (InputSource::Goal, "the tests still fail".to_owned()),
        ]
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    let judged = &requests[1];
    assert_eq!(judged.tool_choice, ToolChoice::None);
    assert!(last_text(&judged.messages).ends_with("Condition: ship it"));
    assert_eq!(
        judged.messages.len(),
        3,
        "the conversation, then the question"
    );
}

#[test]
fn a_spent_allowance_pauses_the_goal_before_the_judge_is_asked() {
    let options = Options {
        goal_budget: Some("0.001".parse().unwrap()),
        ..PLAIN
    };
    let (bodies, provider) = pursued(vec![reply("Started.")], &options);
    assert!(matches!(
        goals(&bodies).last(),
        Some(Goal::Stopped {
            why: GoalStop::Allowance
        })
    ));
    assert_eq!(provider.requests().len(), 1, "no judge");
}

#[test]
fn an_unclear_answer_pauses_the_goal_and_no_turn_follows() {
    let (bodies, provider) = pursued(vec![reply("Started."), reply("Probably fine.")], &PLAIN);
    assert!(matches!(
        goals(&bodies).last(),
        Some(Goal::Stopped {
            why: GoalStop::Unclear
        })
    ));
    assert_eq!(provider.requests().len(), 2);
}

#[test]
fn impossible_ends_the_goal_with_its_reason() {
    let (bodies, _) = pursued(
        vec![reply("Looked."), reply("impossible: the API was removed")],
        &PLAIN,
    );
    let goals = goals(&bodies);
    assert!(matches!(
        &goals[1],
        Goal::Verdict { verdict: Verdict::Impossible, reason, .. } if reason == "the API was removed"
    ));
    assert!(matches!(
        goals.last(),
        Some(Goal::Stopped {
            why: GoalStop::Impossible
        })
    ));
}

#[test]
fn a_refused_key_ends_the_goal_with_its_cause() {
    let refused = fake::failing(crate::provider::ProviderError::Status {
        code: 401,
        retry_after: None,
        body_excerpt: String::new(),
        usage: crate::provider::UsageSeen::default(),
    });
    let (bodies, _) = pursued(vec![refused], &PLAIN);
    assert!(matches!(
        goals(&bodies).last(),
        Some(Goal::Stopped {
            why: GoalStop::Unusable { .. }
        })
    ));
}

#[test]
fn the_allowance_is_checked_again_after_the_judge_spends_and_no_turn_follows() {
    // A turn and a judge cost $0.0033 each; the allowance is spent between.
    let options = Options {
        goal_budget: Some("0.005".parse().unwrap()),
        ..PLAIN
    };
    let (bodies, provider) = pursued(
        vec![reply("Started."), reply("not met: keep going")],
        &options,
    );
    assert!(matches!(
        goals(&bodies).last(),
        Some(Goal::Stopped {
            why: GoalStop::Allowance
        })
    ));
    assert_eq!(provider.requests().len(), 2, "no turn after the judge");
}

#[test]
fn a_judges_reason_naming_a_skill_stays_plain_text() {
    // A built-in skill is found by its name whatever skills were discovered.
    let (bodies, _) = pursued(
        vec![
            reply("Started."),
            reply("not met: /commit"),
            reply("Done."),
            reply("met: done"),
        ],
        &PLAIN,
    );
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::SkillLoaded(_))),
        "a model's text invokes no skill"
    );
}

#[test]
fn a_condition_that_reads_as_a_command_is_refused() {
    let mut h = harness(Vec::new());
    h.session
        .handle(
            inbox::Inbound::Command(Command::SetGoal(Submission {
                text: "!rm -rf build".to_owned(),
                source: InputSource::Tui,
            })),
            None,
        )
        .unwrap();
    assert_eq!(goals(&h.bodies()), Vec::<Goal>::new());
    assert!(h.bodies().iter().any(|body| matches!(
        body,
        RecordBody::Error(error) if error.message.contains("not a !command")
    )));
}
