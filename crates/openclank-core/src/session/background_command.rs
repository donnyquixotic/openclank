//! Background commands. A `shell` call with `background` runs its command
//! on a thread of its own and returns at once; the command runs until it
//! exits or is stopped, and its output so far can be read meanwhile. It is
//! polled with the background agents whenever its session waits, its new
//! output goes to the front-end as it arrives, and its end is recorded at
//! the next safe point, where one that exited by itself starts a turn. A
//! command lives no longer than its thread: Ctrl-C on a turn leaves it
//! running, while `stop_command`, the end of an agent's run, a quit and
//! `exec`'s end stop it, as D81 stops any command.

use std::future::{Future, poll_fn};
use std::mem;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::record::{
    BackgroundCommandEnded, CommandEnding, ErrorClass, ErrorInfo, Exit, JsonObject, Op, RecordBody,
    Sandbox, Seq, ToolIntent, ToolStatus,
};
use crate::redact::Redactor;
use crate::tools::command::{CommandBackend, CommandError};
use crate::tools::{CommandOutput, OutputCollector, ShellCall, Stop, StopCommandArgs};

/// A background command has no timeout; a year stands for none.
const NO_TIMEOUT: Duration = Duration::from_hours(365 * 24);

/// How a command's run ended, and what it printed.
type Finished = (Result<Exit, CommandError>, CommandOutput);

/// A background command while it runs.
pub(super) struct Running {
    op: Op,
    /// The command as the model wrote it.
    command: String,
    sandbox: Sandbox,
    began: Instant,
    stop: CancellationToken,
    live: Arc<Mutex<Live>>,
    /// Bytes of `live`'s output already passed to the front-end.
    passed: usize,
    /// How its run ended, sent once it has printed everything.
    exited: oneshot::Receiver<Result<Exit, CommandError>>,
}

/// A background command's output as it arrives, and the session's task to
/// wake when more does.
struct Live {
    /// Its first 8 MB are kept, as a command's saved output is; `None` once
    /// the session took it, after the command ended.
    output: Option<OutputCollector<Arc<Redactor>>>,
    waker: Option<Waker>,
}

/// A background command that ended, waiting to be recorded.
pub(super) struct Ended {
    op: Op,
    command: String,
    sandbox: Sandbox,
    /// Whether it ended because it was stopped.
    stopped: bool,
    duration_ms: u64,
    finished: Finished,
}

impl Session {
    /// Starts `call`'s command under `op` on a thread of its own, in the
    /// sandbox or outside as `sandbox` says, and answers the call at once.
    pub(super) fn start_background(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        call: ShellCall,
        sandbox: Sandbox,
    ) -> Result<(), SessionError> {
        let stop = CancellationToken::new();
        let live = Arc::new(Mutex::new(Live {
            output: Some(OutputCollector::new(Arc::clone(&self.redactor))),
            waker: None,
        }));
        let (sender, exited) = oneshot::channel();
        let command = call.command().to_owned();
        let until = Stop::new(stop.clone(), Instant::now() + NO_TIMEOUT);
        let shared = Arc::clone(&live);
        thread::Builder::new()
            .name("openclank-command".to_owned())
            .spawn(move || {
                let ended = backend.run(&call, sandbox, &until, &mut |bytes| {
                    lock(&shared).push(bytes);
                });
                // A dropped receiver means the session no longer waits.
                sender.send(ended).ok();
            })
            .map_err(SessionError::ToolThread)?;
        self.commands.push(Running {
            op,
            command,
            sandbox,
            began: Instant::now(),
            stop,
            live,
            passed: 0,
            exited,
        });
        let text = format!(
            "Started command-{op} in the background. read_output with id {op} reads its output so far, and stop_command with id {op} stops it. Its end comes as a message when it exits by itself; go on meanwhile."
        );
        self.finish_call(op, ToolStatus::Ok, None, None, 0, &text)
    }

    /// Passes the output each background command printed since to the
    /// front-end, and keeps each that ended for its record, once all it
    /// printed is passed on.
    pub(super) fn poll_commands(&mut self, cx: &mut Context<'_>) {
        let mut at = 0;
        while let Some(running) = self.commands.get_mut(at) {
            // Polled first: a command that ended has pushed all it printed.
            let exited = Pin::new(&mut running.exited).poll(cx);
            let mut live = lock(&running.live);
            live.waker = Some(cx.waker().clone());
            let output = exited
                .is_ready()
                .then(|| live.output.take().map(OutputCollector::finish))
                .flatten();
            let printed = match &output {
                Some(output) => output.saved.as_ref().unwrap_or(&output.shown),
                None => live.output.as_ref().map_or("", OutputCollector::saved),
            };
            let text = printed.get(running.passed..).unwrap_or_default().to_owned();
            drop(live);
            running.passed += text.len();
            let op = running.op;
            if !text.is_empty() {
                self.emit(EventKind::CommandOutput { op, text });
            }
            let Poll::Ready(exited) = exited else {
                at += 1;
                continue;
            };
            let running = self.commands.remove(at);
            // A thread that panicked dropped its sender.
            let result = exited.unwrap_or_else(|_| {
                Err(CommandError::Unconfirmed(
                    "its thread ended without a result".into(),
                ))
            });
            self.commands_ended.push(Ended {
                op,
                command: running.command,
                sandbox: running.sandbox,
                stopped: running.stop.is_cancelled(),
                duration_ms: u64::try_from(running.began.elapsed().as_millis()).unwrap_or(u64::MAX),
                finished: (result, output.unwrap_or_default()),
            });
        }
    }

    /// Records the end of each background command that ended, in the order
    /// they ended, saving its whole output for `read_output`.
    pub(super) fn record_command_ends(&mut self) -> Result<(), SessionError> {
        for ended in mem::take(&mut self.commands_ended) {
            let (result, output) = ended.finished;
            let (ending, how) = if ended.stopped {
                (CommandEnding::Stopped, "was stopped")
            } else {
                (CommandEnding::Exited, "ended")
            };
            // A background command has no timeout.
            let (_, exit, _, heading) = super::shell::ending_in(result, ended.sandbox, "");
            let printed = output.saved.unwrap_or(output.shown);
            // The output stays out of the message, which no model's window
            // could then be too small for.
            let read = if printed.is_empty() {
                "It printed nothing.".to_owned()
            } else {
                match self.writer.save_output(ended.op, &printed) {
                    Ok(()) => format!("read_output with id {} reads its output.", ended.op),
                    Err(error) => format!("Its output could not be saved: {error}."),
                }
            };
            let text = self.bounded(&format!(
                "The background command command-{} `{}` {how}. {heading} {read}",
                ended.op, ended.command
            ));
            self.append(RecordBody::BackgroundCommandEnded(BackgroundCommandEnded {
                op: ended.op,
                ending,
                exit,
                duration_ms: Some(ended.duration_ms),
                text,
            }))?;
        }
        Ok(())
    }

    /// Stops the background command `op` without waiting for it to end.
    pub(super) fn stop_command_now(&self, op: Op) {
        if let Some(running) = self.commands.iter().find(|running| running.op == op) {
            running.stop.cancel();
        }
    }

    /// Stops the background command `op`, or every one for `None`, and
    /// waits for each to end.
    pub(super) async fn stop_commands(&mut self, op: Option<Op>) {
        let stopping = move |running: &Running| op.is_none_or(|op| running.op == op);
        self.commands
            .iter()
            .filter(|running| stopping(running))
            .for_each(|running| running.stop.cancel());
        poll_fn(|cx| {
            self.poll_commands(cx);
            if self.commands.iter().any(stopping) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }

    /// Stops every background command, waits for each to end, and records
    /// their ends, as the end of the thread that started them does.
    pub(super) async fn end_commands(&mut self) -> Result<(), SessionError> {
        self.stop_commands(None).await;
        self.record_command_ends()
    }

    /// The output so far of the background command `op`, whether it runs
    /// or ended and isn't recorded yet; `None` when it is neither.
    pub(super) fn command_output(&self, op: Op) -> Option<String> {
        if let Some(running) = self.commands.iter().find(|running| running.op == op) {
            let live = lock(&running.live);
            let saved = live.output.as_ref().map_or("", OutputCollector::saved);
            return Some(saved.to_owned());
        }
        let ended = self.commands_ended.iter().find(|ended| ended.op == op)?;
        let output = &ended.finished.1;
        Some(output.saved.as_ref().unwrap_or(&output.shown).clone())
    }

    /// Answers a `stop_command` call: the command it names, which this
    /// thread started, is stopped, and the call returns once it ended.
    pub(super) async fn stop_command(
        &mut self,
        op: Op,
        args: JsonObject,
        call: StopCommandArgs,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: StopCommandArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let id = Seq(u64::from(call.id()));
        if !self.commands.iter().any(|running| running.op == id) {
            let text = format!("No background command with id {id} runs in this thread.");
            let error = ErrorInfo {
                class: ErrorClass::PreExecution,
                message: text.clone(),
            };
            return self.finish_call(op, ToolStatus::Error, None, Some(error), 0, &text);
        }
        self.stop_commands(Some(id)).await;
        let text = format!("Stopped command-{id}; its end comes as a message.");
        self.finish_call(op, ToolStatus::Ok, None, None, 0, &text)
    }
}

impl Live {
    /// Takes in `bytes` of output, and wakes the session to pass on what
    /// they add.
    fn push(&mut self, bytes: &[u8]) {
        if let Some(output) = &mut self.output {
            output.push(bytes);
        }
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Locks `live`; a holder that panicked left at most part of one chunk
/// out.
fn lock(live: &Mutex<Live>) -> MutexGuard<'_, Live> {
    live.lock().unwrap_or_else(PoisonError::into_inner)
}
