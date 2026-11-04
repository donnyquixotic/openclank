//! Stored fields back into message content, with the typed projection of a
//! payload that cannot be read.

use std::collections::BTreeSet;

use super::Payloads;
use crate::provider::ContentBlock;
use crate::record::{
    Attachment, AttachmentBody, InputImage, JsonObject, PayloadRef, Spill, StoredBlock,
};

fn note_missing(reference: &PayloadRef, missing: &mut BTreeSet<String>) -> String {
    let key = reference.payload.as_str().to_owned();
    missing.insert(key.clone());
    key
}

fn text_of(
    reference: &PayloadRef,
    payloads: &Payloads<'_>,
    missing: &mut BTreeSet<String>,
) -> String {
    payloads
        .read(reference)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| format!("[payload missing: {}]", note_missing(reference, missing)))
}

/// A presentation field, with a marker where its payload was.
pub(super) fn user_text(
    field: &Spill<String>,
    payloads: &Payloads<'_>,
    missing: &mut BTreeSet<String>,
) -> String {
    match field {
        Spill::Inline(text) => text.clone(),
        Spill::Spilled(reference) => text_of(reference, payloads, missing),
    }
}

pub(super) fn attachment_text(
    attachment: &Attachment,
    payloads: &Payloads<'_>,
    missing: &mut BTreeSet<String>,
) -> ContentBlock {
    let content = match &attachment.body {
        AttachmentBody::Content(content) => content.clone(),
        AttachmentBody::Payload(reference) => text_of(reference, payloads, missing),
    };
    ContentBlock::Text {
        text: format!("[attached {}]\n{content}", attachment.path),
    }
}

fn missing_image(reference: &PayloadRef, missing: &mut BTreeSet<String>) -> ContentBlock {
    ContentBlock::Text {
        text: format!("[image missing: {}]", note_missing(reference, missing)),
    }
}

pub(super) fn image_block(
    image: &InputImage,
    payloads: &Payloads<'_>,
    missing: &mut BTreeSet<String>,
) -> ContentBlock {
    if payloads.read(&image.payload).is_none() {
        return missing_image(&image.payload, missing);
    }
    ContentBlock::Image {
        media_type: image.media_type.clone(),
        payload: image.payload.clone(),
        hash: image.hash.clone(),
        bytes: image.payload.bytes,
    }
}

/// A call's arguments. A missing payload projects to an empty object, never
/// to a string where an object is required, and marks the call so that its
/// result says so.
fn tool_args(
    id: &str,
    args: &Spill<JsonObject>,
    payloads: &Payloads<'_>,
    unavailable: &mut BTreeSet<String>,
    missing: &mut BTreeSet<String>,
) -> JsonObject {
    let reference = match args {
        Spill::Inline(args) => return args.clone(),
        Spill::Spilled(reference) => reference,
    };
    let parsed = payloads
        .read(reference)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    parsed.unwrap_or_else(|| {
        note_missing(reference, missing);
        unavailable.insert(id.to_owned());
        JsonObject::new()
    })
}

/// A stored block as content. Among calls that share an id only the first
/// keeps its place, because a request may carry one result per id.
pub(super) fn stored_block(
    block: &StoredBlock,
    payloads: &Payloads<'_>,
    tool_uses: &mut BTreeSet<String>,
    unavailable: &mut BTreeSet<String>,
    missing: &mut BTreeSet<String>,
) -> Option<ContentBlock> {
    Some(match block {
        StoredBlock::Text { text } => ContentBlock::Text {
            text: user_text(text, payloads, missing),
        },
        StoredBlock::ReasoningSummary { text } => ContentBlock::ReasoningSummary {
            text: user_text(text, payloads, missing),
        },
        StoredBlock::ToolResult {
            tool_use_id,
            text,
            is_error,
        } => ContentBlock::ToolResult {
            tool_use_id: tool_use_id.clone(),
            text: user_text(text, payloads, missing),
            is_error: *is_error,
        },
        StoredBlock::Image {
            media_type,
            payload,
            hash,
            bytes,
        } => {
            if payloads.read(payload).is_none() {
                return Some(missing_image(payload, missing));
            }
            ContentBlock::Image {
                media_type: media_type.clone(),
                payload: payload.clone(),
                hash: hash.clone(),
                bytes: *bytes,
            }
        }
        StoredBlock::ToolUse {
            id,
            name,
            disposition,
            args,
            display,
        } => {
            if !tool_uses.insert(id.clone()) {
                return None;
            }
            ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                disposition: *disposition,
                args: tool_args(id, args, payloads, unavailable, missing),
                display: display.clone(),
            }
        }
        StoredBlock::Opaque { protocol, payload } => match payload {
            Spill::Inline(value) => ContentBlock::Opaque {
                protocol: *protocol,
                payload: value.clone(),
            },
            Spill::Spilled(reference) => {
                let parsed = payloads
                    .read(reference)
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                // A marker cannot stand in for verbatim state, so the block
                // goes and a note says so.
                parsed.map_or_else(
                    || ContentBlock::Text {
                        text: format!(
                            "[provider state missing: {}]",
                            note_missing(reference, missing)
                        ),
                    },
                    |payload| ContentBlock::Opaque {
                        protocol: *protocol,
                        payload,
                    },
                )
            }
        },
    })
}

/// Capture availability is a replay notice, independent of execution status.
pub(super) fn capture_notices(
    outcome: &crate::record::ToolOutcome,
    payloads: &Payloads<'_>,
    missing: &mut BTreeSet<String>,
) -> String {
    let mut notices = String::new();
    if let Some(capture) = outcome.capture {
        for (name, stream) in [("stdout", capture.stdout), ("stderr", capture.stderr)] {
            let key = format!("{}-{name}", outcome.op.0);
            let available = crate::record::PayloadKey::try_from(key.clone())
                .is_ok_and(|key| payloads.capture_available(&key, stream));
            if !available {
                if stream.bytes_retained > 0 {
                    missing.insert(key.clone());
                }
                notices.push_str("\n[output no longer retained: ");
                notices.push_str(&key);
                notices.push(']');
            }
        }
    }
    notices
}
