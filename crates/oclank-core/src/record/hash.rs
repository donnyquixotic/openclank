//! Canonical intent fields bind an executable operation to its consent.

use super::{ContentHash, JsonObject, PathRef};
use serde_json::json;

/// D3's canonical hash of what an intent is about to do, which binds it to
/// its approval.
pub(crate) fn intent_hash(
    tool: &str,
    args: &JsonObject,
    cwd: &str,
    preimage_hash: Option<&ContentHash>,
    observed_absent: &[PathRef],
) -> ContentHash {
    let canonical = json!({
        "args": args,
        "cwd": cwd,
        "observed_absent": observed_absent,
        "preimage_hash": preimage_hash,
        "tool": tool,
    });
    ContentHash::of(canonical.to_string().as_bytes())
}
