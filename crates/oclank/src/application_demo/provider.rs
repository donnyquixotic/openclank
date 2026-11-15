//! Scripted model responses depend on actual preceding file and command results.

use super::*;
use oclank_core::provider::{
    BoxStream, Capabilities, ContentBlock, EndpointId, ModelId, ModelRequest, PendingUsage,
    Protocol, Provider, ProviderError, StopReason, StreamEvent, TokenEstimate,
};
use std::sync::atomic::{AtomicUsize, Ordering};
mod script;

/// A scripted model that refuses to advance without the real preceding command result.
pub(super) struct Model {
    pub(super) inner: Arc<dyn Provider>,
    pub(super) root: PathBuf,
    pub(super) case: String,
    pub(super) step: AtomicUsize,
}

impl Provider for Model {
    fn endpoint(&self) -> &EndpointId {
        self.inner.endpoint()
    }
    fn protocol(&self) -> Protocol {
        self.inner.protocol()
    }
    fn capabilities(&self, model: &ModelId) -> Capabilities {
        let mut result = self.inner.capabilities(model);
        result.tools = true;
        result
    }
    fn estimate_input_tokens(&self, request: &ModelRequest) -> TokenEstimate {
        self.inner.estimate_input_tokens(request)
    }
    fn output_limit(&self, request: &ModelRequest) -> u32 {
        self.inner.output_limit(request)
    }
    fn stream(
        &self,
        request: ModelRequest,
        _: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        let step = self.step.fetch_add(1, Ordering::Relaxed);
        let previous = request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| {
                if let ContentBlock::ToolResult { text, is_error, .. } = block {
                    Some((text, *is_error))
                } else {
                    None
                }
            })
            .next_back();
        fs::write(
            self.root.join(format!("request-{step}.json")),
            serde_json::to_vec_pretty(&json!({
                "step":step,"tools":request.tools.iter().map(|tool|&tool.name).collect::<Vec<_>>(),
                "previous":previous
            }))
            .unwrap(),
        )
        .unwrap();
        let call = if self.case.starts_with("script-") {
            script::call(self, step, previous)
        } else if self.case.starts_with("fix-") {
            if [1, 5].contains(&step) {
                let (text, error) = previous.unwrap();
                let expected = if step == 1 {
                    "return a - b"
                } else {
                    "return a + b + 1"
                };
                assert!(
                    !error && text.contains("def add(a, b):") && text.contains(expected),
                    "actual current read required: {text}"
                );
            }
            if [2, 4].contains(&step) {
                let (text, error) = previous.unwrap();
                assert!(
                    error && text.contains("FAILED"),
                    "actual failing test required: {text}"
                );
            }
            if step == 7 {
                let (text, error) = previous.unwrap();
                assert!(
                    !error && text.contains("OK"),
                    "actual green test required: {text}"
                );
            }
            match step {
                0 | 4 => Some(("read", json!({"path":"calc.py"}))),
                1 | 3 | 6 => Some((
                    "shell",
                    json!({"argv":["/usr/bin/python3","-m","unittest","-q","test_calc.py"],"timeout_s":10}),
                )),
                2 => Some((
                    "edit",
                    json!({"path":"calc.py","old_string":"return a - b","new_string":"return a + b + 1"}),
                )),
                5 => Some((
                    "edit",
                    json!({"path":"calc.py","old_string":"return a + b + 1","new_string":"return a + b"}),
                )),
                7 => None,
                _ => panic!("unexpected model step {step}"),
            }
        } else {
            assert_eq!(
                step, 0,
                "cancelled command cannot continue the scripted task"
            );
            Some((
                "shell",
                json!({"argv":["/usr/bin/python3","tree.py"],"timeout_s":20}),
            ))
        };
        if let Some((name, _)) = &call {
            assert!(
                request.tools.iter().any(|tool| tool.name == *name),
                "{name} must be offered"
            );
        }
        oclank_core::session::test_support::event_stream(response(step, call))
    }
}

/// Builds the same complete tool-call or text stream a provider adapter must deliver.
fn response(step: usize, call: Option<(&str, Value)>) -> Vec<StreamEvent> {
    let mut events = vec![StreamEvent::Started { response_id: None }];
    if let Some((name, args)) = call {
        events.extend([
            StreamEvent::ToolCallStart {
                index: 0,
                id: format!("demo-{step}"),
                name: name.into(),
            },
            StreamEvent::ToolCallArgsDelta {
                index: 0,
                text: args.to_string(),
            },
            StreamEvent::ToolCallEnd { index: 0 },
            StreamEvent::Stop(StopReason::ToolUse),
        ]);
    } else {
        events.extend([
            StreamEvent::TextDelta("Verified: native tests pass after the second edit.".into()),
            StreamEvent::Stop(StopReason::End),
        ]);
    }
    events.extend([
        StreamEvent::Usage {
            usage: PendingUsage {
                input: Some(1),
                output: Some(1),
                ..Default::default()
            },
            is_final: true,
        },
        StreamEvent::Done,
    ]);
    events
}
