//! Switching the session model: recorded at once, used from the next turn,
//! and refused with the session going on when the model cannot be used.

use super::*;
use crate::provider::ModelId;
use crate::record::RequestReserved;

/// A dollar a million input tokens and five a million output, so a request
/// reserves 1000 × 1 + 4096 × 5 millionths: $0.02148.
fn other_prices() -> Prices {
    Prices {
        input: "1".parse().unwrap(),
        output: "5".parse().unwrap(),
        cache_read: None,
        cache_write: None,
    }
}

fn switch_to(endpoint: &str, model: &str) -> Command {
    Command::SetModel(Binding {
        endpoint: endpoint.to_owned(),
        model: model.to_owned(),
        effort: None,
    })
}

/// Drives a session that can switch to `vendor/other`, served by `other`.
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
    });
    drive_on(setup, provider, initial, react)
}

impl Ran {
    fn bindings(&self) -> Vec<(Seq, Bindings)> {
        self.records()
            .into_iter()
            .filter_map(|record| match record.body {
                RecordBody::Bindings(bindings) => Some((record.seq, bindings)),
                _ => None,
            })
            .collect()
    }

    fn reservations(&self) -> Vec<RequestReserved> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::RequestReserved(reserved) => Some(reserved),
                _ => None,
            })
            .collect()
    }

    fn started_on(&self) -> Vec<Seq> {
        self.bodies()
            .into_iter()
            .filter_map(|body| match body {
                RecordBody::TurnStarted(started) => Some(started.bindings),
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
    let bindings = ran.bindings();
    let [(first, initial), (second, switched)] = &bindings[..] else {
        panic!("expected two bindings records");
    };
    assert_eq!(switched.source, ConfigSource::Command);
    assert_eq!(switched.session_model.model, "vendor/other");
    // Only the session model moves; the roles and the budget stay.
    assert_eq!(
        Bindings {
            session_model: initial.session_model.clone(),
            source: ConfigSource::Initial,
            ..switched.clone()
        },
        *initial
    );
    assert_eq!(ran.started_on(), [*first, *second]);
    let reserved = ran.reservations();
    let models: Vec<&str> = reserved
        .iter()
        .map(|reserved| reserved.model.as_str())
        .collect();
    assert_eq!(models, ["vendor/model", "vendor/other"]);
    assert_eq!(reserved[1].reservation_usd, "0.02148".parse().unwrap());
    assert_eq!(ran.provider.requests().len(), 1);
    let sent = other.requests();
    assert_eq!(sent[0].model.model, ModelId("vendor/other".to_owned()));
    // The conversation carries on across the switch.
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
fn a_switch_during_a_turn_is_recorded_at_once_and_leaves_that_turn_on_its_model() {
    let other = Arc::new(FakeProvider::new(vec![reply("From the other.")]));
    // The first turn takes two steps, and the switch comes during the
    // first.
    let ran = drive_switching(
        vec![calls(&[("c1", "read", "{}")]), reply("First.")],
        &other,
        vec![say("One.")],
        Some(Box::new({
            let mut quit = quit_after(2);
            let mut next = Some(vec![switch_to("fake", "vendor/other"), say("Two.")]);
            move |event| {
                let quitting = quit(event);
                if is(event, "request_reserved") {
                    return next.take().unwrap_or(quitting);
                }
                quitting
            }
        })),
    );
    let switched = ran.bindings()[1].0;
    let output = ran
        .records()
        .into_iter()
        .find_map(|record| matches!(record.body, RecordBody::ModelOutput(_)).then_some(record.seq))
        .unwrap();
    assert!(switched < output, "recorded while the first step streamed");
    let models: Vec<String> = ran
        .reservations()
        .into_iter()
        .map(|reserved| reserved.model)
        .collect();
    assert_eq!(models, ["vendor/model", "vendor/model", "vendor/other"]);
    assert_eq!(ran.provider.requests().len(), 2);
    assert_eq!(other.requests().len(), 1);
    assert_eq!(ran.started_on()[1], switched);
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
            switch_to("fake", concat!("sk-", "abcdefghijklmnopqrstuvwxyz0123")),
            // The model already bound.
            switch_to("fake", "vendor/model"),
            say("One."),
        ],
        Some(Box::new(quit_after(1))),
    );
    let errors = ran.errors();
    let classes: Vec<&str> = errors.iter().map(|(class, _)| class.as_str()).collect();
    assert_eq!(classes, ["model"; 4]);
    assert_eq!(errors[0].1, "`vendor/missing` is not in the catalog");
    assert_eq!(
        errors[1].1,
        "the provider serves fake, and the session model is on elsewhere"
    );
    for (_, message) in &errors[2..] {
        assert_eq!(
            message,
            "the model's name holds a key or a credential's shape"
        );
    }
    assert_eq!(ran.bindings().len(), 1);
    assert_eq!(ran.provider.requests().len(), 1);
    assert_eq!(other.requests().len(), 0);
    assert_eq!(ran.turns()[0].1, TurnEnd::Completed);
}
