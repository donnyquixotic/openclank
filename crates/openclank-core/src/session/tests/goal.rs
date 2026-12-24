//! `/goal`: the judge after each turn, the next turn on its reason, and
//! the pauses that wait for your next message.

use tokio::sync::mpsc;

use super::*;
use crate::frontend::{Command, Submission};
use crate::provider::ToolChoice;
use crate::record::{Goal, GoalStop, InputSource, Verdict};
use crate::scratch::Scratch;
use crate::tools::FileTools;
use crate::workspace::Workspace;

/// Runs a session on `replies` that is given `/goal ship it` and nothing
/// else, as `exec` runs one, and returns what it recorded and asked.
fn pursued(replies: Vec<Vec<Scripted>>, options: &Options) -> (Vec<RecordBody>, Arc<FakeProvider>) {
    pursued_within(replies, options, None)
}

/// As [`pursued`], the run's spending limited to `usd` when given.
fn pursued_within(
    replies: Vec<Vec<Scripted>>,
    options: &Options,
    usd: Option<&str>,
) -> (Vec<RecordBody>, Arc<FakeProvider>) {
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
    let session = Session::start(writer(&store), setup, Box::new(|_| {}))
        .unwrap()
        .with_spend_limit(usd.and_then(|usd| usd.parse().ok()));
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
    // The records keep the bare text; the model is told whose it is.
    assert_eq!(
        last_text(&requests[0].messages),
        "The user set a goal. Work until this condition holds: ship it"
    );
    assert_eq!(
        last_text(&requests[2].messages),
        "The goal isn't met yet, by a check of the conversation: the tests still fail"
    );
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

#[test]
fn a_turn_refused_an_approval_nobody_can_give_ends_the_goal_once_it_is_judged() {
    let touch = r#"{"command": "touch done.txt"}"#;
    let judged = |verdict: &str| {
        let store = Store::new();
        let provider = Arc::new(FakeProvider::new(vec![
            calls(&[("c0", "shell", touch)]),
            reply("It needs your approval."),
            reply(verdict),
            // What another turn would get, were one started.
            reply("Tried again."),
            reply("impossible: it still needs approval"),
        ]));
        let (sender, commands) = mpsc::channel(8);
        sender
            .try_send(Command::SetGoal(Submission {
                text: "done.txt exists".to_owned(),
                source: InputSource::ExecArg,
            }))
            .unwrap();
        drop(sender);
        let scratch = Scratch::new();
        let mut setup = setup(Arc::clone(&provider), &PLAIN);
        setup.files = Some(Arc::new(FileTools::new(
            Workspace::open(&scratch, &[]).unwrap(),
            None,
            &crate::permissions::Exclusions::default(),
            Arc::default(),
        )));
        setup.shell = Some(Arc::new(shell::Backend::default()));
        let session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
        block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
        (goals(&files::bodies_of(&store)), provider.requests().len())
    };
    let (goals, requests) = judged("not met: done.txt doesn't exist");
    assert!(
        matches!(
            goals.last(),
            Some(Goal::Stopped { why: GoalStop::Unusable { message } })
                if message == "a call needed an approval, which exec can't ask for"
        ),
        "{goals:?}"
    );
    assert_eq!(requests, 3, "no turn follows the verdict");
    let (goals, _) = judged("met: the model made it another way");
    assert!(matches!(
        goals.last(),
        Some(Goal::Stopped { why: GoalStop::Met })
    ));
}

/// The texts of the messages `bodies` record, yours and the goal's.
fn inputs(bodies: &[RecordBody]) -> Vec<String> {
    bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::UserInput(input) => Some(input.text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_goal_run_stops_at_its_limit_unless_the_judge_has_met_it() {
    let stopped_at = |usd: &str| Goal::Stopped {
        why: GoalStop::Limit {
            usd: usd.parse().unwrap(),
        },
    };
    // Each reply costs $0.0033. The turn's reply reaches $0.003: no judge.
    let (bodies, provider) = pursued_within(
        vec![reply("Started."), reply("met: done")],
        &PLAIN,
        Some("0.003"),
    );
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(goals(&bodies).last(), Some(&stopped_at("0.003")));
    assert_eq!(
        inputs(&bodies),
        ["ship it\n\nThis run stops at about $0.003 of spending."]
    );
    // The judge's "not met" reaches $0.006: its turn isn't sent.
    let (bodies, provider) = pursued_within(
        vec![
            reply("Started."),
            reply("not met: the tests still fail"),
            reply("Past the limit."),
        ],
        &PLAIN,
        Some("0.006"),
    );
    assert_eq!(provider.requests().len(), 2);
    let stops: Vec<Goal> = goals(&bodies)
        .into_iter()
        .filter(|goal| matches!(goal, Goal::Stopped { .. }))
        .collect();
    assert_eq!(stops, [stopped_at("0.006")], "stopped once, by the limit");
    assert_eq!(
        inputs(&bodies)[1],
        "the tests still fail\n\nSpent so far: $0.0066 of $0.006."
    );
    // Under it, the next turn is told both amounts in the same form.
    let (bodies, _) = pursued_within(
        vec![
            reply("Started."),
            reply("not met: the tests still fail"),
            reply("Fixed."),
            reply("met: done"),
        ],
        &PLAIN,
        Some("0.5"),
    );
    assert_eq!(
        inputs(&bodies)[1],
        "the tests still fail\n\nSpent so far: $0.0066 of $0.50."
    );
    // The judge's "met" reaches it: the goal was met.
    let (bodies, _) = pursued_within(
        vec![reply("Started."), reply("met: done")],
        &PLAIN,
        Some("0.006"),
    );
    assert_eq!(
        goals(&bodies).last(),
        Some(&Goal::Stopped { why: GoalStop::Met })
    );
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::Error(error) if error.class == "budget"))
    );
}
