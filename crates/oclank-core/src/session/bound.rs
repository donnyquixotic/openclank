//! What a request carries of the conversation for its model: each tool
//! result within about a quarter of the model's context window, so one
//! result cannot crowd out the rest, and no image for a model that takes
//! none. The records keep everything; a request built for another model is
//! shaped for that model.

use crate::provider::{ContentBlock, Message};

/// The bytes a token is taken to hold: few, so the bound errs small.
const BYTES_PER_TOKEN: usize = 3;

/// Cuts the middle out of each tool result in `messages` longer than a
/// quarter of `max_context` tokens, with a note saying how much.
pub(super) fn bound_results(messages: &mut [Message], max_context: u32) {
    let tokens = usize::try_from(max_context).unwrap_or(usize::MAX) / 4;
    let bound = tokens.saturating_mul(BYTES_PER_TOKEN);
    for block in messages.iter_mut().flat_map(|message| &mut message.content) {
        if let ContentBlock::ToolResult { text, .. } = block
            && text.len() > bound
        {
            *text = cut(text, bound);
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
    fn a_cut_never_splits_a_character() {
        let long = "é".repeat(5_000);
        let mut messages = vec![result(&long)];
        bound_results(&mut messages, 4_000);
        let cut = text(&messages[0]);
        assert!(cut.len() <= 3_000);
        assert!(cut.starts_with('é') && cut.ends_with('é'));
    }
}
