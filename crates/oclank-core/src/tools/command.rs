//! Process adapters prepare native facts once and retain supervisor ownership until a released result.

use std::io::ErrorKind;
use std::time::Duration;

use super::{ShellCall, Stop, Stopped};
use crate::capture::{CaptureContext, CaptureError, PreparedCapture};
use crate::permissions::{
    CommandArgumentFact, CommandSpelling, CommandView, FloorPathFacts, Spelling,
};
use crate::record::{ContentHash, ErrorInfo, Exit, ProcessIdentity, ProcessOutcome, ToolStatus};

/// Borrowed invocation facts with temporary comparison slices owned by this view.
pub struct CommandFacts<'a> {
    pub values: Vec<&'a [u8]>,
    pub spellings: Vec<CommandSpelling<'a>>,
    /// Recorded and canonical absolute data-directory coordinates, in that order.
    pub data_roots: [&'a Spelling; 2],
    /// Final components of original `argv[0]`, lookup and canonical executable, in that order.
    pub names: [&'a str; 3],
    pub canonical: &'a str,
    /// None means an established outside executable; Some is its complete W-relative name.
    pub worktree_components: Option<Vec<&'a [u8]>>,
    pub words: &'a [String],
    /// Candidate classifications retain lexical/resolved destinations independently of rule syntax.
    pub arguments: Vec<CommandArgumentFact<'a>>,
    /// Native floor evidence for these exact words, cwd and Git locations.
    pub floor_paths: FloorPathFacts<'a>,
}

impl CommandFacts<'_> {
    /// Lends the same native facts to permission evaluation without another lookup.
    #[must_use]
    pub fn view(&self) -> CommandView<'_> {
        CommandView {
            values: &self.values,
            spellings: &self.spellings,
            data_roots: self.data_roots,
            names: self.names,
            canonical: self.canonical,
            worktree_components: self.worktree_components.as_deref(),
            words: self.words,
            arguments: &self.arguments,
            floor_paths: self.floor_paths,
        }
    }
}

/// Session-start native configuration; preparation performs metadata work without spawning.
pub trait CommandBackend: Send + Sync {
    /// Prepares one invocation and its default environment, observing cancellation.
    ///
    /// # Errors
    /// Returns a pre-execution failure or stop; no supervisor exists on this path.
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure>;

    /// Observes an exact script redirection target without option-derived candidates or execution.
    ///
    /// # Errors
    /// Returns unavailable metadata or a stop before any process exists.
    fn script_path(&self, _value: &str, _stop: &Stop) -> Result<ScriptPathFacts, CommandFailure> {
        Err(CommandFailure::Preparation(
            "script path metadata is unavailable".into(),
        ))
    }
}

/// Owned lexical and resolved coordinates for one script target, without an access permission.
pub struct ScriptPathFacts {
    pub lexical: Spelling,
    /// A failed native resolution remains visible uncertainty, never a fabricated destination.
    pub resolved: Result<Spelling, ErrorKind>,
    pub worktree: Spelling,
    pub data_roots: [Spelling; 2],
    /// Original, joined and traversal bytes, retained even when resolution fails.
    pub values: Vec<Vec<u8>>,
}

/// One resolved invocation, owning its original words and every fact used at admission.
pub trait PreparedCommand: Send {
    /// Borrows prepared executable, argument and data-root facts without native I/O.
    fn facts(&self) -> CommandFacts<'_>;

    /// The retained executable spelling that native execution receives.
    fn lookup(&self) -> &str;

    /// The exact literal words retained for native execution, including `argv[0]`.
    fn argv(&self) -> &[String];

    /// The exact timeout supplied to native execution.
    fn timeout(&self) -> Duration;

    /// The canonical JSON hash of the exact environment supplied to native execution.
    fn env_policy(&self) -> &ContentHash;

    /// Applies a selected current-source rule without another native observation.
    ///
    /// # Errors
    /// Returns a pre-execution failure if the adapter cannot supply the exact settings.
    fn configure_rule(&mut self, pass: &[String], timeout: Duration) -> Result<(), CommandFailure> {
        if pass.is_empty() && timeout == self.timeout() {
            Ok(())
        } else {
            Err(CommandFailure::Preparation(
                "command adapter cannot apply rule settings".into(),
            ))
        }
    }

    /// Runs only after the intent is synced. `spawned` fires immediately after actual creation,
    /// before reports are pumped. `started` must acknowledge durable identity acceptance before
    /// output can be accepted. Returning success proves the supervisor was reaped.
    ///
    /// # Errors
    /// Returns a pre-spawn failure, caller abandonment after cleanup, or an unreaped failure.
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        spawned: &mut dyn FnMut(),
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure>;
}

/// An adapter's account and deferred streams, available only after its native supervisor reap.
pub struct ReleasedCommand {
    pub status: ToolStatus,
    pub error: Option<ErrorInfo>,
    pub message: String,
    pub exit: Option<Exit>,
    pub process: ProcessOutcome,
    pub duration: Duration,
    pub stdout: Result<PreparedCapture, CaptureError>,
    pub stderr: Result<PreparedCapture, CaptureError>,
}

/// Execution failures distinguish pre-spawn settlement from an unreaped supervisor halt.
#[derive(Debug, thiserror::Error)]
pub enum CommandFailure {
    #[error(transparent)]
    Stopped(#[from] Stopped),
    #[error("{0}")]
    Preparation(String),
    #[error("supervisor creation failed: {0:?}")]
    Spawn(ErrorKind),
    #[error("{0:?}")]
    Wait(ErrorKind),
    #[error("no exit after the kill")]
    NoExitAfterKill,
    #[error("the command worker stopped accepting process identity")]
    Abandoned,
}
