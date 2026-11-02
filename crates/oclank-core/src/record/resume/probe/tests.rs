use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::*;

fn identity(pid: u32, start_time: u64, boot_id: &str) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time,
        boot_id: boot_id.to_owned(),
    }
}

fn recorded() -> ProcessIdentity {
    identity(40, 7, "boot")
}

#[derive(Default)]
struct Table {
    /// The process that holds each pid now.
    holders: BTreeMap<u32, ProcessIdentity>,
    /// Every process a signal reached.
    signalled: Vec<ProcessIdentity>,
    unreadable: bool,
    /// Applied to the recorded pid just before the next identity read.
    before_read: Option<Race>,
}

/// What happens to a pid between opening its handle and reading its identity.
enum Race {
    Replaced(ProcessIdentity),
    Freed,
}

/// A process table where a handle stays bound to the process that held the
/// pid when it was opened, as a `pidfd` does.
#[derive(Clone, Default)]
struct Fake {
    table: Arc<Mutex<Table>>,
    unsupported: bool,
}

impl Fake {
    fn running(process: ProcessIdentity) -> Self {
        let fake = Self::default();
        fake.replace(process);
        fake
    }

    fn replace(&self, process: ProcessIdentity) {
        self.table
            .lock()
            .unwrap()
            .holders
            .insert(process.pid, process);
    }

    fn signalled(&self) -> Vec<ProcessIdentity> {
        self.table.lock().unwrap().signalled.clone()
    }
}

struct Handle {
    bound: ProcessIdentity,
    table: Arc<Mutex<Table>>,
}

impl Processes for Fake {
    fn open(&self, pid: u32) -> io::Result<Box<dyn ProcessHandle>> {
        if self.unsupported {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let bound = self.table.lock().unwrap().holders.get(&pid).cloned();
        let bound = bound.ok_or(io::ErrorKind::NotFound)?;
        Ok(Box::new(Handle {
            bound,
            table: Arc::clone(&self.table),
        }))
    }
}

impl ProcessHandle for Handle {
    fn identity(&self) -> io::Result<ProcessIdentity> {
        let mut table = self.table.lock().unwrap();
        if let Some(holder) = table.before_read.take() {
            match holder {
                Race::Replaced(process) => table.holders.insert(process.pid, process),
                Race::Freed => table.holders.remove(&self.bound.pid),
            };
        }
        if table.unreadable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let holder = table.holders.get(&self.bound.pid).cloned();
        holder.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn stop(&self) -> io::Result<()> {
        let mut table = self.table.lock().unwrap();
        if table.holders.get(&self.bound.pid) != Some(&self.bound) {
            return Err(io::ErrorKind::NotFound.into());
        }
        table.signalled.push(self.bound.clone());
        Ok(())
    }
}

fn bound(fake: &Fake) -> BoundSupervisor {
    match probe(fake, &recorded()) {
        Probe::Running(supervisor) => supervisor,
        Probe::Unknown(why) => panic!("not bound: {why:?}"),
    }
}

fn unknown(fake: &Fake) -> Unbound {
    match probe(fake, &recorded()) {
        Probe::Running(_) => panic!("bound to a process that is not the recorded one"),
        Probe::Unknown(why) => why,
    }
}

#[test]
fn a_live_identical_supervisor_is_bound_and_can_be_stopped() {
    let fake = Fake::running(recorded());
    bound(&fake).stop().unwrap();
    assert_eq!(fake.signalled(), [recorded()]);
}

#[test]
fn a_supervisor_with_another_start_time_or_boot_is_unknown_and_never_signalled() {
    for other in [identity(40, 8, "boot"), identity(40, 7, "other boot")] {
        let fake = Fake::running(other);
        assert!(matches!(unknown(&fake), Unbound::Replaced));
        assert_eq!(fake.signalled(), []);
    }
}

#[test]
fn a_pid_replaced_after_the_probe_is_not_signalled_through_the_handle() {
    let fake = Fake::running(recorded());
    let supervisor = bound(&fake);
    fake.replace(identity(40, 9, "boot"));
    let error = supervisor.stop().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        fake.signalled(),
        [],
        "the new holder of the pid is untouched"
    );
}

#[test]
fn a_pid_replaced_or_freed_between_the_open_and_the_identity_read_is_never_bound() {
    let fake = Fake::running(recorded());
    fake.table.lock().unwrap().before_read = Some(Race::Replaced(identity(40, 9, "boot")));
    assert!(matches!(unknown(&fake), Unbound::Replaced));
    let fake = Fake::running(recorded());
    fake.table.lock().unwrap().before_read = Some(Race::Freed);
    assert!(matches!(unknown(&fake), Unbound::Exited));
    assert_eq!(fake.signalled(), []);
}

#[test]
fn a_pid_no_process_holds_is_unknown() {
    let fake = Fake::default();
    assert!(matches!(unknown(&fake), Unbound::Exited));
}

#[test]
fn an_identity_that_cannot_be_read_is_unknown() {
    let fake = Fake::running(recorded());
    fake.table.lock().unwrap().unreadable = true;
    let Unbound::Unreadable(error) = unknown(&fake) else {
        panic!("an unreadable identity is reported as such");
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fake.signalled(), []);
}

#[test]
fn a_platform_without_bound_handles_never_signals() {
    let fake = Fake {
        unsupported: true,
        ..Fake::running(recorded())
    };
    assert!(matches!(unknown(&fake), Unbound::Unsupported));
    assert_eq!(fake.signalled(), []);
}
