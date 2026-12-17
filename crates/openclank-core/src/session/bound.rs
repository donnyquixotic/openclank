//! What a request carries of the conversation for its model: each tool
//! result within about a quarter of the model's context window, so one
//! result cannot crowd out the rest, and no image for a model that takes
//! none. The records keep everything; a request built for another model is
//! shaped for that model.

use serde::Serialize;

use crate::provider::{ContentBlock, Message, SystemBlock, ToolSpec};

/// The bytes a token is taken to hold: few, so the bound errs small.
const BYTES_PER_TOKEN: usize = 3;

/// The tokens an image is taken to hold: more than Claude's largest,
/// 4,784.
const IMAGE_TOKENS: u64 = 5_000;

/// The most bytes a tool result keeps for a model with a window of
/// `max_context` tokens: a quarter of it.
fn result_bound(max_context: u32) -> usize {
    let tokens = usize::try_from(max_context).unwrap_or(usize::MAX) / 4;
    tokens.saturating_mul(BYTES_PER_TOKEN)
}

/// About how many tokens `messages` take in a request to a model with a
/// window of `max_context` tokens: text, and a call's arguments and
/// provider state as JSON, at [`BYTES_PER_TOKEN`], each tool result within
/// the bound [`bound_results`] cuts it to, and each image at
/// [`IMAGE_TOKENS`]. A reasoning summary is never sent, so it counts none.
pub(super) fn tokens(messages: &[Message], max_context: u32) -> u64 {
    let bound = result_bound(max_context);
    let of_bytes = |len: usize| u64::try_from(len / BYTES_PER_TOKEN).unwrap_or(u64::MAX);
    messages
        .iter()
        .flat_map(|message| &message.content)
        .map(|block| match block {
            ContentBlock::Text { text } => of_bytes(text.len()),
            ContentBlock::ToolResult { text, .. } => of_bytes(text.len().min(bound)),
            ContentBlock::Image { .. } => IMAGE_TOKENS,
            // A stopped reply's finished calls are sent again.
            ContentBlock::ToolUse { args, .. } => of_bytes(json_len(args)),
            ContentBlock::Opaque { payload, .. } => of_bytes(json_len(payload)),
            ContentBlock::ReasoningSummary { .. } => 0,
        })
        .fold(0, u64::saturating_add)
}

/// About how many tokens the system prompt `system` and the tool
/// definitions `tools` take in a request, at [`BYTES_PER_TOKEN`].
pub(super) fn prefix_tokens(system: &[SystemBlock], tools: &[ToolSpec]) -> u64 {
    let system = system.iter().map(|block| block.text.len());
    let tools = tools
        .iter()
        .map(|tool| tool.name.len() + tool.description.len() + json_len(&tool.parameters));
    let bytes = system.chain(tools).fold(0, usize::saturating_add);
    u64::try_from(bytes / BYTES_PER_TOKEN).unwrap_or(u64::MAX)
}

/// How many bytes `value` takes as JSON.
fn json_len(value: &impl Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

/// Cuts the middle out of each tool result in `messages` longer than a
/// quarter of `max_context` tokens, with a note saying how much.
pub(super) fn bound_results(messages: &mut [Message], max_context: u32) {
    let bound = result_bound(max_context);
    for block in messages.iter_mut().flat_map(|message| &mut message.content) {
        if let ContentBlock::ToolResult { text, .. } = block
            && text.len() > bound
        {
            *text = cut(text, bound);
        }
    }
}

/// Cuts the tool results in `messages` further, the largest first and the
/// oldest of equal ones first, each with the usual note, until `messages`
/// take at most `room` tokens in a request to a model with a window of
/// `max_context` tokens, or every result is down to its note.
pub(super) fn fit_results(messages: &mut [Message], max_context: u32, room: u64) {
    bound_results(messages, max_context);
    let bound = result_bound(max_context);
    // As `tokens` counts one result.
    let counted =
        |text: &str| u64::try_from(text.len().min(bound) / BYTES_PER_TOKEN).unwrap_or(u64::MAX);
    let mut excess = tokens(messages, max_context).saturating_sub(room);
    let mut results: Vec<&mut String> = messages
        .iter_mut()
        .flat_map(|message| &mut message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    // Stable, so equal results keep their order, oldest first.
    results.sort_by_key(|text| std::cmp::Reverse(text.len()));
    for text in results {
        if excess == 0 {
            break;
        }
        let had = counted(text);
        let keep = usize::try_from(had.saturating_sub(excess))
            .unwrap_or(usize::MAX)
            .saturating_mul(BYTES_PER_TOKEN);
        let shorter = cut(text, keep);
        let saved = had.saturating_sub(counted(&shorter));
        if saved > 0 {
            excess = excess.saturating_sub(saved);
            *text = shorter;
        }
    }
}

/// What a model that takes no images reads where an image was attached.
const IMAGE_LEFT_OUT: &str = "[The user attached an image here; this model takes no images.]";

/// Replaces each image in `messages` with [`IMAGE_LEFT_OUT`].
pub(super) fn leave_out_images(messages: &mut [Message]) {
    for block in messages.iter_mut().flat_map(|message| &mut message.content) {
        if matches!(block, ContentBlock::Image { .. }) {
            *block = ContentBlock::Text {
                text: IMAGE_LEFT_OUT.to_owned(),
            };
        }
    }
}

/// `text` within `bound` bytes: its start and its end, with a note between
/// them in place of the middle.
fn cut(text: &str, bound: usize) -> String {
    let note = |cut: usize| {
        format!(
            "\n[{cut} of {} bytes cut here to fit the model's context window.]\n",
            text.len()
        )
    };
    // The note's own length depends on the count, so the widest is assumed.
    let keep = bound.saturating_sub(note(text.len()).len());
    let head = text.floor_char_boundary(keep / 2);
    let tail = text.ceil_char_boundary(text.len() - keep / 2);
    format!("{}{}{}", &text[..head], note(tail - head), &text[tail..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ImageKind, MessageRole};

    #[test]
    fn an_image_becomes_a_note_for_a_model_that_takes_none() {
        let mut messages = vec![Message {
            role: MessageRole::User,
            content: vec![
                ContentBlock::Text {
                    text: "look".to_owned(),
                },
                ContentBlock::Image {
                    kind: ImageKind::Png,
                    data: "iVBORw0K".to_owned(),
                },
            ],
        }];
        leave_out_images(&mut messages);
        assert_eq!(
            messages[0].content,
            [
                ContentBlock::Text {
                    text: "look".to_owned()
                },
                ContentBlock::Text {
                    text: IMAGE_LEFT_OUT.to_owned()
                }
            ]
        );
    }

    fn result(text: &str) -> Message {
        Message {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "a".to_owned(),
                text: text.to_owned(),
                is_error: false,
            }],
        }
    }

    fn text(message: &Message) -> &str {
        match &message.content[0] {
            ContentBlock::ToolResult { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_result_past_a_quarter_of_the_window_keeps_its_start_and_end() {
        // 4,000 tokens: a quarter is 1,000 tokens, 3,000 bytes.
        let long = format!(
            "{}{}{}",
            "s".repeat(2000),
            "m".repeat(6000),
            "e".repeat(2000)
        );
        let mut messages = vec![result("short"), result(&long)];
        bound_results(&mut messages, 4_000);
        assert_eq!(text(&messages[0]), "short");
        let cut = text(&messages[1]);
        assert!(cut.len() <= 3_000, "{}", cut.len());
        assert!(cut.starts_with("sss") && cut.ends_with("eee"), "{cut}");
        assert!(!cut.contains("mm"), "the middle goes");
        let note = cut.lines().find(|line| line.starts_with('[')).unwrap();
        let cut_bytes: usize = note[1..].split(' ').next().unwrap().parse().unwrap();
        assert_eq!(cut.len() - note.len() - 2 + cut_bytes, long.len());
    }

    #[test]
    fn a_result_counts_at_most_its_bound_and_an_image_as_5000_tokens() {
        // 4,000 tokens: a result keeps at most 3,000 bytes, 1,000 tokens.
        let mut messages = vec![result(&"r".repeat(9_000)), result(&"r".repeat(300))];
        messages[1].content.extend([
            ContentBlock::Text {
                text: "t".repeat(30),
            },
            ContentBlock::Image {
                kind: ImageKind::Png,
                data: "i".repeat(30_000),
            },
        ]);
        assert_eq!(tokens(&messages, 4_000), 1_000 + 100 + 10 + 5_000);
    }

    #[test]
    fn a_calls_arguments_and_provider_state_count_as_json_and_reasoning_not() {
        let mut args = crate::record::JsonObject::new();
        args.insert("content".to_owned(), "x".repeat(286).into());
        let messages = [Message {
            role: MessageRole::Assistant,
            content: vec![
                // `{"content":"x…"}` is 300 bytes, 100 tokens.
                ContentBlock::ToolUse {
                    id: "a".to_owned(),
                    name: "write".to_owned(),
                    disposition: crate::provider::Disposition::Executable,
                    args,
                    display: None,
                },
                // `"…"` is 60 bytes, 20 tokens.
                ContentBlock::Opaque {
                    protocol: crate::provider::Protocol::AnthropicMessages,
                    payload: "y".repeat(58).into(),
                    endpoint: None,
                },
                ContentBlock::ReasoningSummary {
                    text: "z".repeat(3_000),
                },
            ],
        }];
        assert_eq!(tokens(&messages, 4_000), 100 + 20);
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        let long = "é".repeat(5_000);
        let mut messages = vec![result(&long)];
        bound_results(&mut messages, 4_000);
        let cut = text(&messages[0]);
        assert!(cut.len() <= 3_000);
        assert!(cut.starts_with('é') && cut.ends_with('é'));
    }

    #[test]
    fn the_prefix_counts_the_system_prompt_and_each_tool_as_sent() {
        let system = [SystemBlock {
            text: "x".repeat(3_000),
            cache_boundary: true,
        }];
        let mut parameters = crate::record::JsonObject::new();
        parameters.insert("type".to_owned(), "object".into());
        let tool = ToolSpec {
            name: "read".to_owned(),
            description: "y".repeat(5_985),
            parameters,
        };
        // 3,000 bytes, then 4 + 5,985 + 17 for the tool.
        assert_eq!(prefix_tokens(&system, &[]), 1_000);
        assert_eq!(prefix_tokens(&system, &[tool]), 3_002);
    }

    #[test]
    fn results_are_cut_further_largest_first_then_oldest_until_they_fit() {
        let result = |id: &str, len: usize| Message {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: id.to_owned(),
                text: "x".repeat(len),
                is_error: false,
            }],
        };
        let mut messages = vec![result("a", 3_000), result("b", 9_000), result("c", 9_000)];
        // 7,000 tokens, 2,000 over.
        fit_results(&mut messages, 1_000_000, 5_000);
        let lens: Vec<usize> = messages.iter().map(|message| text(message).len()).collect();
        assert_eq!(lens[0], 3_000, "the smallest stays");
        assert!(lens[1] <= 3_000, "the oldest of the largest is cut");
        assert!(text(&messages[1]).contains("cut here to fit"));
        assert_eq!(lens[2], 9_000, "the next is left once it fits");
        assert!(tokens(&messages, 1_000_000) <= 5_000);
    }

    #[test]
    fn results_cut_across_several_fit_whatever_each_count_rounds() {
        let mut messages: Vec<Message> = (0..10)
            .map(|at| Message {
                role: MessageRole::Tool,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: format!("r{at}"),
                    text: "x".repeat(9_998),
                    is_error: false,
                }],
            })
            .collect();
        fit_results(&mut messages, 30_000, 24_001);
        assert!(tokens(&messages, 30_000) <= 24_001);
    }
}
