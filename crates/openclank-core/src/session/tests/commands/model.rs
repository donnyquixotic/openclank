//! Switching the session model: recorded at once, used from the next turn,
//! and refused with the session going on when the model cannot be used.

use super::fake::MAX_OUTPUT;
use super::*;
use crate::provider::{ModelId, ModelRequest};
use crate::record::{Money, RequestStarted};

/// A dollar a million input tokens and five a million output, so a reply
/// costs 1000 × 1 + 20 × 5 millionths: $0.0011.
fn other_prices() -> Prices {
    Prices {
        input: "1".parse().unwrap(),
        output: "5".parse().unwrap(),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    }
}

fn switch_to(endpoint: &str, model: &str) -> Command {
    Command::SetModel(Binding {
        endpoint: endpoint.to_owned(),
        model: model.to_owned(),
        effort: None,
    })
}

/// Drives a session that can switch to `vendor/other`, served by `other`,
/// whose requests the session caps at 8192 output tokens.
fn drive_switching(
    first: Vec<Vec<Scripted>>,
    other: &Arc<FakeProvider>,
    initial: Vec<Command>,
    react: Option<Reaction>,
) -> Ran {
    let provider = Arc::new(FakeProvider::new(first));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(FakeModels {
        models: vec![("vendor/other".to_owned(), Arc::clone(other))],
        prices: Some(other_prices()),
        refusal: None,
    });
    drive_on(setup, provider, initial, react)
}

impl Ran {
    fn switches(&self) -> Vec<(Seq, Binding)> {
        self.records()
            .into_iter()
            .filter_map(|record| match record.body {
                RecordBody::Model(set) => Some((record.seq, set.model)),
                _ => None,
            })
            .collect()
    }

    fn requests_started(&self) -> Vec<RequestStarted> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::RequestStarted(started) => Some(started),
                _ => None,
            })
            .collect()
    }

    fn costs(&self) -> Vec<Option<Money>> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::RequestOutcome(outcome) => Some(outcome.cost_usd),
                _ => None,
            })
            .collect()
    }

    fn started_on(&self) -> Vec<Binding> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::TurnStarted(started) => Some(started.model),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_switch_between_turns_is_recorded_and_the_next_turn_runs_on_the_new_model() {
    let other = Arc::new(FakeProvider::new(vec![reply("From the other.")]));
    let ran = drive_switching(
        vec![reply("First.")],
        &other,
        vec![say("One.")],
        Some(Box::new({
            let mut quit = quit_after(2);
            let mut next = Some(vec![switch_to("fake", "vendor/other"), say("Two.")]);
            move |event| {
                let quitting = quit(event);
                if is(event, "turn_finished") {
                    return next.take().unwrap_or(quitting);
                }
                quitting
            }
        })),
    );
    let recorded = ran.switches();
    let [(_, switched)] = &recorded[..] else {
        panic!("expected one switch");
    };
    assert_eq!(switched.model, "vendor/other");
    assert_eq!(ran.started_on(), [binding("fake"), switched.clone()]);
    let started = ran.requests_started();
    let models: Vec<&str> = started
        .iter()
        .map(|started| started.model.as_str())
        .collect();
    assert_eq!(models, ["vendor/model", "vendor/other"]);
    assert_eq!(ran.costs()[1], Some("0.0011".parse().unwrap()));
    assert_eq!(ran.provider.requests().len(), 1);
    let sent = other.requests();
    assert_eq!(
        sent[0].model.model,
        "vendor/other".parse::<ModelId>().unwrap()
    );
    assert_eq!(
        sent[0].messages,
        [
            text(MessageRole::User, "One."),
            text(MessageRole::Assistant, "First."),
            text(MessageRole::User, "Two."),
        ]
    );
    assert!(ran.ends_with_shutdown());
}

#[test]
fn provider_state_goes_to_any_model_on_its_endpoint_and_nowhere_else() {
    let provider = Arc::new(FakeProvider::new(vec![
        fake::with_state(reply("First.")),
        reply("Fourth."),
    ]));
    let same = Arc::new(FakeProvider::new(vec![reply("Second.")]));
    let elsewhere = Arc::new(FakeProvider::new(vec![reply("Third.")]).on("elsewhere"));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(FakeModels {
        models: vec![
            ("vendor/model".to_owned(), Arc::clone(&provider)),
            ("vendor/other".to_owned(), Arc::clone(&same)),
            ("vendor/third".to_owned(), Arc::clone(&elsewhere)),
        ],
        prices: None,
        refusal: None,
    });
    let mut next = vec![
        vec![switch_to("fake", "vendor/model"), say("Four.")],
        vec![switch_to("elsewhere", "vendor/third"), say("Three.")],
        vec![switch_to("fake", "vendor/other"), say("Two.")],
    ];
    let react: Reaction = Box::new(move |event| {
        if !is(event, "turn_finished") {
            return Vec::new();
        }
        next.pop().unwrap_or_else(|| vec![Command::Quit])
    });
    drive_on(setup, Arc::clone(&provider), vec![say("One.")], Some(react));
    let state = |sent: &[ModelRequest]| {
        sent[0].messages[1]
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::Opaque { .. }))
    };
    assert!(state(&same.requests()), "another model on the endpoint");
    assert!(!state(&elsewhere.requests()), "another endpoint");
    assert!(state(&provider.requests()[1..]), "back on the endpoint");
}

#[test]
fn a_switch_during_a_turn_is_recorded_at_once_and_leaves_that_turn_on_its_model() {
    let other = Arc::new(FakeProvider::new(vec![reply("From the other.")]));
    // The first turn takes two steps, and the switch comes during the
    // first; the next message comes once that turn has ended.
    let ran = drive_switching(
        vec![calls(&[("c1", "read", "{}")]), reply("First.")],
        &other,
        vec![say("One.")],
        Some(Box::new({
            let mut quit = quit_after(2);
            let mut switch = Some(vec![switch_to("fake", "vendor/other")]);
            let mut next = Some(vec![say("Two.")]);
            move |event| {
                let quitting = quit(event);
                if is(event, "request_started") {
                    return switch.take().unwrap_or(quitting);
                }
                if is(event, "turn_finished") {
                    return next.take().unwrap_or(quitting);
                }
                quitting
            }
        })),
    );
    let (switched, model) = ran.switches().remove(0);
    let output = ran
        .records()
        .into_iter()
        .find_map(|record| matches!(record.body, RecordBody::ModelOutput(_)).then_some(record.seq))
        .unwrap();
    assert!(switched < output, "recorded while the first step streamed");
    let models: Vec<String> = ran
        .requests_started()
        .into_iter()
        .map(|started| started.model)
        .collect();
    assert_eq!(models, ["vendor/model", "vendor/model", "vendor/other"]);
    assert_eq!(ran.provider.requests().len(), 2);
    assert_eq!(other.requests().len(), 1);
    assert_eq!(ran.started_on()[1], model);
}

#[test]
fn a_model_that_cannot_be_used_is_refused_and_the_session_goes_on() {
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let ran = drive_switching(
        vec![reply("Still here.")],
        &other,
        vec![
            switch_to("fake", "vendor/missing"),
            // Served by the fake endpoint, not the one named.
            switch_to("elsewhere", "vendor/other"),
            switch_to("fake", &format!("vendor/{KNOWN}")),
            // The model already bound.
            switch_to("fake", "vendor/model"),
            say("One."),
        ],
        Some(Box::new(quit_after(1))),
    );
    let errors = ran.errors();
    let classes: Vec<&str> = errors.iter().map(|(class, _)| class.as_str()).collect();
    assert_eq!(classes, ["model"; 3]);
    assert_eq!(errors[0].1, "`vendor/missing` is not in the catalog");
    assert_eq!(
        errors[1].1,
        "the provider serves fake, and the session model is on elsewhere"
    );
    // A name holding a key is refused like any other unknown model, and
    // the key never reaches the record.
    assert_eq!(
        errors[2].1,
        "`vendor/[REDACTED:credential]` is not in the catalog"
    );
    assert_eq!(ran.switches(), []);
    assert_eq!(ran.provider.requests().len(), 1);
    assert_eq!(other.requests().len(), 0);
    assert_eq!(ran.turns()[0].1, TurnEnd::Completed);
}

#[test]
fn the_next_turn_asks_for_what_the_new_model_can_produce() {
    for (cap, limit) in [(2048, 2048), (100_000, 8192)] {
        let other = Arc::new(FakeProvider::with_max_output(
            vec![reply("From the other.")],
            cap,
        ));
        let ran = drive_switching(
            vec![reply("First.")],
            &other,
            vec![say("One.")],
            Some(on_first_text(
                vec![switch_to("fake", "vendor/other"), say("Two.")],
                2,
            )),
        );
        assert_eq!(
            ran.provider.requests()[0].limits.max_output_tokens,
            MAX_OUTPUT
        );
        assert_eq!(
            other.requests()[0].limits.max_output_tokens,
            limit,
            "a model that produces {cap}"
        );
    }
}

#[test]
fn an_oversized_switch_is_refused_and_every_turn_completes() {
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let huge = format!("vendor/{}", "m".repeat(256 * 1024));
    let long = format!("vendor/{}", "m".repeat(60 * 1024));
    let ran = drive_switching(
        vec![reply("First."), reply("Second.")],
        &other,
        vec![say("One.")],
        Some(on_first_text(
            vec![
                switch_to("fake", &huge),
                switch_to("fake", &long),
                say("Two."),
            ],
            2,
        )),
    );
    let errors = ran.errors();
    let refused = |bytes: usize| {
        (
            "model".to_owned(),
            format!("a model name is {bytes} bytes: use 1 to 256"),
        )
    };
    assert_eq!(errors, [refused(huge.len()), refused(long.len())]);
    assert_eq!(ran.switches(), []);
    let ends: Vec<TurnEnd> = ran.turns().into_iter().map(|(_, end)| end).collect();
    assert_eq!(ends, [TurnEnd::Completed, TurnEnd::Completed]);
    assert!(ran.ends_with_shutdown());
}

#[test]
fn a_known_value_across_the_refusals_cut_is_redacted_before_the_cut() {
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(FakeModels {
        refusal: Some(format!("{}{KNOWN} after", ".".repeat(4090))),
        ..FakeModels::default()
    });
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&shown);
    let ran = drive_on(
        setup,
        provider,
        vec![switch_to("fake", "vendor/missing"), Command::Quit],
        Some(Box::new(move |event| {
            seen.lock()
                .unwrap()
                .push(event.json_line().unwrap().into_owned());
            Vec::new()
        })),
    );
    let (class, message) = &ran.errors()[0];
    assert_eq!(class, "model");
    assert!(message.starts_with(&".".repeat(4090)), "{message}");
    assert!(!message.contains(&KNOWN[..6]), "{message}");
    assert!(
        shown
            .lock()
            .unwrap()
            .iter()
            .all(|line| !line.contains(&KNOWN[..6]))
    );
}

#[test]
fn a_refusal_redacted_before_the_writer_is_recorded_as_the_writer_left_it() {
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    setup.models = Arc::new(FakeModels {
        refusal: Some(format!("the endpoint said {KNOWN} was wrong")),
        ..FakeModels::default()
    });
    let ran = drive_on(
        setup,
        provider,
        vec![switch_to("fake", "vendor/missing"), Command::Quit],
        None,
    );
    let errors: Vec<Record> = ran
        .records()
        .into_iter()
        .filter(|record| matches!(record.body, RecordBody::Error(_)))
        .collect();
    let [error] = &errors[..] else {
        panic!("expected one error record, got {errors:?}");
    };
    let RecordBody::Error(body) = &error.body else {
        unreachable!();
    };
    assert_eq!(
        body.message,
        "the endpoint said [REDACTED:credential] was wrong"
    );
}
