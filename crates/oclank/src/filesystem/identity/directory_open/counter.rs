//! Thread-local test scopes separate directory-intent syscalls from generic entry lookups and
//! record the complete graph frames that attempted them.

use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;

thread_local! {
    static OPENS: Cell<Option<OpenCounts>> = const { Cell::new(None) };
    static CUTS: Cell<Option<Cuts>> = const { Cell::new(None) };
    static SCOPES: Cell<u64> = const { Cell::new(0) };
}

/// Attempted native opens, independent of lookup success or the selected object's eventual kind.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct OpenCounts {
    /// Calls whose flags require a directory, including failed calls.
    pub(crate) directories: u64,
    /// Entry/whole-path lookups that can select directories, files or links.
    pub(crate) entries: u64,
}

impl OpenCounts {
    /// Includes every generic attempt conservatively, even when its kind is unknown after failure.
    pub(crate) const fn directory_upper_bound(self) -> u64 {
        self.directories.saturating_add(self.entries)
    }
}

/// Complete graph frames and directory syncs attempted while a scope was active.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CutLedger {
    pub(crate) frames: u64,
    /// Retained selection nodes summed over every frame.
    pub(crate) frame_nodes: u64,
    /// Retained selection nodes of the largest frame.
    pub(crate) largest_frame: u64,
    /// Frames started while another frame on this thread was still running.
    pub(crate) nested_frames: u64,
    /// Frames whose own attempted opens, generic lookups included, exceeded `8 * nodes + 32`.
    pub(crate) frames_over_bound: u64,
    /// Attempted opens of both kinds inside outermost frames.
    pub(crate) frame_opens: u64,
    pub(crate) directory_syncs: u64,
}

/// Both measurements of one scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Measurement {
    pub(crate) opens: OpenCounts,
    pub(crate) cuts: CutLedger,
}

#[derive(Clone, Copy)]
struct Cuts {
    /// Distinguishes this scope from earlier and later scopes on the same thread.
    scope: u64,
    ledger: CutLedger,
    running: u64,
}

/// Why a test cannot start or finish its directory-open measurement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum CounterError {
    #[error("native directory-open counting scope already active")]
    AlreadyActive,
    #[error("native directory-open counting scope is inactive")]
    Inactive,
}

/// A nontransferable measurement that clears itself on completion, failure or unwind.
pub(crate) struct OpenCountScope {
    owner: PhantomData<Rc<()>>,
}

impl OpenCountScope {
    /// Starts one counter without resetting another active scope.
    pub(crate) fn start() -> Result<Self, CounterError> {
        OPENS.with(|count| {
            if count.get().is_some() {
                return Err(CounterError::AlreadyActive);
            }
            count.set(Some(OpenCounts::default()));
            let scope = SCOPES.with(|scopes| {
                let next = scopes.get().wrapping_add(1);
                scopes.set(next);
                next
            });
            CUTS.with(|cuts| {
                cuts.set(Some(Cuts {
                    scope,
                    ledger: CutLedger::default(),
                    running: 0,
                }));
            });
            Ok(Self { owner: PhantomData })
        })
    }

    /// Returns only directory-intent attempts; generic lookups require `finish_counts`.
    pub(crate) fn finish(self) -> Result<u64, CounterError> {
        self.finish_counts().map(|counts| counts.directories)
    }

    /// Consumes the scope with both native syscall categories, including unsuccessful lookups.
    pub(crate) fn finish_counts(self) -> Result<OpenCounts, CounterError> {
        self.finish_measured().map(|measured| measured.opens)
    }

    /// Reports both measurements without interrupting the continuous scope.
    #[expect(
        clippy::unused_self,
        reason = "borrowing the scope keeps the reading within the measurement it belongs to"
    )]
    pub(crate) fn current(&self) -> Result<Measurement, CounterError> {
        let opens = OPENS.with(Cell::get).ok_or(CounterError::Inactive)?;
        let cuts = CUTS.with(Cell::get).ok_or(CounterError::Inactive)?;
        Ok(Measurement {
            opens,
            cuts: cuts.ledger,
        })
    }

    /// Consumes the scope with its native opens and the frames that attempted them.
    pub(crate) fn finish_measured(self) -> Result<Measurement, CounterError> {
        let measured = self.current();
        drop(self);
        measured
    }
}

impl Drop for OpenCountScope {
    fn drop(&mut self) {
        OPENS.with(|count| count.set(None));
        CUTS.with(|cuts| cuts.set(None));
    }
}

/// One frame's position in the scope active when it started; inert when none was.
pub(in crate::filesystem::identity) struct FrameMark {
    scope: Option<u64>,
    nodes: u64,
    opened: u64,
}

impl FrameMark {
    /// Marks a frame over `nodes` retained selections before its opening sweep.
    pub(in crate::filesystem::identity) fn start(nodes: usize) -> Self {
        let scope = CUTS.with(|cuts| {
            let mut value = cuts.get()?;
            if value.running > 0 {
                value.ledger.nested_frames += 1;
            }
            value.running += 1;
            cuts.set(Some(value));
            Some(value.scope)
        });
        Self {
            scope,
            nodes: u64::try_from(nodes).unwrap_or(u64::MAX),
            opened: attempted_opens(),
        }
    }

    /// Records the frame after its closing sweep or its first failure, only into its own scope.
    pub(in crate::filesystem::identity) fn finish(self) {
        let own = attempted_opens().saturating_sub(self.opened);
        CUTS.with(|cuts| {
            let Some(mut value) = cuts.get().filter(|value| Some(value.scope) == self.scope) else {
                return;
            };
            value.running = value.running.saturating_sub(1);
            let ledger = &mut value.ledger;
            ledger.frames += 1;
            ledger.frame_nodes += self.nodes;
            ledger.largest_frame = ledger.largest_frame.max(self.nodes);
            if own > self.nodes.saturating_mul(8).saturating_add(32) {
                ledger.frames_over_bound += 1;
            }
            if value.running == 0 {
                ledger.frame_opens += own;
            }
            cuts.set(Some(value));
        });
    }
}

/// Counts one attempted directory sync before its native call.
pub(in crate::filesystem::identity) fn record_directory_sync() {
    CUTS.with(|cuts| {
        if let Some(mut value) = cuts.get() {
            value.ledger.directory_syncs += 1;
            cuts.set(Some(value));
        }
    });
}

fn attempted_opens() -> u64 {
    OPENS
        .with(Cell::get)
        .map_or(0, OpenCounts::directory_upper_bound)
}

pub(super) fn record() {
    OPENS.with(|count| {
        if let Some(mut value) = count.get() {
            value.directories = value.directories.saturating_add(1);
            count.set(Some(value));
        }
    });
}

/// Native open attempts one single-name `cap_std` open can make: the pinned cap-primitives
/// 4.0.3 retries `openat2` up to four times on `EAGAIN`, then resolves the name manually with
/// one `openat` after `EPERM` or `ENOSYS`.
pub(in crate::filesystem) const CAP_STD_NAME_ATTEMPTS: u64 = 5;

/// Charges one single-name `cap_std` open its worst-case attempts as generic lookups.
pub(in crate::filesystem) fn record_cap_std_name() {
    OPENS.with(|count| {
        if let Some(mut value) = count.get() {
            value.entries = value.entries.saturating_add(CAP_STD_NAME_ATTEMPTS);
            count.set(Some(value));
        }
    });
}

/// Counts one generic entry lookup attempt before its native call.
pub(in crate::filesystem::identity) fn record_entry() {
    OPENS.with(|count| {
        if let Some(mut value) = count.get() {
            value.entries = value.entries.saturating_add(1);
            count.set(Some(value));
        }
    });
}
