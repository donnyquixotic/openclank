//! The boundary between the engine and a front-end: the commands a front-end
//! sends and the events the engine emits. A record event carries the line
//! the writer wrote, so the session file, the screen and headless output are
//! three views of one stream; the transient events (text and reasoning as
//! they stream, the spending meter and the change an allowed edit makes)
//! are never persisted.

use std::borrow::Cow;
use std::path::PathBuf;
use std::time::Duration;

use crate::workspace::changes::{self, Change};
use serde::Serialize;

use crate::permissions::{Autonomy, Decision};
use crate::provider::{ModelRef, ProviderError};
use crate::record::{
    Appended, Binding, Effort, InputSource, Op, PermissionMode, Seq, SessionId, Spending,
};
use crate::tools::command::AutoRuns;

mod view;

pub(crate) use view::SUCCEEDED;
pub use view::{
    Activity, Shown, View, command_output, delegation, delegation_line, hook_line, recorded_display,
};

/// What a front-end asks the engine to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Input from the user, delivered when the next turn starts; recorded
    /// as queued when it arrives while a turn runs, which delivers it at its
    /// next step.
    Submit(Submission),
    /// The user's answer to the approval prompt for `op` in the session
    /// `session` asked from: a delegated agent's, or `None` for this one.
    Answer {
        session: Option<SessionId>,
        op: Op,
        answer: PromptAnswer,
    },
    /// Yes to the command prompt for `op`, saving the allow rules `rules`
    /// lists, separated by `;`: the ones the prompt showed, or as edited.
    AnswerAlways {
        session: Option<SessionId>,
        op: Op,
        rules: String,
    },
    /// Cancels the current step and ends the turn; background agents go on.
    Cancel,
    /// Stops the background agent whose session this is.
    StopAgent(SessionId),
    /// Stops every background agent.
    StopAgents,
    /// Stops the background command the `shell` call `op` started in the
    /// session `session`: a delegated agent's, or `None` for this one.
    StopCommand { session: Option<SessionId>, op: Op },
    /// Binds the session model from the next turn on.
    SetModel(Binding),
    /// Sets the session model's effort from the next turn on; `None` for
    /// the model's own default.
    SetEffort(Option<Effort>),
    /// Sets the model of `role` from the next request that asks for it on,
    /// or clears it; a model that can't be used changes nothing.
    SetRole {
        role: ModelRole,
        model: Option<ModelRef>,
    },
    /// Changes the permission mode from the next decision on, with the
    /// sandbox on.
    SetMode(PermissionMode),
    /// Switches to auto with the sandbox off until the mode changes:
    /// commands run as you, without asking.
    AutoWithoutSandbox,
    /// Whether sandboxed commands share your network, from the next one on.
    SetNetwork(bool),
    /// Asks for the mode and the rules in force.
    ShowPermissions,
    /// Turns an autonomy switch on or off in your global `rules.toml`, then
    /// shows the rules again.
    SetAutonomy { switch: Autonomy, on: bool },
    /// Adds this allow rule to the project's rules file, where "always"
    /// saves one, then shows the rules again.
    AddAllowRule(String),
    /// Takes this allow rule out of the project's rules file and your
    /// global `rules.toml`, whichever holds it, then shows the rules again.
    RemoveAllowRule(String),
    /// Reads your folder's changes off the turn, as `/diff` asks: the list,
    /// or the change to `file`. A new read stops the one before.
    ReadChanges {
        /// Comes back with what was read, so a late answer to a read
        /// stopped or replaced is told apart.
        request: u64,
        file: Option<Change>,
    },
    /// Stops the reading `ReadChanges` started, if it still runs.
    StopReading,
    /// Continues in a copy of this session up to before the record `at`, or
    /// of all of it, then ends this one; sent while nothing runs.
    Fork { at: Option<Seq> },
    /// Gives the input still queued for the running turn back to the input
    /// box, so that no step delivers it.
    TakeBack,
    /// Compacts the conversation once no turn runs, the summary keeping
    /// what the text names; empty for none.
    Compact(String),
    /// Undoes the newest turn's file changes not yet undone, between turns.
    /// A file changed since the turn ended asks first, unless `confirmed`
    /// names that turn: the answer to the question about it.
    Undo { confirmed: Option<u32> },
    /// Starts planning: the mode becomes read until a plan is
    /// accepted or the mode is switched, and the text is input for the
    /// model.
    Plan(String),
    /// Accepts the plan the last reply proposed, once no turn runs: the
    /// mode in force before planning comes back and the work starts.
    /// `clear` first replaces every turn so far with the plan.
    AcceptPlan { clear: bool },
    /// Sets the goal `/goal` names, replacing any goal before it; its
    /// first turn starts with the condition as your message, from where it
    /// came.
    SetGoal(Submission),
    /// Clears the goal, as `/goal clear` asks.
    ClearGoal,
    /// Ends the session cleanly.
    Quit,
}

/// Work beside the session's own that a configured model can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelRole {
    Planner,
    Reviewer,
    Agents,
    Judge,
    Fallback,
}

/// One input from the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub text: String,
    pub source: InputSource,
}

/// What a user can answer at an approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptAnswer {
    Yes,
    No,
    /// Yes, and what the prompt names is allowed without asking for the rest
    /// of the session.
    ForSession,
}

/// Something the engine emits, in the session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: SessionId,
    pub kind: EventKind,
}

/// What an event says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// A record, exactly as appended to the session file.
    Record(Box<Appended>),
    /// Text of a model response as it streams, already redacted.
    TextDelta { op: Op, attempt: u32, text: String },
    /// Reasoning summary text as it streams, already redacted.
    ReasoningDelta { op: Op, attempt: u32, text: String },
    /// The session's spending so far.
    Meter(Spending),
    /// How full the model's context window is.
    Context(ContextUse),
    /// What an edit or a command allowed without a prompt is about to do:
    /// redacted and bounded as a prompt's display is, shown once the
    /// decision is recorded and before it runs.
    Change { op: Op, display: String },
    /// The mode and the rules in force, as `/permissions` asked.
    Permissions(Permissions),
    /// What `/undo` asks before it puts back files that changed after
    /// `turn` ended; yes sends the undo again, confirming that turn.
    UndoAsks { turn: u32, text: String },
    /// The fork `Fork` asked for is written, as the session `fork` names,
    /// and this session ends for it.
    Forked {
        fork: SessionId,
        /// The directories outside the workspace you allowed reads beneath,
        /// which the fork keeps.
        reads: Vec<PathBuf>,
    },
    /// What the `ReadChanges` numbered `request` read, redacted. Never
    /// sent to the model.
    Changes { request: u64, read: ChangesRead },
    /// What the background command the `shell` call `op` started printed
    /// since its last such event, redacted; nothing after its first 8 MB.
    CommandOutput { op: Op, text: String },
    /// A failed request is retried after a wait; the next request's
    /// record, or the turn's end, says the wait is over.
    Retrying(Retry),
    /// How auto runs commands from now on: sent by the session you talk to
    /// just before the record of a mode it switches to, and as the
    /// sandbox's network is turned on or off.
    AutoRuns(AutoRuns),
    /// What a turn's start found of the skills and agents: each added,
    /// changed or dropped, and each file newly left out, a sentence each;
    /// or each new problem with a rules file read again.
    Found(Vec<String>),
}

/// The wait before a failed request is sent again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retry {
    pub delay: Duration,
    /// The attempt after the wait, from 2, of at most
    /// [`MAX_ATTEMPTS`](crate::provider::MAX_ATTEMPTS).
    pub attempt: u32,
    pub cause: ProviderError,
}

/// How full a model's context window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUse {
    /// The tokens the last completed request held, its output included.
    pub tokens: u64,
    /// The model's window, in tokens.
    pub window: u32,
}

/// The class of the `error` record that refuses a switch of mode.
pub const MODE_REFUSED: &str = "mode";

/// The class of the `error` record that refuses a change to the rules.
pub const RULES_REFUSED: &str = "rules";

/// The class of the `error` record that says the running turn moved to
/// your fallback model.
pub const FALLBACK: &str = "fallback";

/// A workspace wider than a project, which auto's sandbox can't protect:
/// it holds your shell's start files and the programs you run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WideFolder {
    Home,
    /// `/`, or the root of a drive or a share on Windows.
    Root,
}

impl WideFolder {
    /// The sentence that says the workspace is this folder.
    #[must_use]
    pub const fn named(self) -> &'static str {
        match self {
            Self::Home => "This is your home folder.",
            Self::Root => "This is a root folder.",
        }
    }
}

/// What the interface and `exec` say when auto starts with the sandbox
/// turned off, and what file edits reach when the workspace is `wide`.
#[must_use]
pub const fn sandbox_off(wide: Option<WideFolder>) -> &'static str {
    match wide {
        None => "The sandbox is off: commands run as you, without asking.",
        Some(WideFolder::Home) => {
            "The sandbox is off: commands run as you, without asking. This is your home folder, so file edits reach all of it too."
        }
        Some(WideFolder::Root) => {
            "The sandbox is off: commands run as you, without asking. This is a root folder, so file edits reach every file you can write too."
        }
    }
}

/// What leaving auto without the sandbox says while an agent or a command
/// runs, in a workspace that is `wide`, where auto's sandbox, which an
/// agent still in auto needs for its commands, is refused.
#[must_use]
pub const fn still_outside(wide: Option<WideFolder>) -> &'static str {
    match wide {
        None => {
            "Commands already running finish outside the sandbox; agents use it from their next command."
        }
        Some(WideFolder::Home | WideFolder::Root) => {
            "Commands already running finish outside the sandbox. Here, agents' next commands are refused; their file edits go on."
        }
    }
}

/// The mode and the rules in force.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Permissions {
    /// The mode decisions are taken in.
    pub mode: PermissionMode,
    /// The built-in rules first, then each file's in the order read.
    pub rules: Vec<ListedRule>,
    /// What is wrong with a rules file, whose rules listed are those last
    /// read from it.
    pub problems: Vec<String>,
    /// Each autonomy switch and whether it's on; none without a
    /// configuration directory to keep them in.
    pub switches: Vec<(Autonomy, bool)>,
}

/// One rule as `/permissions` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedRule {
    /// Allow, ask or deny.
    pub decision: Decision,
    /// The command prefix, or what a built-in rule covers.
    pub rule: String,
    /// The file it came from; `None` for a built-in rule.
    pub source: Option<String>,
}

/// The JSON shape of a transient event; its `type` names no record type.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Transient<'a> {
    TextDelta {
        session: SessionId,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    ReasoningDelta {
        session: SessionId,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    Meter {
        session: SessionId,
        cost_usd: Spending,
    },
    Context {
        session: SessionId,
        tokens: u64,
        window: u32,
    },
    Permissions {
        session: SessionId,
        permissions: &'a Permissions,
    },
    Change {
        session: SessionId,
        op: Op,
        display: &'a str,
    },
    UndoAsks {
        session: SessionId,
        turn: u32,
        text: &'a str,
    },
    Changes {
        session: SessionId,
        request: u64,
        read: &'a ChangesRead,
    },
    Retrying {
        session: SessionId,
        delay_ms: u128,
    },
    CommandOutput {
        session: SessionId,
        op: Op,
        text: &'a str,
    },
    Forked {
        session: SessionId,
        fork: SessionId,
    },
    AutoRuns {
        session: SessionId,
        runs: AutoRuns,
    },
    Found {
        session: SessionId,
        notes: &'a [String],
    },
}

/// What a read of changes found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangesRead {
    /// The files changed, by name; none when nothing changed.
    Listed(Vec<Change>),
    /// One file's change.
    Shown(changes::Shown),
    /// Why nothing could be read.
    Failed(String),
}

impl Event {
    /// Whether the session file holds this event.
    #[must_use]
    pub const fn is_record(&self) -> bool {
        matches!(self.kind, EventKind::Record(_))
    }

    /// The event as one JSON line, without its newline, as headless mode
    /// prints it: a record's line byte for byte as the file holds it, and a
    /// transient event as an object whose `type` no record uses.
    ///
    /// # Errors
    ///
    /// Returns the failure to serialize a transient event.
    pub fn json_line(&self) -> Result<Cow<'_, str>, serde_json::Error> {
        let session = self.session;
        let transient = match &self.kind {
            EventKind::Record(appended) => return Ok(Cow::Borrowed(&appended.line)),
            EventKind::TextDelta { op, attempt, text } => Transient::TextDelta {
                session,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::ReasoningDelta { op, attempt, text } => Transient::ReasoningDelta {
                session,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::Meter(cost_usd) => Transient::Meter {
                session,
                cost_usd: *cost_usd,
            },
            EventKind::Context(ContextUse { tokens, window }) => Transient::Context {
                session,
                tokens: *tokens,
                window: *window,
            },
            EventKind::Permissions(permissions) => Transient::Permissions {
                session,
                permissions,
            },
            EventKind::Change { op, display } => Transient::Change {
                session,
                op: *op,
                display,
            },
            EventKind::UndoAsks { turn, text } => Transient::UndoAsks {
                session,
                turn: *turn,
                text,
            },
            EventKind::Changes { request, read } => Transient::Changes {
                session,
                request: *request,
                read,
            },
            EventKind::Forked { fork, .. } => Transient::Forked {
                session,
                fork: *fork,
            },
            EventKind::CommandOutput { op, text } => Transient::CommandOutput {
                session,
                op: *op,
                text,
            },
            EventKind::Retrying(Retry { delay, .. }) => Transient::Retrying {
                session,
                delay_ms: delay.as_millis(),
            },
            EventKind::AutoRuns(runs) => Transient::AutoRuns {
                session,
                runs: *runs,
            },
            EventKind::Found(notes) => Transient::Found { session, notes },
        };
        serde_json::to_string(&transient).map(Cow::Owned)
    }
}

#[cfg(test)]
mod tests;
