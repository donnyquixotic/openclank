use super::*;

fn money(text: &str) -> Money {
    text.parse().unwrap()
}

fn counts(input: Option<u64>, output: Option<u64>) -> PendingUsage {
    PendingUsage {
        input,
        output,
        cache_read: None,
        cache_write: None,
    }
}

#[test]
fn the_latest_counts_are_the_usage_and_an_absent_count_is_zero() {
    let seen = UsageSeen(Some(counts(Some(100), None)));
    assert_eq!(
        seen.usage(),
        Usage {
            input: 100,
            output: 0,
            cache_read: 0,
            cache_write: 0,
        }
    );
    assert_eq!(UsageSeen::default().usage(), Usage::default());
}

fn prices() -> Prices {
    Prices {
        input: money("3"),
        output: money("15"),
        cache_read: Some(money("0.3")),
        cache_write: None,
        tiers: Vec::new(),
    }
}

#[test]
fn a_cost_is_exact_per_term_and_rounded_once_half_up() {
    let usage = Usage {
        input: 1_000,
        output: 200,
        cache_read: 10_000,
        cache_write: 500,
    };
    // 0.003 + 0.003 + 0.003 + 0.0015, a missing cache-write price taken as
    // the input price.
    assert_eq!(prices().cost(&usage), Some(money("0.0105")));
    let one_token = Usage {
        input: 1,
        ..Usage::default()
    };
    let odd = Prices {
        input: money("0.0000005"),
        ..prices()
    };
    // 5e-13 per token rounds to zero at nine digits; 5e-10 rounds up.
    assert_eq!(odd.cost(&one_token), Some(Money::ZERO));
    let half = Prices {
        input: money("0.0005"),
        ..prices()
    };
    assert_eq!(half.cost(&one_token), Some(money("0.000000001")));
}

#[test]
fn a_cost_beyond_the_range_of_money_is_none() {
    let usage = Usage {
        input: u64::MAX,
        output: u64::MAX,
        cache_read: u64::MAX,
        cache_write: u64::MAX,
    };
    let dear = Prices {
        input: money("999999999999999"),
        output: money("999999999999999"),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    };
    assert_eq!(dear.cost(&usage), None);
}

#[test]
fn rounding_happens_once_on_the_sum_never_per_term() {
    let usage = Usage {
        input: 1,
        output: 1,
        ..Usage::default()
    };
    let tiny = Prices {
        input: money("0.0004"),
        output: money("0.0004"),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    };
    // Each term is 4e-10 and would round to zero alone; their sum rounds up.
    assert_eq!(tiny.cost(&usage), Some(money("0.000000001")));
}

#[test]
fn a_large_price_beside_a_tiny_term_keeps_every_digit_until_the_final_rounding() {
    let usage = Usage {
        input: 1_000_000,
        output: 1,
        ..Usage::default()
    };
    let prices = Prices {
        input: money("100000000000000000"),
        output: money("0.0004999"),
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    };
    // Exactly 100000000000000000.0000000004999, which rounds down.
    assert_eq!(prices.cost(&usage), Some(money("100000000000000000")));
}

#[test]
fn a_negative_price_costs_nothing_computable() {
    let negative = Prices {
        input: money("-1"),
        ..prices()
    };
    let usage = Usage {
        input: 1,
        ..Usage::default()
    };
    assert_eq!(negative.cost(&usage), None);
}

#[test]
fn a_sum_too_large_for_money_is_none() {
    // 10^9 tokens at 10^17 dollars per million is 10^20 dollars: the exact
    // sum fits the integer arithmetic but no amount of money.
    let prices = Prices {
        input: money("100000000000000000"),
        output: Money::ZERO,
        cache_read: None,
        cache_write: None,
        tiers: Vec::new(),
    };
    let usage = Usage {
        input: 1_000_000_000,
        ..Usage::default()
    };
    assert_eq!(prices.cost(&usage), None);
}

#[test]
fn a_request_over_a_tiers_size_is_priced_at_that_tier_throughout() {
    let tier = |above: u64, input: &str| Tier {
        above,
        prices: Prices {
            input: money(input),
            output: money(input),
            cache_read: None,
            cache_write: None,
            tiers: Vec::new(),
        },
    };
    // Listed out of order, as nothing promises they arrive sorted.
    let prices = Prices {
        tiers: vec![tier(256_000, "3"), tier(32_000, "2")],
        input: money("1"),
        output: money("1"),
        cache_read: None,
        cache_write: None,
    };
    let cost = |input: u64, cache_read: u64| {
        let usage = Usage {
            input,
            output: 1_000_000 - input - cache_read,
            cache_read,
            cache_write: 0,
        };
        prices.cost(&usage).unwrap()
    };
    // A million tokens in all, at one price per million.
    assert_eq!(cost(32_000, 0), money("1"), "at the size, not over it");
    assert_eq!(cost(32_001, 0), money("2"));
    assert_eq!(cost(1, 32_000), money("2"), "cached tokens count");
    assert_eq!(cost(256_000, 0), money("2"));
    assert_eq!(cost(256_001, 0), money("3"));
}
