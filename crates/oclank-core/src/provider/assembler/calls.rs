//! The tool calls of one completion: started, fed and ended by index, with
//! their dispositions, which once rejected never change.

use std::collections::{BTreeMap, BTreeSet};

use super::super::{ContentBlock, Disposition, InvalidReason, RejectReason};
use serde_json::Value;

use super::{encoded_len, encoded_prefix};
use crate::record::JsonObject;
use crate::redact::Redactor;
use crate::redact::{carries_credential, hides_credential, presentable, screened_cut};

/// The most calls one completion may hold, every occurrence counted.
pub const MAX_CALLS: usize = 32;

/// The most bytes one call's argument text may reach.
pub const MAX_ARGS_BYTES: usize = 256 * 1024;

/// The longest id or name a call may carry, encoded on the line.
pub(crate) const MAX_IDENTITY_BYTES: usize = 256;

/// The longest presentation copy of a rejected call's arguments, encoded on
/// the line.
const MAX_DISPLAY_BYTES: usize = 4 * 1024;

/// One occurrence of a call.
struct Call {
    index: u32,
    /// The id as the provider sent it, compared for duplicates and never
    /// kept past the stream.
    raw_id: String,
    id: String,
    name: String,
    /// What arrived, raw; parsed at the call's end.
    args: String,
    parsed: Option<JsonObject>,
    disposition: Disposition,
}

impl Call {
    fn reject(&mut self, reason: RejectReason) {
        if self.disposition == Disposition::Executable {
            self.disposition = Disposition::NotExecutable(reason);
        }
    }
}

/// Every call of a completion, in the order they started.
#[derive(Default)]
pub(super) struct Calls {
    started: Vec<Call>,
    /// Each index's newest occurrence, which later fragments go to.
    newest: BTreeMap<u32, usize>,
    open: BTreeSet<u32>,
}

impl Calls {
    /// Starts a call and returns its position. Its id and name are screened
    /// first: one that carries a credential, or is too long, is replaced so
    /// that no record ever holds it, and the call is rejected. A call sharing
    /// an index or an id with another rejects every call involved.
    pub(super) fn start(
        &mut self,
        index: u32,
        id: String,
        name: String,
        redactor: &Redactor,
    ) -> Result<usize, InvalidReason> {
        if self.started.len() == MAX_CALLS {
            return Err(InvalidReason::Oversized);
        }
        let screened = if hides_credential(redactor, &id) || hides_credential(redactor, &name) {
            Some(RejectReason::Credential)
        } else if encoded_len(&id) > MAX_IDENTITY_BYTES || encoded_len(&name) > MAX_IDENTITY_BYTES {
            Some(RejectReason::Unparsed)
        } else {
            None
        };
        let duplicate =
            self.newest.contains_key(&index) || self.started.iter().any(|other| other.raw_id == id);
        let mut call = match screened {
            Some(reason) => Call {
                index,
                raw_id: id,
                id: format!("rejected-{index}"),
                name: "rejected".to_owned(),
                args: String::new(),
                parsed: None,
                disposition: Disposition::NotExecutable(reason),
            },
            None => Call {
                index,
                raw_id: id.clone(),
                id,
                name,
                args: String::new(),
                parsed: None,
                disposition: Disposition::Executable,
            },
        };
        if duplicate {
            for other in &mut self.started {
                if other.index == index || other.raw_id == call.raw_id {
                    other.reject(RejectReason::Duplicate);
                }
            }
            call.reject(RejectReason::Duplicate);
        }
        let position = self.started.len();
        self.started.push(call);
        self.newest.insert(index, position);
        self.open.insert(index);
        Ok(position)
    }

    /// Appends a fragment to the newest call at `index`, which must be open.
    pub(super) fn append(&mut self, index: u32, text: &str) -> Result<(), InvalidReason> {
        let call = self.newest_open(index)?;
        if call.args.len() + text.len() > MAX_ARGS_BYTES {
            return Err(InvalidReason::Oversized);
        }
        call.args.push_str(text);
        Ok(())
    }

    /// Ends the call at `index`: arguments that do not parse to a JSON
    /// object, or that carry a credential, reject it.
    pub(super) fn end(&mut self, index: u32, redactor: &Redactor) -> Result<(), InvalidReason> {
        let call = self.newest_open(index)?;
        if call.disposition == Disposition::Executable {
            // Screened before the shape is judged, so a credential takes
            // precedence over arguments that are not an object.
            let parsed = serde_json::from_str::<Value>(&call.args).ok();
            let nested = parsed
                .as_ref()
                .is_some_and(|value| carries_credential(redactor, value));
            if nested || hides_credential(redactor, &call.args) {
                call.reject(RejectReason::Credential);
            } else if let Some(Value::Object(args)) = parsed {
                call.parsed = Some(args);
            } else {
                call.reject(RejectReason::Unparsed);
            }
        }
        self.open.remove(&index);
        Ok(())
    }

    /// Whether a call is still open.
    pub(super) fn any_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// Rejects every open call as incomplete, as a failed stream leaves it.
    pub(super) fn close_incomplete(&mut self) {
        for index in std::mem::take(&mut self.open) {
            if let Some(&position) = self.newest.get(&index) {
                self.started[position].reject(RejectReason::Incomplete);
            }
        }
    }

    /// Every call, in the order they started, as the content block every
    /// record and request carries: an executable call with its parsed
    /// arguments, a rejected one with `{}` and a redacted, bounded copy of
    /// what arrived.
    pub(super) fn into_blocks(self, redactor: &Redactor) -> Vec<ContentBlock> {
        self.started
            .into_iter()
            .map(|call| {
                let (disposition, args, display) = match (call.disposition, call.parsed) {
                    (Disposition::Executable, Some(args)) => (Disposition::Executable, args, None),
                    (disposition, _) => {
                        // An executable call without parsed arguments never
                        // ended, which only a failed stream leaves.
                        let disposition = match disposition {
                            Disposition::Executable => {
                                Disposition::NotExecutable(RejectReason::Incomplete)
                            }
                            rejected @ Disposition::NotExecutable(_) => rejected,
                        };
                        let display = display(redactor, &call.args);
                        (disposition, JsonObject::new(), Some(display))
                    }
                };
                ContentBlock::ToolUse {
                    id: call.id,
                    name: call.name,
                    disposition,
                    args,
                    display,
                }
            })
            .collect()
    }

    fn newest_open(&mut self, index: u32) -> Result<&mut Call, InvalidReason> {
        if !self.open.contains(&index) {
            return Err(InvalidReason::Protocol);
        }
        let position = *self.newest.get(&index).ok_or(InvalidReason::Protocol)?;
        Ok(&mut self.started[position])
    }
}

/// The presentation copy of a rejected call's arguments: withheld whole when
/// any form of them carries a credential, and otherwise cut to its encoded
/// bound, the cut screened again.
fn display(redactor: &Redactor, raw: &str) -> String {
    let shown = presentable(redactor, raw);
    screened_cut(redactor, &shown, encoded_prefix(&shown, MAX_DISPLAY_BYTES))
}
