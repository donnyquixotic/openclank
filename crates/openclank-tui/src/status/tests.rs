use openclank_core::frontend::{EventKind, Retry};
use openclank_core::provider::{ProviderError, UsageSeen};
use openclank_core::record::{
    CommandRan, Exit, ModeSet, Money, PermissionMode, RecordBody, Seq, Spending, TurnEnd,
};
use ratatui::style::Color;

use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Widget};

use std::time::{Duration, Instant};

use openclank_core::provider::ModelRef;

use openclank_core::record::{RequestOutcome, RequestStatus, Usage};

use super::{AutoRuns, Price, Status};
use crate::settings::UsageShown;
use crate::testing::{event, header, record, turn_finished, turn_started};

fn money(text: &str) -> Money {
    text.parse().unwrap_or(Money::ZERO)
}

fn shown(status: &Status) -> String {
    status.line(120, false, Instant::now()).to_string()
}

#[test]
fn shows_the_model_the_spending_and_a_running_turn() {
    let mut status = Status::default();
    assert_eq!(shown(&status), "○ $0 · ? for help");
    status.apply(&record(header("anthropic/claude-haiku-5.5")));
    status.apply(&event(EventKind::Meter(Spending {
        usd: money("0.0000038"),
        unpriced: false,
    })));
    assert_eq!(
        shown(&status),
        "○ anthropic/claude-haiku-5.5 · <$0.0001 · ? for help"
    );
    // A turn shows the model it runs on, which a planner makes another.
    status.apply(&turn_started());
    assert!(status.working());
    status.apply(&event(EventKind::Meter(Spending {
        usd: money("0.01"),
        unpriced: true,
    })));
    assert_eq!(
        shown(&status),
        "● working 0s · esc to stop · vendor/model · $0.01 + price unknown"
    );
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(!status.working());
}

#[test]
fn a_model_without_a_price_shows_its_spending_as_unknown() {
    let mut status = Status::default();
    status.apply(&event(EventKind::Meter(Spending {
        usd: Money::ZERO,
        unpriced: true,
    })));
    assert_eq!(shown(&status), "○ price unknown · ? for help");
}

/// A status line on `model`, where `on-this-computer` runs locally and
/// `priced` alone has a price.
fn priced(model: &str) -> Status {
    let mut status = Status {
        prices: Some(Box::new(|model: &ModelRef| match model.model.as_str() {
            "on-this-computer" => Price::Local,
            "priced" => Price::Known,
            _ => Price::Unknown,
        })),
        ..Status::default()
    };
    status.apply(&record(header(model)));
    status
}

/// The tokens of one request.
fn tokens(input: u64, output: u64) -> RequestOutcome {
    RequestOutcome {
        op: Seq(1),
        attempt: 1,
        status: RequestStatus::Completed,
        error: None,
        usage: Usage {
            input,
            output,
            cache_read: 0,
            cache_write: 0,
        },
        cost_usd: None,
        stop_reason: None,
    }
}

#[test]
fn the_usage_part_shows_cost_tokens_or_both_tokens_on_a_local_model_and_an_unknown_price_from_the_start()
 {
    let mut local = priced("on-this-computer");
    let unknown = priced("unlisted");
    let mut known = priced("priced");

    assert_eq!(shown(&local), "○ on-this-computer · 0 tokens · ? for help");
    assert_eq!(
        shown(&unknown),
        "○ unlisted · price unknown · 0 tokens · ? for help"
    );
    assert_eq!(shown(&known), "○ priced · $0 · ? for help");
    for status in [&mut local, &mut known] {
        status.apply(&record(RecordBody::RequestOutcome(tokens(40_000, 8_200))));
        status.apply(&event(EventKind::Meter(Spending {
            usd: money("0.31"),
            unpriced: false,
        })));
    }
    // A local model shows its tokens whatever the setting.
    local.usage = UsageShown::Both;
    assert_eq!(
        shown(&local),
        "○ on-this-computer · 48.2k tokens · ? for help"
    );
    let mut shows = |usage| {
        known.usage = usage;
        shown(&known)
    };
    assert_eq!(shows(UsageShown::Cost), "○ priced · $0.31 · ? for help");
    assert_eq!(
        shows(UsageShown::Tokens),
        "○ priced · 48.2k tokens · ? for help"
    );
    assert_eq!(
        shows(UsageShown::Both),
        "○ priced · $0.31 · 48.2k tokens · ? for help"
    );
}

#[test]
fn tokens_read_as_a_person_counts_them() {
    assert_eq!(super::tokens(512), "512 tokens");
    assert_eq!(super::tokens(48_200), "48.2k tokens");
    assert_eq!(super::tokens(1_250_000), "1.2M tokens");
}

#[test]
fn a_line_too_narrow_is_cut_without_skipping_a_grapheme_too_wide_for_it() {
    let spans = vec![ratatui::text::Span::raw("○ abcd\u{754C}efgh")];
    let line = super::cut(spans, 7);
    let mut buffer = Buffer::empty(Rect::new(0, 0, 7, 1));
    Paragraph::new(line.clone()).render(buffer.area, &mut buffer);
    let drawn: String = buffer.content.iter().map(Cell::symbol).collect();
    assert_eq!(drawn.trim_end(), "○ abcd");
    assert_eq!(line.to_string(), "○ abcd");
}

#[test]
fn cost_sums_every_request_and_shows_the_meter() {
    let mut status = Status::default();
    for (input, cache_read) in [(100, 0), (20, 900)] {
        status.record(&RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(1),
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage {
                input,
                output: 10,
                cache_read,
                cache_write: 0,
            },
            cost_usd: None,
            stop_reason: None,
        }));
    }
    status.apply(&event(EventKind::Meter(Spending {
        usd: money("0.25"),
        unpriced: false,
    })));
    assert_eq!(
        status.cost(),
        [
            "spent this session: $0.25",
            "tokens: 120 input, 20 output, 900 read from cache, 0 written to cache",
            "requests: 2",
        ]
    );
}

#[test]
fn cost_on_a_model_on_this_computer_says_its_tokens_not_a_price() {
    let mut status = priced("on-this-computer");
    status.apply(&record(RecordBody::RequestOutcome(tokens(1_000, 200))));
    status.apply(&event(EventKind::Meter(Spending {
        usd: Money::ZERO,
        unpriced: true,
    })));
    assert_eq!(
        status.cost(),
        [
            "spent this session: 1.2k tokens",
            "tokens: 1000 input, 200 output, 0 read from cache, 0 written to cache",
            "requests: 1",
        ]
    );
    let mut remote = priced("unlisted");
    remote.apply(&event(EventKind::Meter(Spending {
        usd: Money::ZERO,
        unpriced: true,
    })));
    assert_eq!(remote.cost()[0], "spent this session: price unknown");
}

#[test]
fn the_line_shows_how_full_the_window_is_once_a_request_says() {
    use openclank_core::frontend::ContextUse;
    let mut status = Status::default();
    assert_eq!(shown(&status), "○ $0 · ? for help");
    status.apply(&event(EventKind::Context(ContextUse {
        tokens: 1,
        window: 200_000,
    })));
    assert_eq!(shown(&status), "○ $0 · 1% of context · ? for help");
    status.apply(&event(EventKind::Context(ContextUse {
        tokens: 150_000,
        window: 200_000,
    })));
    assert_eq!(shown(&status), "○ $0 · 75% of context · ? for help");
}

#[test]
fn a_summary_outside_a_turn_shows_as_work_until_its_own_end() {
    use openclank_core::frontend::ContextUse;
    use openclank_core::record::{Compacted, EngineError, RecordBody, RequestStarted, Seq};
    let started = RecordBody::RequestStarted(RequestStarted {
        op: Seq(9),
        attempt: 1,
        endpoint: "openrouter".to_owned(),
        model: "vendor/model".to_owned(),
    });
    let error = |class: &str| {
        RecordBody::Error(EngineError {
            class: class.to_owned(),
            message: "x".to_owned(),
        })
    };
    let mut status = Status::default();
    status.apply(&event(EventKind::Context(ContextUse {
        tokens: 180_000,
        window: 200_000,
    })));
    status.record(&started);
    assert_eq!(
        shown(&status),
        "● working 0s · esc to stop · $0 · 90% of context"
    );
    status.record(&error("model"));
    assert!(status.working(), "an unrelated refusal leaves it running");
    status.record(&RecordBody::Compacted(Compacted {
        op: Seq(9),
        kept_from: 3,
        summary: "The summary.".to_owned(),
    }));
    assert_eq!(
        shown(&status),
        "○ $0 · ? for help",
        "done, and the meter cleared"
    );
    status.record(&started);
    status.record(&error("compact"));
    assert!(!status.working(), "a compaction that failed is over");
    status.record(&started);
    status.record(&RecordBody::Resumed);
    assert!(
        !status.working(),
        "nothing interrupted runs again on resume"
    );
}

#[test]
fn a_cut_inside_a_turn_clears_the_meter_and_leaves_the_turn_running() {
    use openclank_core::frontend::ContextUse;
    use openclank_core::record::{CompactedInTurn, RecordBody, Seq};
    let mut status = Status::default();
    status.apply(&turn_started());
    status.apply(&event(EventKind::Context(ContextUse {
        tokens: 180_000,
        window: 200_000,
    })));
    status.record(&RecordBody::CompactedInTurn(CompactedInTurn {
        op: Seq(12),
        kept_reply: Seq(9),
        summary: "The summary.".to_owned(),
    }));
    assert!(status.working(), "the turn goes on");
    assert!(!shown(&status).contains("of context"), "{}", shown(&status));
}

#[test]
fn a_compaction_inside_a_turn_leaves_the_turn_running() {
    use openclank_core::record::{Compacted, RecordBody, RequestStarted, Seq};
    let mut status = Status::default();
    status.apply(&turn_started());
    status.record(&RecordBody::RequestStarted(RequestStarted {
        op: Seq(9),
        attempt: 1,
        endpoint: "openrouter".to_owned(),
        model: "vendor/model".to_owned(),
    }));
    status.record(&RecordBody::Compacted(Compacted {
        op: Seq(9),
        kept_from: 3,
        summary: "The summary.".to_owned(),
    }));
    assert!(status.working(), "the turn goes on");
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(!status.working());
    status.apply(&turn_started());
    status.record(&RecordBody::RequestStarted(RequestStarted {
        op: Seq(10),
        attempt: 1,
        endpoint: "openrouter".to_owned(),
        model: "vendor/model".to_owned(),
    }));
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(!status.working(), "a turn's own request ends with the turn");
}

#[test]
fn cost_breaks_the_spending_down_by_model_once_there_are_several() {
    use openclank_core::record::{
        RecordBody, RequestOutcome, RequestStarted, RequestStatus, Seq, Usage,
    };
    let started = |model: &str| {
        RecordBody::RequestStarted(RequestStarted {
            op: Seq(1),
            attempt: 1,
            endpoint: "openrouter".to_owned(),
            model: model.to_owned(),
        })
    };
    let outcome = |cost: &str| {
        RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(1),
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage::default(),
            cost_usd: Some(money(cost)),
            stop_reason: None,
        })
    };
    let mut status = Status::default();
    status.record(&started("vendor/opus"));
    status.record(&outcome("0.3"));
    assert_eq!(status.cost().len(), 3, "one model, no breakdown");
    status.record(&started("vendor/sonnet"));
    status.record(&outcome("0.1"));
    // An agent's requests count by their own model too.
    let RecordBody::RequestOutcome(agents) = outcome("0.02") else {
        unreachable!()
    };
    status.agent_request(Some("openrouter/vendor/sonnet".to_owned()), &agents);
    assert_eq!(
        status.cost()[1..3],
        [
            "  openrouter/vendor/opus    $0.30  1 request",
            "  openrouter/vendor/sonnet  $0.12  2 requests",
        ]
    );
}

#[test]
fn the_line_shows_the_running_model_and_the_picker_the_sessions() {
    use openclank_core::record::{Binding, ModelSet, RecordBody, RequestStarted, Seq};
    let mut status = Status::default();
    status.apply(&record(header("vendor/session")));
    // `turn_started` runs on openrouter/vendor/model, as a planner would.
    status.apply(&turn_started());
    assert!(shown(&status).contains(" · vendor/model · "));
    assert_eq!(status.model(), Some("openrouter/vendor/session"));
    // A switch while the planner runs shows once that turn ends.
    status.apply(&record(RecordBody::Model(ModelSet {
        model: Binding {
            endpoint: "openrouter".to_owned(),
            model: "vendor/next".to_owned(),
            effort: None,
        },
    })));
    assert!(shown(&status).contains(" · vendor/model · "));
    assert_eq!(status.model(), Some("openrouter/vendor/next"));
    // The fallback takes over inside the turn, at its first request.
    status.apply(&record(RecordBody::RequestStarted(RequestStarted {
        op: Seq(9),
        attempt: 1,
        endpoint: "openrouter".to_owned(),
        model: "vendor/spare".to_owned(),
    })));
    assert!(shown(&status).contains(" · vendor/spare · "));
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(shown(&status).starts_with("○ vendor/next · "));
}

#[test]
fn a_turn_that_alone_ran_on_the_fallback_gives_the_line_back_to_the_sessions_model() {
    use openclank_core::record::{RecordBody, RequestStarted, Seq};
    let mut status = Status::default();
    status.apply(&record(header("vendor/session")));
    status.apply(&turn_started());
    status.apply(&record(RecordBody::RequestStarted(RequestStarted {
        op: Seq(9),
        attempt: 1,
        endpoint: "openrouter".to_owned(),
        model: "vendor/spare".to_owned(),
    })));
    assert!(shown(&status).contains(" · vendor/spare · "));
    assert_eq!(status.model(), Some("openrouter/vendor/session"));
    status.apply(&turn_finished(TurnEnd::Completed));
    assert!(shown(&status).starts_with("○ vendor/session · "));
}

#[test]
fn auto_shows_the_network_and_without_the_sandbox_says_so_in_the_warning_color() {
    let mut status = Status::default();
    let auto = RecordBody::Mode(ModeSet {
        mode: PermissionMode::Auto,
    });
    status.apply(&record(auto));
    assert_eq!(shown(&status), "○ auto · $0 · ? for help");
    status.auto = AutoRuns::SandboxedWithNetwork;
    let line = status.line(120, false, Instant::now());
    assert_eq!(line.to_string(), "○ auto (network) · $0 · ? for help");
    assert!(line.spans.iter().all(|span| span.style.fg.is_none()));
    status.auto = AutoRuns::Unsandboxed;
    let line = status.line(120, false, Instant::now());
    assert_eq!(line.to_string(), "○ auto (no sandbox) · $0 · ? for help");
    let warned: Vec<_> = line
        .spans
        .iter()
        .filter(|span| span.style.fg == Some(Color::Yellow))
        .map(|span| span.content.as_ref())
        .collect();
    assert_eq!(warned, ["auto (no sandbox)"]);
}

#[test]
fn the_line_shows_the_branch_as_head_names_it_after_each_turn() {
    let root = std::env::temp_dir().join(format!(
        "openclank-tui-branch-{}",
        openclank_core::record::SessionId::generate()
    ));
    let head = root.join(".git").join("HEAD");
    std::fs::create_dir_all(head.parent().unwrap()).unwrap();
    std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
    let mut status = Status {
        git_root: Some(root.clone()),
        ..Status::default()
    };
    status.read_branch();
    assert_eq!(shown(&status), "○ $0 · main · ? for help");
    std::fs::write(&head, "ref: refs/heads/feat/topic\n").unwrap();
    status.apply(&turn_started());
    status.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(shown(&status), "○ $0 · feat/topic · ? for help");
    // A `!command` may switch the branch too.
    std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
    status.apply(&record(RecordBody::CommandRan(CommandRan {
        input: Seq(1),
        exit: Some(Exit::Code(0)),
        text: String::new(),
    })));
    assert_eq!(shown(&status), "○ $0 · main · ? for help");
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(shown(&Status::default()), "○ $0 · ? for help");
}

/// A screen's session on `Haiku 5.5` in `mode`, with auto as
/// `auto` says, `spent` so far, `context` percent of the window used
/// when known, on `branch`.
fn session(
    mode: PermissionMode,
    auto: AutoRuns,
    spent: &str,
    context: Option<u64>,
    branch: &str,
) -> Status {
    let mut status = Status {
        names: Some(Box::new(|_| Some("Haiku 5.5".to_owned()))),
        auto,
        ..Status::default()
    };
    status.apply(&record(header("anthropic/claude-haiku-5.5")));
    status.apply(&record(RecordBody::Mode(ModeSet { mode })));
    status.apply(&event(EventKind::Meter(Spending {
        usd: money(spent),
        unpriced: false,
    })));
    if let Some(tokens) = context {
        status.apply(&event(EventKind::Context(
            openclank_core::frontend::ContextUse {
                tokens,
                window: 100,
            },
        )));
    }
    status.branch = Some(branch.to_owned());
    status
}

/// A7's session.
fn a7(mode: PermissionMode, auto: AutoRuns) -> Status {
    session(mode, auto, "0.0412", Some(12), "feat/background-agents")
}

/// The line at each of `widths`, idle, then 2m 14s into a turn.
fn narrowing(status: &mut Status, widths: &[u16]) -> Vec<String> {
    let idle = Instant::now();
    let mut lines: Vec<String> = widths
        .iter()
        .map(|&width| status.line(width, false, idle).to_string())
        .collect();
    status.apply(&turn_started());
    let now = status.since.unwrap() + Duration::from_secs(134);
    lines.extend(
        widths
            .iter()
            .map(|&width| status.line(width, false, now).to_string()),
    );
    lines
}

#[test]
fn the_line_narrows_by_importance_and_working_leaves_before_esc_to_stop_a_warning_or_the_time() {
    let widths = [120, 80, 50, 42, 30, 24];
    let mut ask = a7(PermissionMode::Ask, AutoRuns::Sandboxed);
    assert_eq!(
        narrowing(&mut ask, &widths),
        [
            "○ ask · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents · ? for help",
            "○ ask · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents",
            "○ ask · Haiku 5.5 · $0.0412 · 12% of context",
            "○ ask · $0.0412 · 12% of context",
            "○ ask · Haiku 5.5 · $0.0412",
            "○ ask · $0.0412",
            "● working 2m 14s · esc to stop · ask · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents",
            "● working 2m 14s · esc to stop · ask · Haiku 5.5 · $0.0412 · 12% of context",
            "● working 2m 14s · esc to stop · ask · $0.0412",
            "● 2m 14s · esc to stop · ask · $0.0412",
            "● 2m 14s · ask · $0.0412",
            "● 2m 14s · ask · $0.0412",
        ]
    );
    let mut allow = a7(PermissionMode::Allow, AutoRuns::Sandboxed);
    assert_eq!(
        narrowing(&mut allow, &widths)[6..],
        [
            "● working 2m 14s · esc to stop · allow · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents",
            "● working 2m 14s · esc to stop · allow · Haiku 5.5 · $0.0412 · 12% of context",
            "● working 2m 14s · esc to stop · allow · $0.0412",
            "● 2m 14s · esc to stop · allow · $0.0412",
            "● 2m 14s · allow · $0.0412",
            "● allow · $0.0412",
        ]
    );
    let mut unsandboxed = a7(PermissionMode::Auto, AutoRuns::Unsandboxed);
    assert_eq!(
        narrowing(&mut unsandboxed, &widths)[6..],
        [
            "● working 2m 14s · esc to stop · auto (no sandbox) · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents",
            "● working 2m 14s · esc to stop · auto (no sandbox) · $0.0412 · 12% of context",
            "● working 2m 14s · auto (no sandbox) · $0.0412",
            "● 2m 14s · auto (no sandbox) · $0.0412",
            "● no sandbox · $0.0412",
            "● no sandbox · $0.0412",
        ]
    );
    let mut network = a7(PermissionMode::Auto, AutoRuns::SandboxedWithNetwork);
    assert_eq!(
        narrowing(&mut network, &widths)[6..],
        [
            "● working 2m 14s · esc to stop · auto (network) · Haiku 5.5 · $0.0412 · 12% of context · feat/background-agents",
            "● working 2m 14s · esc to stop · auto (network) · $0.0412 · 12% of context",
            "● 2m 14s · esc to stop · auto (network) · $0.0412",
            "● 2m 14s · auto (network) · $0.0412",
            "● 2m 14s · network · $0.0412",
            "● network · $0.0412",
        ]
    );
}

#[test]
fn needs_you_on_the_status_line_is_yellow() {
    let asking = session(
        PermissionMode::Ask,
        AutoRuns::Sandboxed,
        "0.27",
        Some(41),
        "feat/json-status",
    );
    let line = asking.line(80, true, Instant::now());
    let yellow: Vec<_> = line
        .spans
        .iter()
        .filter(|span| span.style.fg == Some(Color::Yellow))
        .map(|span| span.content.as_ref())
        .collect();
    assert_eq!(yellow, ["●", "needs you"]);
}

/// The status lines of A1, A2, A3, A4 and A6 at `width`, A2's 2m 14s
/// into its turn; A5's needs the interface's count of what needs you.
fn screens(width: u16) -> Vec<String> {
    let start = session(PermissionMode::Ask, AutoRuns::Sandboxed, "0", None, "main");
    let mut working = session(
        PermissionMode::Allow,
        AutoRuns::Sandboxed,
        "0.19",
        Some(27),
        "feat/json-status",
    );
    working.apply(&turn_started());
    let at = working.since.unwrap() + Duration::from_secs(134);
    let asking = session(
        PermissionMode::Ask,
        AutoRuns::Sandboxed,
        "0.27",
        Some(41),
        "feat/json-status",
    );
    let done = session(
        PermissionMode::Allow,
        AutoRuns::Sandboxed,
        "0.31",
        Some(46),
        "feat/json-status",
    );
    let menu = session(
        PermissionMode::Ask,
        AutoRuns::Sandboxed,
        "0.31",
        Some(46),
        "feat/json-status",
    );
    let now = Instant::now();
    [
        start.line(width, false, now),
        working.line(width, false, at),
        asking.line(width, true, now),
        done.line(width, false, now),
        menu.line(width, false, now),
    ]
    .iter()
    .map(ToString::to_string)
    .collect()
}

#[test]
fn every_screens_status_line_at_80_and_120_columns() {
    assert_eq!(
        screens(80),
        [
            "○ ask · Haiku 5.5 · $0 · main · ? for help",
            "● working 2m 14s · esc to stop · allow · Haiku 5.5 · $0.19 · 27% of context",
            "● needs you · ask · Haiku 5.5 · $0.27 · 41% of context · feat/json-status",
            "○ allow · Haiku 5.5 · $0.31 · 46% of context · feat/json-status · ? for help",
            "○ ask · Haiku 5.5 · $0.31 · 46% of context · feat/json-status · ? for help",
        ]
    );
    assert_eq!(
        screens(120),
        [
            "○ ask · Haiku 5.5 · $0 · main · ? for help",
            "● working 2m 14s · esc to stop · allow · Haiku 5.5 · $0.19 · 27% of context · feat/json-status",
            "● needs you · ask · Haiku 5.5 · $0.27 · 41% of context · feat/json-status",
            "○ allow · Haiku 5.5 · $0.31 · 46% of context · feat/json-status · ? for help",
            "○ ask · Haiku 5.5 · $0.31 · 46% of context · feat/json-status · ? for help",
        ]
    );
}

#[test]
fn every_screens_status_line_without_utf_8() {
    crate::mark::use_plain_forms();
    assert_eq!(
        screens(80),
        [
            "o ask | Haiku 5.5 | $0 | main | ? for help",
            "* working 2m 14s | esc to stop | allow | Haiku 5.5 | $0.19 | 27% of context",
            "* needs you | ask | Haiku 5.5 | $0.27 | 41% of context | feat/json-status",
            "o allow | Haiku 5.5 | $0.31 | 46% of context | feat/json-status | ? for help",
            "o ask | Haiku 5.5 | $0.31 | 46% of context | feat/json-status | ? for help",
        ]
    );
    assert_eq!(
        screens(120)[1],
        "* working 2m 14s | esc to stop | allow | Haiku 5.5 | $0.19 | 27% of context | feat/json-status"
    );
}

#[test]
fn a_running_time_shows_its_smaller_unit_in_two_digits() {
    let times = [48, 62, 250, 3900].map(|seconds| super::elapsed(Duration::from_secs(seconds)));
    assert_eq!(times, ["48s", "1m 02s", "4m 10s", "1h 05m"]);
}

#[test]
fn a_model_the_catalog_does_not_know_shows_its_id_after_the_endpoint() {
    let mut status = Status::default();
    status.apply(&record(header("vendor/model")));
    assert_eq!(
        status.line(120, false, Instant::now()).to_string(),
        "○ vendor/model · $0 · ? for help"
    );
    status.names = Some(Box::new(|_| None));
    assert_eq!(
        status.line(120, false, Instant::now()).to_string(),
        "○ vendor/model · $0 · ? for help"
    );
}

#[test]
fn the_line_narrows_the_same_in_its_plain_forms() {
    crate::mark::use_plain_forms();
    let widths = [120, 30];
    let mut ask = a7(PermissionMode::Ask, AutoRuns::Sandboxed);
    assert_eq!(
        narrowing(&mut ask, &widths)[..2],
        [
            "o ask | Haiku 5.5 | $0.0412 | 12% of context | feat/background-agents | ? for help",
            "o ask | Haiku 5.5 | $0.0412",
        ]
    );
    let mut unsandboxed = a7(PermissionMode::Auto, AutoRuns::Unsandboxed);
    assert_eq!(
        narrowing(&mut unsandboxed, &widths)[2..],
        [
            "* working 2m 14s | esc to stop | auto (no sandbox) | Haiku 5.5 | $0.0412 | 12% of context | feat/background-agents",
            "* no sandbox | $0.0412",
        ]
    );
}

/// A turn on `vendor/model` waiting `delay` to be sent the second time
/// after `cause`.
fn waiting(delay: Duration, cause: ProviderError) -> Status {
    let mut status = Status::default();
    status.apply(&record(header("vendor/model")));
    status.apply(&turn_started());
    status.apply(&event(EventKind::Retrying(Retry {
        delay,
        attempt: 2,
        cause,
    })));
    status
}

fn busy() -> ProviderError {
    ProviderError::Status {
        code: 429,
        retry_after: None,
        body_excerpt: "slow down".to_owned(),
        usage: UsageSeen::default(),
    }
}

fn unreachable() -> ProviderError {
    ProviderError::Unreachable {
        address: "127.0.0.1:9".to_owned(),
        cause: "connection refused".to_owned(),
    }
}

#[test]
fn the_wait_before_a_retry_shows_its_cause_time_left_and_attempt_until_the_next_starts() {
    let mut status = waiting(Duration::from_secs(133), busy());
    let line = status.line(120, false, Instant::now()).to_string();
    assert!(
        line.starts_with(
            "● 0s · busy (429) · trying again in 2m 13s · attempt 2 of 3 · esc to stop · "
        ),
        "{line}"
    );
    status.apply(&record(RecordBody::RequestStarted(
        openclank_core::record::RequestStarted {
            op: Seq(1),
            attempt: 2,
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
        },
    )));
    let line = shown(&status);
    assert!(
        !line.contains("busy") && !line.contains("attempt"),
        "{line}"
    );
}

#[test]
fn only_a_connection_that_never_opened_says_to_check_the_network() {
    let status = waiting(Duration::from_secs(2), unreachable());
    let line = status.line(120, false, Instant::now()).to_string();
    assert!(
        line.starts_with(
            "● 0s · couldn't connect · check your network · trying again in 2s · attempt 2 of 3 · "
        ),
        "{line}"
    );
    let silent = ProviderError::Transport {
        reason: "no response in time".to_owned(),
        usage: UsageSeen::default(),
    };
    for (cause, brief) in [(busy(), "busy (429)"), (silent, "no response in time")] {
        let status = waiting(Duration::from_secs(2), cause);
        let line = status.line(200, false, Instant::now()).to_string();
        assert!(line.contains(brief), "{line}");
        assert!(!line.contains("network"), "{line}");
    }
}

#[test]
fn a_narrow_line_keeps_the_cause_of_a_wait_then_its_time_then_the_attempt() {
    let status = waiting(Duration::from_secs(2), busy());
    let lines = [80, 50, 30, 8].map(|width| {
        let line = status.line(width, false, Instant::now());
        assert!(line.width() <= usize::from(width), "{line}");
        line.to_string()
    });
    assert_eq!(
        lines,
        [
            "● 0s · busy (429) · trying again in 2s · attempt 2 of 3 · esc to stop · $0",
            "● 0s · busy (429) · trying again in 2s · $0",
            "● 0s · busy (429) · $0",
            "● $0",
        ]
    );
    let status = waiting(Duration::from_secs(2), unreachable());
    assert_eq!(
        status.line(80, false, Instant::now()).to_string(),
        "● 0s · couldn't connect · trying again in 2s · attempt 2 of 3 · esc to stop · $0"
    );
}

#[test]
fn a_line_whose_retry_waits_leaves_working_out_until_the_next_attempt_starts() {
    let mut status = waiting(Duration::from_secs(2), busy());
    for width in [80, 50] {
        let line = status.line(width, false, Instant::now()).to_string();
        assert!(!line.contains("working"), "{line}");
    }
    status.apply(&record(RecordBody::RequestStarted(
        openclank_core::record::RequestStarted {
            op: Seq(1),
            attempt: 2,
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
        },
    )));
    assert!(shown(&status).starts_with("● working 0s · "));
}

#[test]
fn an_80_column_line_keeps_the_attempt_for_every_status_retried() {
    for code in [408, 429, 500, 502, 503, 504, 529] {
        let mut status = waiting(
            Duration::from_secs(20),
            ProviderError::Status {
                code,
                retry_after: None,
                body_excerpt: String::new(),
                usage: UsageSeen::default(),
            },
        );
        status.mode = Some(PermissionMode::Allow.into());
        status.spent.usd = "0.0412".parse().unwrap();
        let line = status.line(80, false, Instant::now()).to_string();
        assert!(line.contains(&format!("({code})")), "{line}");
        assert!(
            line.contains(" · trying again in 20s · attempt 2 of 3 · "),
            "{line}"
        );
    }
}

#[test]
fn the_sessions_effort_shows_beside_its_model() {
    let mut status = Status::default();
    let RecordBody::Header(mut started) = header("vendor/model") else {
        unreachable!()
    };
    started.model.effort = Some(openclank_core::record::Effort::High);
    status.apply(&record(RecordBody::Header(started)));
    assert_eq!(shown(&status), "○ vendor/model · high · $0 · ? for help");
    status.apply(&record(crate::testing::switched("vendor/other")));
    assert_eq!(shown(&status), "○ vendor/other · $0 · ? for help");
}

#[test]
fn a_judges_request_after_a_turn_ends_with_its_verdict_or_its_stop() {
    use openclank_core::record::{Goal, GoalStop, RequestStarted, Verdict};
    let judged = |status: &mut Status| {
        status.record(&RecordBody::RequestStarted(RequestStarted {
            op: Seq(9),
            attempt: 1,
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
        }));
        assert!(status.working(), "the judge is asked");
    };
    let mut status = Status::default();
    judged(&mut status);
    status.record(&RecordBody::Goal(Goal::Verdict {
        op: Seq(9),
        verdict: Verdict::Met,
        reason: "done".to_owned(),
    }));
    assert!(!status.working());
    judged(&mut status);
    status.record(&RecordBody::Goal(Goal::Stopped {
        why: GoalStop::Unclear,
    }));
    assert!(!status.working());
}

#[test]
fn needs_you_outranks_the_branch_and_every_part_that_may_be_left_out() {
    let asking = session(
        PermissionMode::Ask,
        AutoRuns::Sandboxed,
        "0.000548525",
        Some(1),
        "main",
    );
    let text = |width| asking.line(width, true, Instant::now()).to_string();

    assert!(text(60).starts_with("● needs you · ask"), "{}", text(60));
    // Too narrow for "needs you", nothing that may be left out shows
    // in its place.
    assert!(!text(30).contains("main"), "{}", text(30));
    assert!(!text(30).contains("context"), "{}", text(30));
}
