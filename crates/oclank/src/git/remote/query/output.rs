//! Exact query stdout stays private and bounded; stderr contributes only accepted-byte counts.

use std::time::Duration;

use oclank_core::record::{Exit, Ownership};

use crate::command::client::{Account, Collection};
use crate::command::transport::Completion;

/// The two fixed protocol bounds, independent of presentation sampling.
#[derive(Clone, Copy)]
pub(super) enum Limit {
    Config,
    Urls,
}

impl Limit {
    const fn bytes(self) -> usize {
        match self {
            Self::Config => 1024 * 1024,
            Self::Urls => 64 * 1024,
        }
    }
}

/// Accepted raw bytes; input loss makes this a lower bound on what the process supplied.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Count {
    pub(super) bytes: u64,
    pub(super) lower_bound: bool,
}

impl Count {
    fn add(&mut self, bytes: usize) {
        if let Some(total) = u64::try_from(bytes)
            .ok()
            .and_then(|bytes| self.bytes.checked_add(bytes))
        {
            self.bytes = total;
        } else {
            self.bytes = u64::MAX;
            self.lower_bound = true;
        }
    }
}

/// Native query collection has no capture context, publishable sample or raw Debug representation.
pub(super) struct Collector {
    limit: Limit,
    stdout: Option<Vec<u8>>,
    counts: [Count; 2],
    overflow: bool,
}

/// A reaped native account and withheld output, without durable-record or observation authority.
pub(super) struct Released {
    pub(super) account: Account,
    pub(super) duration: Duration,
    pub(super) counts: [Count; 2],
    pub(super) overflow: bool,
    stdout: Option<Vec<u8>>,
}

impl Collector {
    /// Starts a fixed query collector without allocating its output bound in advance.
    pub(super) fn new(limit: Limit) -> Self {
        Self {
            limit,
            stdout: Some(Vec::new()),
            counts: [Count::default(); 2],
            overflow: false,
        }
    }
}

impl Collection for Collector {
    type Released = Released;

    fn stdout(&mut self, bytes: &[u8]) {
        self.counts[0].add(bytes.len());
        if let Some(stdout) = &mut self.stdout {
            if stdout
                .len()
                .checked_add(bytes.len())
                .is_some_and(|length| length <= self.limit.bytes())
            {
                stdout.extend_from_slice(bytes);
            } else {
                self.stdout = None;
                self.overflow = true;
            }
        }
    }

    fn stderr(&mut self, bytes: &[u8]) {
        self.counts[1].add(bytes.len());
    }

    fn release(mut self, account: Account, duration: Duration) -> Released {
        for (count, failed) in self.counts.iter_mut().zip(account.input_failed()) {
            count.lower_bound |= failed;
        }
        let complete = match &account {
            Account::Report { report, .. } => {
                report.completion == Completion::Exited
                    && report.exit == Exit::Code(0)
                    && report.ownership == Ownership::Known
                    && report.stdout.bytes == self.counts[0].bytes
                    && report.stderr.bytes == self.counts[1].bytes
                    && !report.stdout.input_failed
                    && !report.stderr.input_failed
            }
            Account::LaunchError(_) | Account::Lost { .. } => false,
        } && self.counts.iter().all(|count| !count.lower_bound);
        if !complete {
            self.stdout = None;
        }
        Released {
            account,
            duration,
            counts: self.counts,
            overflow: self.overflow,
            stdout: self.stdout,
        }
    }
}

impl Released {
    /// Borrows exact bounded bytes only for a complete zero-exit known-ownership native account.
    pub(super) fn stdout(&self) -> Option<&[u8]> {
        self.stdout.as_deref()
    }
}

#[cfg(test)]
mod tests;
