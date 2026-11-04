//! The spending the records prove, and what they keep uncertain.

use super::*;

fn money(text: &str) -> Money {
    text.parse().unwrap()
}

fn reserve_for(session: &mut Session, amount: &str) -> Seq {
    let op = session.writer.next_seq();
    reserve_attempt(session, op, 1, amount)
}

fn reserve_attempt(session: &mut Session, op: Seq, attempt: u32, amount: &str) -> Seq {
    session.append(RecordBody::RequestReserved(RequestReserved {
        op,
        attempt,
        purpose: Purpose::Turn,
        role: Role::Implementer,
        endpoint: "local".to_owned(),
        model: "m".to_owned(),
        reservation_usd: money(amount),
        budget_remaining_usd: None,
        prefix_hash: hash(),
        output_limit: 10,
    }))
}

fn settle(session: &mut Session, op: Seq, accounting: Accounting, cost: Cost) {
    settle_attempt(session, op, 1, accounting, cost);
}

fn settle_attempt(
    session: &mut Session,
    op: Seq,
    attempt: u32,
    accounting: Accounting,
    cost: Cost,
) {
    session.append(RecordBody::RequestOutcome(RequestOutcome {
        op,
        attempt,
        status: RequestStatus::Completed,
        error: None,
        usage: Usage::default(),
        accounting,
        cost_usd: cost,
        stop_reason: None,
    }));
}

fn cost(charged: &str, uncertain: &str) -> Cost {
    Cost {
        charged: money(charged),
        uncertain: money(uncertain),
    }
}

#[test]
fn a_settled_attempt_charges_what_it_cost() {
    let mut session = Session::new();
    let op = reserve_for(&mut session, "1");
    settle(&mut session, op, Accounting::Settled, cost("0.25", "0"));
    let ledger = session.replay().ledger;
    assert_eq!(
        (ledger.charged, ledger.uncertain),
        (money("0.25"), Money::ZERO)
    );
}

#[test]
fn a_released_attempt_costs_nothing_and_a_transmitted_one_keeps_its_bound() {
    let mut session = Session::new();
    let refused = reserve_for(&mut session, "1");
    settle(&mut session, refused, Accounting::Released, cost("0", "0"));
    let failed = reserve_for(&mut session, "2");
    settle(&mut session, failed, Accounting::Uncertain, cost("0", "2"));
    let ledger = session.replay().ledger;
    assert_eq!(ledger.uncertain, money("2"));
    assert_eq!(ledger.charged, Money::ZERO);
}

#[test]
fn an_open_reservation_counts_as_uncertain() {
    let mut session = Session::new();
    reserve_for(&mut session, "0.5");
    let ledger = session.replay().ledger;
    assert_eq!(ledger.uncertain, money("0.5"));
    assert_eq!(ledger.committed(), Some(money("0.5")));
}

fn delegate(session: &mut Session, cap: &str) -> Seq {
    let op = session.call("", "delegate", Origin::User, "review");
    session.append(RecordBody::ToolIntent(ToolIntent {
        after: None,
        read_execution: None,
        op,
        tool: "delegate".to_owned(),
        args: Spill::Inline(JsonObject::new()),
        intent_hash: hash(),
        cwd: "/work/proj".to_owned(),
        preimage: Some(None),
        observed_absent: Vec::new(),
        sandbox: AppliedSandbox {
            applied: SandboxKind::None,
            network: false,
            signals_scoped: Some(false),
        },
        env_policy: hash(),
        timeout_ms: 10,
        policy: Seq(1),
        child: Some(Some(
            serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000002")).unwrap(),
        )),
        child_budget_usd: Some(Some(money(cap))),
    }));
    op
}

#[test]
fn a_child_budget_counts_until_its_envelope_settles_it() {
    let mut session = Session::new();
    delegate(&mut session, "3");
    assert_eq!(session.replay().ledger.uncertain, money("3"));

    let mut session = Session::new();
    let op = delegate(&mut session, "3");
    session.append(RecordBody::ToolOutcome(ToolOutcome {
        op,
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(String::new()),
        capture: None,
        touched: None,
        process: None,
        edit: None,
        envelope: Some(Envelope {
            status: EnvelopeStatus::Completed,
            findings: Spill::Inline("fine".to_owned()),
            paths: Vec::new(),
            paths_omitted: 0,
            transcript: serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000002"))
                .unwrap(),
            usage: Usage::default(),
            cost_usd: cost("1.5", "0.25"),
        }),
    }));
    let ledger = session.replay().ledger;
    assert_eq!(
        (ledger.charged, ledger.uncertain),
        (money("1.5"), money("0.25"))
    );
}

#[test]
fn each_attempt_of_one_request_has_its_own_line() {
    let mut session = Session::new();
    let op = reserve_for(&mut session, "1");
    settle_attempt(&mut session, op, 1, Accounting::Uncertain, cost("0", "1"));
    reserve_attempt(&mut session, op, 2, "1");
    settle_attempt(&mut session, op, 2, Accounting::Settled, cost("0.25", "0"));
    reserve_attempt(&mut session, op, 3, "0.5");
    let replay = session.replay();
    assert_eq!(replay.operations.requests[&op].len(), 3);
    let ledger = replay.ledger;
    assert_eq!(
        (ledger.charged, ledger.uncertain),
        (money("0.25"), money("1.5"))
    );
}

fn fold_of(session: Session) -> Result<Replay, LedgerOverflow> {
    let Session { fs, mut writer } = session;
    writer.sync_pending().unwrap();
    drop(writer);
    let opened = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap();
    let layout = layout();
    Replay::fold(&opened.records, &Payloads::new(&fs, &layout))
}

#[test]
fn charged_and_uncertain_spending_past_the_range_together_is_an_error() {
    let mut session = Session::new();
    let op = reserve_for(&mut session, "0");
    settle(
        &mut session,
        op,
        Accounting::Settled,
        cost("600000000000000000", "0"),
    );
    reserve_for(&mut session, "600000000000000000");
    assert_eq!(fold_of(session), Err(LedgerOverflow));
}

#[test]
fn spending_past_the_range_of_money_is_an_error() {
    let mut session = Session::new();
    reserve_for(&mut session, "999999999999999999");
    reserve_for(&mut session, "999999999999999999");
    assert_eq!(fold_of(session), Err(LedgerOverflow));
}
