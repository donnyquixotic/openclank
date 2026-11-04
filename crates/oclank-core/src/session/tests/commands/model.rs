//! Switching the session model: recorded at once, used from the next turn,
//! and refused with the session going on when the model cannot be used.

use super::fake::MAX_OUTPUT;
use super::*;
use crate::provider::ModelId;
use crate::record::{Money, RequestReserved};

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

/// The output limit and reservation of each request the session made.
fn limits(ran: &Ran) -> Vec<(u32, Money)> {
    ran.reservations()
        .into_iter()
        .map(|reserved| (reserved.output_limit, reserved.reservation_usd))
        .collect()
}

#[test]
fn the_next_turn_asks_for_what_the_new_model_can_produce() {
    for (cap, limit, reservation) in [(2048, 2048, "0.01124"), (100_000, 8192, "0.04196")] {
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
            limits(&ran),
            [
                (MAX_OUTPUT, "0.06444".parse().unwrap()),
                (limit, reservation.parse().unwrap()),
            ],
            "a model that produces {cap}"
        );
        assert_eq!(other.requests()[0].limits.max_output_tokens, limit);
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
    assert_eq!(ran.bindings().len(), 1);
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
    // The flag reports the writer's own pass, which found nothing left.
    assert!(!error.redacted);
}

#[test]
fn a_switch_whose_bindings_would_pass_the_bound_is_refused_and_the_session_goes_on() {
    let other = Arc::new(FakeProvider::new(Vec::new()));
    let provider = Arc::new(FakeProvider::new(vec![reply("Still here.")]));
    let mut setup = setup(Arc::clone(&provider), &PLAIN);
    // Under the line bound as the session starts, over the inline bound
    // with any switch.
    setup.bindings.style = "s".repeat(MAX_INLINE_BYTES);
    setup.models = Arc::new(FakeModels {
        models: vec![("vendor/other".to_owned(), Arc::clone(&other))],
        prices: Some(other_prices()),
        refusal: None,
    });
    let ran = drive_on(
        setup,
        provider,
        vec![switch_to("fake", "vendor/other"), say("One.")],
        Some(Box::new(quit_after(1))),
    );
    assert_eq!(
        ran.errors(),
        [(
            "model".to_owned(),
            "the bindings would be too long to record".to_owned()
        )]
    );
    assert_eq!(ran.bindings().len(), 1);
    assert_eq!(other.requests().len(), 0);
    assert_eq!(ran.turns()[0].1, TurnEnd::Completed);
}
