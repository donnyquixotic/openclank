//! A provider that streams scripted responses and keeps every request it
//! was sent, models opened on such providers, and a minimal executor to
//! drive the session on one thread.

use std::collections::VecDeque;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use futures_core::Stream;
use tokio_util::sync::CancellationToken;

use crate::provider::{
    BoxStream, Cache, Capabilities, EndpointId, ModelId, ModelRef, ModelRequest, PendingUsage,
    Prices, Protocol, Provider, ProviderError, Reasoning, StopReason, StreamEvent, TokenEstimate,
};
use crate::record::Money;
use crate::session::{ModelUnavailable, Models, Opened};

/// The input tokens every request is estimated at.
pub(super) const ESTIMATE: u64 = 1000;

/// The most output the fake model produces unless it is given another.
pub(super) const MAX_OUTPUT: u32 = 4096;

/// One step of a scripted response.
pub(super) enum Scripted {
    Yield(Result<StreamEvent, ProviderError>),
    /// Cancels the request's token and yields nothing more.
    Cancel,
    /// Fails the test if the session polls the stream this far.
    Unreachable,
}

pub(super) struct FakeProvider {
    endpoint: EndpointId,
    max_output: u32,
    /// Added to the requested output in the limit the request is sent
    /// with, as an adapter that reserves room for reasoning does.
    limit_extra: u32,
    responses: Mutex<VecDeque<Vec<Scripted>>>,
    pub(super) requests: Mutex<Vec<ModelRequest>>,
    /// Whether the model takes tools, which a test may change at any time.
    pub(super) tools: std::sync::atomic::AtomicBool,
}

impl FakeProvider {
    pub(super) fn new(responses: Vec<Vec<Scripted>>) -> Self {
        Self {
            endpoint: "fake".parse::<EndpointId>().unwrap(),
            max_output: MAX_OUTPUT,
            limit_extra: 0,
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            tools: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// A provider whose model produces at most `max_output` tokens.
    pub(super) fn with_max_output(responses: Vec<Vec<Scripted>>, max_output: u32) -> Self {
        Self {
            max_output,
            ..Self::new(responses)
        }
    }

    /// A provider that sends `extra` tokens more than requested as the
    /// output limit.
    pub(super) fn with_limit_extra(responses: Vec<Vec<Scripted>>, extra: u32) -> Self {
        Self {
            limit_extra: extra,
            ..Self::new(responses)
        }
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
            tools: self.tools.load(std::sync::atomic::Ordering::SeqCst),
            images: false,
            reasoning: Reasoning::None,
            cache: Cache::Automatic,
            max_context: 128_000,
            max_output: self.max_output,
        }
    }

    fn estimate_input_tokens(&self, _: &ModelRequest) -> TokenEstimate {
        TokenEstimate {
            tokens: ESTIMATE,
            exact: false,
        }
    }

    fn output_limit(&self, request: &ModelRequest) -> u32 {
        request.limits.max_output_tokens + self.limit_extra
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

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.script.pop_front() {
            Some(Scripted::Yield(item)) => Poll::Ready(Some(item)),
            Some(Scripted::Cancel) => {
                this.cancel.cancel();
                Poll::Pending
            }
            Some(Scripted::Unreachable) => panic!("the session polled a settled stream"),
            None => Poll::Ready(None),
        }
    }
}

fn event(event: StreamEvent) -> Scripted {
    Scripted::Yield(Ok(event))
}

/// The final usage of a response that read the estimate and wrote `output`.
pub(super) fn final_usage(output: u64) -> Scripted {
    event(StreamEvent::Usage {
        usage: PendingUsage {
            input: Some(ESTIMATE),
            output: Some(output),
            cache_read: None,
            cache_write: None,
        },
        is_final: true,
    })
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
            prices: self.prices.unwrap_or(Prices {
                input: Money::ZERO,
                output: Money::ZERO,
                cache_read: None,
                cache_write: None,
            }),
        })
    }
}
