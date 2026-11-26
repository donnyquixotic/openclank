//! A `tools/call` result as the model reads it: text as it is, structured
//! content as its JSON when no text came with it, and every other block
//! named by its kind, since only text reaches the model.

use openclank_core::tools::mcp::McpResult;
use serde_json::Value;

/// The text of `result`, and whether the server said the tool failed.
pub(super) fn result(result: &Value) -> McpResult {
    let mut parts: Vec<String> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(block)
        .collect();
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        parts.push(structured.to_string());
    }
    McpResult {
        text: parts.join("\n"),
        failed: result["isError"].as_bool().unwrap_or(false),
    }
}

/// One content block as text.
fn block(block: &Value) -> String {
    let field = |name: &str| block[name].as_str().unwrap_or_default();
    match field("type") {
        "text" => field("text").to_owned(),
        "resource" => {
            let resource = &block["resource"];
            resource["text"].as_str().map_or_else(
                || {
                    format!(
                        "[a resource: {}]",
                        resource["uri"].as_str().unwrap_or_default()
                    )
                },
                ToOwned::to_owned,
            )
        }
        "resource_link" => format!("[a link to {}]", field("uri")),
        kind => format!("[{} {kind} left out]", field("mimeType")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::result;

    #[test]
    fn text_comes_through_and_other_blocks_are_named() {
        let called = result(&json!({
            "content": [
                { "type": "text", "text": "Three issues." },
                { "type": "image", "data": "AAAA", "mimeType": "image/png" },
                { "type": "resource_link", "uri": "file:///a.txt", "name": "a" },
                { "type": "resource", "resource": { "uri": "file:///b.txt", "text": "b's text" } },
            ],
        }));
        assert_eq!(
            called.text,
            "Three issues.\n[image/png image left out]\n[a link to file:///a.txt]\nb's text"
        );
        assert!(!called.failed);
    }

    #[test]
    fn structured_content_stands_in_for_missing_text_and_an_error_is_marked() {
        let called = result(&json!({ "structuredContent": { "count": 3 }, "isError": true }));
        assert_eq!(called.text, r#"{"count":3}"#);
        assert!(called.failed);
    }
}
