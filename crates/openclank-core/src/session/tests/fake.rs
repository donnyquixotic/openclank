//! A provider that streams scripted responses and keeps every request it
//! was sent, models opened on such providers, and a minimal executor to
//! drive the session on one thread.

use std::collections::VecDeque;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use futures_core::Stream;
use tokio_util::sync::CancellationToken;

use crate::provider::{
    BoxStream, Cache, Capabilities, ContentBlock, EndpointId, ModelId, ModelRef, ModelRequest,
    PendingUsage, Prices, Protocol, Provider, ProviderError, Reasoning, StopReason, StreamEvent,
};
use crate::session::{ModelUnavailable, Models, Opened};

/// The input tokens every response reports.
pub(super) const INPUT: u64 = 1000;

/// The most output the fake model produces unless it is given another.
pub(super) const MAX_OUTPUT: u32 = 4096;

/// One step of a scripted response.
pub(super) enum Scripted {
    Yield(Result<StreamEvent, ProviderError>),
    /// Cancels the request's token and yields nothing more.
    Cancel,
    /// Fails the test if the session polls the stream this far.
    Unreachable,
    /// Yields nothing, ever: a model still thinking until the request is
    /// cancelled.
    Silent,
    /// Yields nothing until the test opens the gate, then goes on.
    Gate(Arc<AtomicBool>),
}

pub(super) struct FakeProvider {
    endpoint: EndpointId,
    max_context: u32,
    max_output: u32,
    images: bool,
    reasoning: Reasoning,
    responses: Mutex<VecDeque<Vec<Scripted>>>,
    pub(super) requests: Mutex<Vec<ModelRequest>>,
}

impl FakeProvider {
    pub(super) fn new(responses: Vec<Vec<Scripted>>) -> Self {
        Self {
            endpoint: "fake".parse::<EndpointId>().unwrap(),
            max_context: 128_000,
            max_output: MAX_OUTPUT,
            images: false,
            reasoning: Reasoning::None,
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// A provider whose model produces at most `max_output` tokens.
    pub(super) fn with_max_output(responses: Vec<Vec<Scripted>>, max_output: u32) -> Self {
        Self {
            max_output,
            ..Self::new(responses)
        }
    }

    /// This provider, its model's window `max_context` tokens and its
    /// output at most `max_output`.
    pub(super) fn with_window(self, max_context: u32, max_output: u32) -> Self {
        Self {
            max_context,
            max_output,
            ..self
        }
    }

    /// This provider, serving `endpoint`.
    pub(super) fn on(self, endpoint: &str) -> Self {
        Self {
            endpoint: endpoint.parse().unwrap(),
            ..self
        }
    }

    /// A provider whose model takes images.
    pub(super) fn seeing(responses: Vec<Vec<Scripted>>) -> Self {
        Self {
            images: true,
            ..Self::new(responses)
        }
    }

    /// A provider whose model takes an effort level.
    pub(super) fn reasoning(responses: Vec<Vec<Scripted>>) -> Self {
        Self {
            reasoning: Reasoning::Effort,
            ..Self::new(responses)
        }
    }

    /// Answers the next request after those scripted so far with
    /// `response`, for one that names what an earlier turn made.
    pub(super) fn then(&self, response: Vec<Scripted>) {
        self.responses.lock().unwrap().push_back(response);
    }

    pub(super) fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Provider for FakeProvider {
    fn endpoint(&self) -> &EndpointId {
        &self.endpoint
    }

    fn protocol(&self) -> Protocol {
        Protocol::OpenAiCompatible
    }

    fn capabilities(&self, _: &ModelId) -> Capabilities {
        Capabilities {
            tools: true,
            images: self.images,
            reasoning: self.reasoning,
            cache: Cache::Automatic,
            max_context: self.max_context,
            max_output: self.max_output,
        }
    }

    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        self.requests.lock().unwrap().push(request);
        let script = self.responses.lock().unwrap().pop_front().unwrap();
        Box::pin(ScriptedStream {
            script: script.into(),
            cancel,
        })
    }
}

struct ScriptedStream {
    script: VecDeque<Scripted>,
    cancel: CancellationToken,
}

impl Stream for ScriptedStream {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.script.pop_front() {
            Some(Scripted::Yield(item)) => Poll::Ready(Some(item)),
            Some(Scripted::Cancel) => {
                this.cancel.cancel();
                Poll::Pending
            }
            Some(Scripted::Unreachable) => panic!("the session polled a settled stream"),
            Some(Scripted::Silent) => {
                this.script.push_front(Scripted::Silent);
                Poll::Pending
            }
            Some(Scripted::Gate(open)) if !open.load(Ordering::SeqCst) => {
                this.script.push_front(Scripted::Gate(open));
                // Polled again at once, so the test's loop sees it open.
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Some(Scripted::Gate(_)) => Pin::new(this).poll_next(cx),
            None => Poll::Ready(None),
        }
    }
}

fn event(event: StreamEvent) -> Scripted {
    Scripted::Yield(Ok(event))
}

/// The final usage of a response that read [`INPUT`] and wrote `output`.
pub(super) fn final_usage(output: u64) -> Scripted {
    event(StreamEvent::Usage {
        usage: PendingUsage {
            input: Some(INPUT),
            output: Some(output),
            cache_read: None,
            cache_write: None,
        },
        is_final: true,
    })
}

/// The provider state [`with_state`] gives a response.
pub(super) fn state() -> ContentBlock {
    ContentBlock::Opaque {
        protocol: Protocol::OpenAiCompatible,
        payload: "c2ln".into(),
        endpoint: None,
    }
}

/// `script` with [`state`] right after the response starts.
pub(super) fn with_state(mut script: Vec<Scripted>) -> Vec<Scripted> {
    script.insert(1, event(StreamEvent::Opaque(state())));
    script
}

/// A response that says `text` and stops.
pub(super) fn reply(text: &str) -> Vec<Scripted> {
    vec![
        event(StreamEvent::Started { response_id: None }),
        event(StreamEvent::TextDelta(text.to_owned())),
        event(StreamEvent::Stop(StopReason::End)),
        final_usage(20),
        event(StreamEvent::Done),
    ]
}

/// A response with neither text nor a call, stopped for `stop`.
pub(super) fn empty_reply(stop: StopReason) -> Vec<Scripted> {
    vec![
        event(StreamEvent::Started { response_id: None }),
        event(StreamEvent::Stop(stop)),
        final_usage(20),
        event(StreamEvent::Done),
    ]
}

/// A response that calls each `(id, name, arguments)` and waits.
pub(super) fn calls(calls: &[(&str, &str, &str)]) -> Vec<Scripted> {
    let mut script = vec![event(StreamEvent::Started { response_id: None })];
    for (index, (id, name, args)) in (0_u32..).zip(calls) {
        script.push(event(StreamEvent::ToolCallStart {
            index,
            id: (*id).to_owned(),
            name: (*name).to_owned(),
        }));
        script.push(event(StreamEvent::ToolCallArgsDelta {
            index,
            text: (*args).to_owned(),
        }));
        script.push(event(StreamEvent::ToolCallEnd { index }));
    }
    script.push(event(StreamEvent::Stop(StopReason::ToolUse)));
    script.push(final_usage(30));
    script.push(event(StreamEvent::Done));
    script
}

/// A response that streams `text`, then is cancelled by the user.
pub(super) fn cancelled_after(text: &str) -> Vec<Scripted> {
    vec![
        event(StreamEvent::Started { response_id: None }),
        event(StreamEvent::TextDelta(text.to_owned())),
        Scripted::Cancel,
    ]
}

/// A response whose `todo` call `whole` arrives in full and `cut` only in
/// part before `end`.
pub(super) fn calls_cut_by(end: Scripted) -> Vec<Scripted> {
    let mut script = calls(&[
        ("whole", "todo", r#"{"todos":[]}"#),
        ("cut", "todo", r#"{"todos":[{"cont"#),
    ]);
    // Everything from the end of the second call on.
    script.truncate(script.len() - 4);
    script.push(end);
    script
}

/// A request that fails with `error` before anything arrives.
pub(super) fn failing(error: ProviderError) -> Vec<Scripted> {
    vec![Scripted::Yield(Err(error))]
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Drives `future` to completion on this thread.
pub(super) fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        thread::park();
    }
}

/// Waits no time, or forever, and keeps what each wait asked for.
#[derive(Default)]
pub(super) struct Waits {
    pub(super) asked: Mutex<Vec<std::time::Duration>>,
    pub(super) forever: bool,
}

impl crate::session::Pause for Waits {
    fn sleep(&self, duration: std::time::Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.asked.lock().unwrap().push(duration);
        if self.forever {
            Box::pin(std::future::pending())
        } else {
            Box::pin(std::future::ready(()))
        }
    }

    fn jitter(&self) -> f64 {
        0.0
    }
}

/// Opens the models it holds, each on its own fake provider at `prices`,
/// and refuses every other, with `refusal` when it is set.
#[derive(Default)]
pub(super) struct FakeModels {
    pub(super) models: Vec<(String, Arc<FakeProvider>)>,
    pub(super) prices: Option<Prices>,
    pub(super) refusal: Option<String>,
}

impl Models for FakeModels {
    fn open(&self, model: &ModelRef) -> Result<Opened, ModelUnavailable> {
        let (_, provider) = self
            .models
            .iter()
            .find(|(name, _)| *name == model.model.as_str())
            .ok_or_else(|| {
                ModelUnavailable(
                    self.refusal
                        .clone()
                        .unwrap_or_else(|| format!("`{}` is not in the catalog", model.model)),
                )
            })?;
        Ok(Opened {
            provider: Arc::clone(provider) as Arc<dyn Provider>,
            prices: self.prices.clone(),
        })
    }
}
