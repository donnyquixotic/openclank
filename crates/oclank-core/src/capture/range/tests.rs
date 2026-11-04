use super::*;
use crate::redact::{MARKERS, Redactor};
use std::sync::Arc;

fn with_keys(values: &[&str]) -> CaptureContext {
    let mut redactor = Redactor::new();
    for value in values {
        redactor.add_known_spelling(value).unwrap();
    }
    CaptureContext::new(Arc::new(redactor))
}

fn collect(
    context: &CaptureContext,
    mut input: &str,
    range: LineRange,
    chunk: usize,
) -> ScreenedRange {
    let mut collector = context.range_collector(range);
    while !input.is_empty() {
        let cut = input.ceil_char_boundary(input.len().min(chunk));
        collector.push(&input[..cut]);
        input = &input[cut..];
    }
    collector.finish().unwrap()
}

#[test]
fn line_range_bounds_do_not_wrap() {
    for (from, to) in [(0, 1), (2, 1), (1, MAX_OUTPUT_LINES + 1)] {
        assert!(LineRange::new(from, to).is_err());
    }
    assert_eq!(
        LineRange::new(1, MAX_OUTPUT_LINES).unwrap().to_line(),
        MAX_OUTPUT_LINES
    );
    assert_eq!(
        LineRange::new(u64::MAX, u64::MAX).unwrap().from_line(),
        u64::MAX
    );
}

#[test]
fn line_selection_matches_whole_text_across_utf8_splits_and_caps() {
    for whole in ["", "\n", "a\n", "a\n\n", "é\n界\n🦀", "a\rb\nc\r\nend"] {
        for from in [1, 2, 3, 9] {
            let range = LineRange::new(from, from + 2).unwrap();
            let expected: String = whole
                .split_inclusive('\n')
                .enumerate()
                .filter(|(index, _)| range.contains(u64::try_from(*index).unwrap() + 1))
                .map(|(_, line)| line)
                .collect();
            for max in 0..=expected.len() + 1 {
                for split in (0..=whole.len()).filter(|&n| whole.is_char_boundary(n)) {
                    let mut lines = lines::Lines::new(range, max);
                    lines.push(&whole[..split]).unwrap();
                    lines.push(&whole[split..]).unwrap();
                    assert_eq!(lines.text, expected[..expected.floor_char_boundary(max)]);
                    assert_eq!(
                        lines.total(),
                        Some(u64::try_from(whole.split_inclusive('\n').count()).unwrap())
                    );
                    assert_eq!(lines.truncated, expected.len() > max);
                }
            }
        }
    }
}

#[test]
fn current_keys_are_screened_before_selecting_a_range() {
    let context = with_keys(&["head-secret\nsecret-tail"]);
    let input = "safe\nhead-secret\nsecret-tail\nlast";
    let whole = context.redactor().screen(input);
    let expected = whole.split_inclusive('\n').nth(1).unwrap();
    for chunk in [1, 7, input.len()] {
        let result = collect(&context, input, LineRange::new(2, 2).unwrap(), chunk);
        assert_eq!(result.text(), expected);
        assert_eq!(result.info().total_lines, 3);
        assert!(!result.text().contains("secret-tail"));
    }
}

#[test]
fn residual_known_values_withhold_the_whole_view_before_line_selection() {
    let residual = format!("{}\nresidual-secret", MARKERS[0]);
    let context = with_keys(&["secretxx", &residual]);
    for padding in [0, 10_000, 65_527] {
        let input = format!(
            "{}secretxx\nresidual-secret\n{}",
            "x".repeat(padding),
            "z".repeat(5000)
        );
        assert_eq!(context.redactor().screen(&input), WITHHELD_MESSAGE);
        for chunk in [7, 65_536, input.len()] {
            let result = collect(&context, &input, LineRange::new(2, 2).unwrap(), chunk);
            assert_eq!(result.text(), "");
            assert_eq!(result.info().total_lines, 1);
            assert!(result.info().view_withheld);
        }
    }
    let suffix = format!(
        "\n{}",
        "b".repeat(crate::redact::MAX_KNOWN_VALUE_BYTES - MARKERS[0].len() - 1)
    );
    let residual = format!("{}{suffix}", MARKERS[0]);
    let context = with_keys(&["secretxx", &residual]);
    let padding = 65_536 - 8 - (crate::redact::MAX_KNOWN_VALUE_BYTES - 1 - MARKERS[0].len());
    let input = format!("{}secretxx{suffix}\nend", "x".repeat(padding));
    let result = collect(&context, &input, LineRange::new(2, 2).unwrap(), 65_536);
    assert_eq!(result.text(), "");
    assert!(result.info().view_withheld);
}

#[test]
fn canonical_pending_limit_retracts_earlier_selected_text() {
    let first = "a".repeat(4093);
    let second = "a".repeat(4091);
    let context = with_keys(&[&first, &second]);
    let released = format!("{}!", "a".repeat(3 * 65_536 - 1));
    for chunk in [1, released.len()] {
        let result = collect(&context, &released, LineRange::new(1, 1).unwrap(), chunk);
        assert_eq!(result.text(), context.redactor().screen(&released));
        assert!(!result.info().view_withheld);
    }
    let input = format!("safe released prefix\n{}", "a".repeat(3 * 65_536));
    for chunk in [1, 65_535, 65_536, 65_537, input.len()] {
        let result = collect(&context, &input, LineRange::new(1, 2).unwrap(), chunk);
        assert_eq!(result.text(), WITHHELD_MESSAGE);
        assert_eq!(result.info().total_lines, 1);
        assert!(result.info().view_withheld);
    }
}

#[test]
fn byte_cut_keeps_a_prefix_while_counting_the_whole_view() {
    let context = with_keys(&[]);
    let input = format!("{}🦀\nlast", "x".repeat(MAX_OUTPUT_TEXT_BYTES - 1));
    for chunk in [1, 65_535, input.len()] {
        let result = collect(&context, &input, LineRange::new(1, 2).unwrap(), chunk);
        assert_eq!(result.text(), "x".repeat(MAX_OUTPUT_TEXT_BYTES - 1));
        assert_eq!(result.info().total_lines, 2);
        assert_eq!(result.info().selected_to, Some(1));
        assert!(result.info().truncated);
    }
}

#[test]
fn selected_excerpt_is_screened_whole_without_an_unsafe_second_cut() {
    let context = with_keys(&[]);
    let prefix = "password = \"abcdefghijklmnop";
    let pad = MAX_OUTPUT_TEXT_BYTES - prefix.len() - 1;
    let input = format!("{}\n{prefix} public explanation\"", "x".repeat(pad));
    assert_eq!(context.redactor().redact(&input), input);
    let result = collect(&context, &input, LineRange::new(1, 2).unwrap(), input.len());
    assert_eq!(result.text(), WITHHELD_MESSAGE);
    assert!(result.info().sample_withheld);
    assert!(!result.info().view_withheld);
    assert!(result.info().truncated);
}

#[test]
fn debug_surfaces_retain_only_metadata() {
    let context = with_keys(&[]);
    let mut collector = context.range_collector(LineRange::new(1, 1).unwrap());
    collector.push("private-output-value");
    assert!(!format!("{collector:?}").contains("private-output-value"));
    let result = collector.finish().unwrap();
    assert!(!format!("{result:?}").contains("private-output-value"));
}
